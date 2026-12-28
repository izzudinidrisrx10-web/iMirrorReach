//! One message per local client, polled without blocking on the Diagnostics UI thread.
use imirror_input_core::relative::{Direction, GuiAction, Mailbox, Step};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::{
    Win32::{
        Foundation::{
            CloseHandle, ERROR_NO_DATA, ERROR_PIPE_CONNECTED, ERROR_PIPE_LISTENING, HANDLE, HLOCAL,
            LocalFree,
        },
        Security::{
            Authorization::{
                ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
            },
            Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom},
            PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
        },
        Storage::FileSystem::{
            FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
        },
        System::Pipes::*,
    },
    core::{Error, PCWSTR, Result, w},
};

// Bound individual client connections, not the user's armed session.
const CLIENT_LIMIT: Duration = Duration::from_secs(2);

pub struct Bridge {
    handle: HANDLE,
    key: String,
    pub generation: u64,
    last: Option<(u64, Instant)>,
    connected: Option<Instant>,
    phase: Phase,
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Reading,
    WaitingForBle,
    Replied,
}

fn command(text: &str) -> Option<GuiAction> {
    if text == "click" {
        return Some(GuiAction::Click);
    }
    if let Some((verb @ ("move" | "swipe" | "key"), pair)) = text.split_once(':') {
        let (a, b) = pair.split_once(':')?;
        let action = match verb {
            "move" => GuiAction::Relative(a.parse().ok()?, b.parse().ok()?),
            "swipe" => GuiAction::Drag(a.parse().ok()?, b.parse().ok()?),
            _ => GuiAction::Key(a.parse().ok()?, b.parse().ok()?),
        };
        return action.bridge_allowed().then_some(action);
    }
    let (size, direction) = text.split_once('-')?;
    let step = match size {
        "fine" => Step::Fine,
        "coarse" => Step::Coarse,
        _ => return None,
    };
    Some(GuiAction::Move(
        match direction {
            "left" => Direction::Left,
            "right" => Direction::Right,
            "up" => Direction::Up,
            "down" => Direction::Down,
            _ => return None,
        },
        step,
    ))
}

fn parse(bytes: &[u8], key: &str, now: u64, previous: u64) -> Option<(u64, GuiAction)> {
    let mut fields = std::str::from_utf8(bytes).ok()?.split(' ');
    if fields.next()? != key {
        return None;
    }
    let stamp = fields.next()?.parse::<u64>().ok()?;
    if stamp <= previous || now.checked_sub(stamp)? > 400 {
        return None;
    }
    let action = command(fields.next()?)?;
    fields.next().is_none().then_some((stamp, action))
}

impl Bridge {
    pub fn open(generation: u64) -> Result<Self> {
        let mut random = [0; 16];
        let name: Vec<u16> = format!(r"\\.\pipe\iMirrorReach-{}", std::process::id())
            .encode_utf16()
            .chain(Some(0))
            .collect();
        // SAFETY: buffers live through the synchronous calls. No inherited handles.
        // The protected DACL grants only the owner; reject SMB clients in the kernel.
        let handle = unsafe {
            BCryptGenRandom(None, &mut random, BCRYPT_USE_SYSTEM_PREFERRED_RNG).ok()?;
            let mut sd = PSECURITY_DESCRIPTOR::default();
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                w!("D:P(A;;GRGW;;;OW)"),
                SDDL_REVISION_1,
                &mut sd,
                None,
            )?;
            let security = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd.0,
                ..Default::default()
            };
            let handle = CreateNamedPipeW(
                PCWSTR(name.as_ptr()),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_MESSAGE
                    | PIPE_READMODE_MESSAGE
                    | PIPE_NOWAIT
                    | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                128,
                128,
                200,
                Some(&security),
            );
            let error = handle.is_invalid().then(Error::from_win32);
            let _ = LocalFree(Some(HLOCAL(sd.0)));
            if let Some(error) = error {
                return Err(error);
            }
            handle
        };
        Ok(Self {
            handle,
            key: format!("{:032x}", u128::from_le_bytes(random)),
            generation,
            last: None,
            connected: None,
            phase: Phase::Reading,
        })
    }

    pub fn label(&self) -> String {
        format!(
            "Bridge {}   {}   Ctrl+Alt+Q stops",
            std::process::id(),
            self.key
        )
    }

    fn reset(&mut self) {
        // SAFETY: only this UI thread owns the pipe, with no overlapped operations.
        unsafe {
            let _ = DisconnectNamedPipe(self.handle);
        }
        self.connected = None;
        self.phase = Phase::Reading;
    }

    fn reply(&mut self, message: &[u8]) -> bool {
        self.phase = Phase::Replied;
        let mut written = 0;
        // SAFETY: synchronous nonblocking write to our owned message pipe.
        unsafe {
            WriteFile(self.handle, Some(message), Some(&mut written), None).is_ok()
                && written as usize == message.len()
        }
    }

    // False asks the caller to revoke this session, including queued reports.
    pub fn poll(&mut self, mailbox: &Mailbox) -> bool {
        if !mailbox.bridge_current(self.generation) {
            return false;
        }
        // SAFETY: PIPE_NOWAIT, bounded message buffers, no borrowed memory escapes.
        unsafe {
            if self.connected.is_none() {
                match ConnectNamedPipe(self.handle, None) {
                    Ok(()) => return true, // now listening in nonblocking mode
                    Err(e) if e.code() == ERROR_PIPE_LISTENING.to_hresult() => return true,
                    Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => {
                        self.connected = Some(Instant::now());
                    }
                    Err(e) if e.code() == ERROR_NO_DATA.to_hresult() => {
                        self.reset();
                        return true;
                    }
                    Err(_) => return false,
                }
            }
            let mut pending = 0;
            if self.connected.is_some_and(|t| t.elapsed() > CLIENT_LIMIT)
                || PeekNamedPipe(self.handle, None, 0, None, Some(&mut pending), None).is_err()
            {
                if self.phase == Phase::WaitingForBle {
                    return false;
                }
                self.reset();
                return true;
            }
            if self.phase == Phase::WaitingForBle {
                return pending == 0
                    && (!mailbox.bridge_submitted(self.generation) || self.reply(b"submitted"));
            }
            if self.phase == Phase::Replied || pending == 0 {
                return true;
            }
            let mut buf = [0; 80];
            let mut len = 0;
            if pending > buf.len() as u32
                || ReadFile(self.handle, Some(&mut buf), Some(&mut len), None).is_err()
                || len != pending
            {
                self.reset();
                return true;
            }
            let Ok(time) = SystemTime::now().duration_since(UNIX_EPOCH) else {
                return false;
            };
            if let Some((stamp, action)) = parse(
                &buf[..len as usize],
                &self.key,
                time.as_millis() as u64,
                self.last.map_or(0, |(n, _)| n),
            ) && self
                .last
                .is_none_or(|(_, t)| t.elapsed() >= Duration::from_millis(150))
            {
                if !mailbox.queue_bridge(
                    self.generation,
                    action,
                    imirror_input_core::metrics::now_ns(),
                ) {
                    return false;
                }
                self.last = Some((stamp, Instant::now()));
                self.phase = Phase::WaitingForBle;
                return true;
            }
            self.reply(b"rejected")
        }
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.reset();
        // SAFETY: single owned handle from CreateNamedPipeW.
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

#[cfg(test)]
#[path = "../examples/bridge.rs"]
mod client;

#[cfg(test)]
mod tests {
    use super::*;
    use imirror_input_core::{
        metrics::{Metrics, now_ns},
        relative::Packet,
    };
    use std::{
        sync::{Arc, atomic::Ordering},
        thread,
    };

    #[test]
    fn protocol_rejects_replay_stale_future_oversized_and_batched_actions() {
        assert_eq!(command("move:-80:32"), Some(GuiAction::Relative(-80, 32)));
        assert_eq!(command("swipe:-60:0"), Some(GuiAction::Drag(-60, 0)));
        assert_eq!(command("key:2:4"), Some(GuiAction::Key(2, 4)));
        for bad in [
            "move:0:0",
            "move:1:-81",
            "move:900:0",
            "move:5:2:click",
            "swipe:0:0",
            "swipe:61:0",
            "swipe:5",
            "key:8:11",
            "key:0:0",
            "key:4",
            "type:a",
        ] {
            assert_eq!(command(bad), None);
        }
        assert_eq!(
            parse(b"k 10 fine-right", "k", 11, 9),
            Some((10, GuiAction::Move(Direction::Right, Step::Fine)))
        );
        for text in [
            "k 9 click",
            "k 501 click",
            "bad 100 click",
            "k 100 click click",
            "k 100 down",
            "k 100 arm",
            "k 100 move-999",
            "k 100 click\n",
            "k 100 click\0",
        ] {
            assert_eq!(parse(text.as_bytes(), "k", 100, 9), None);
        }
        assert!(parse(b"k 100 click", "k", 501, 0).is_none());
        assert!(parse(b"k 100 click", "k", 100, 100).is_none());
    }

    #[test]
    fn real_local_pipe_roundtrip_without_bluetooth() -> std::io::Result<()> {
        let m = Mailbox::new(Arc::new(Metrics::default()), Arc::new(|| {}));
        m.enabled.store(true, Ordering::Release);
        m.ready.store(true, Ordering::Release);
        let Some(id) = m.arm_bridge() else {
            panic!("ready")
        };
        let mut b = Bridge::open(id)?;
        assert!(Bridge::open(id).is_err());
        let first = b.key.clone();
        for (key, verb, expected) in [
            ("a".repeat(32), "click", None),
            (first.clone(), "arm", None),
            (
                first.clone(),
                "coarse-down",
                Some(GuiAction::Move(Direction::Down, Step::Coarse)),
            ),
            (
                first.clone(),
                "move:20:-60",
                Some(GuiAction::Relative(20, -60)),
            ),
            (first.clone(), "swipe:-40:0", Some(GuiAction::Drag(-40, 0))),
            (first.clone(), "key:0:4", Some(GuiAction::Key(0, 4))),
            (first.clone(), "click", Some(GuiAction::Click)),
        ] {
            let client = thread::spawn(move || client::send(std::process::id(), &key, verb));
            let deadline = Instant::now() + Duration::from_secs(4);
            let mut observed = None;
            while !client.is_finished() {
                assert!(Instant::now() < deadline && b.poll(&m));
                if let Some(Packet::Gui(request)) = m.take(now_ns(), true, 100) {
                    assert!(observed.replace(request.action).is_none());
                    assert!(b.poll(&m));
                    assert!(b.phase == Phase::WaitingForBle);
                    m.submitted(request); // simulated BLE worker
                }
                thread::sleep(Duration::from_millis(5));
            }
            let reply = client
                .join()
                .map_err(|_| std::io::Error::other("client panicked"))??;
            assert_eq!(
                reply,
                if expected.is_some() {
                    "submitted"
                } else {
                    "rejected"
                }
            );
            assert_eq!(observed, expected);
            // The next real request must still work after a long idle interval.
            // A computer that started less than an hour ago has no earlier Instant.
            if let Some((_, accepted)) = &mut b.last
                && let Some(earlier) = accepted.checked_sub(Duration::from_secs(3600))
            {
                *accepted = earlier;
            }
            assert!(b.poll(&m));
            assert!(b.poll(&m));
            thread::sleep(Duration::from_millis(160));
        }
        let key = first.clone();
        let pending = thread::spawn(move || client::send(std::process::id(), &key, "click"));
        let deadline = Instant::now() + Duration::from_secs(2);
        while b.phase != Phase::WaitingForBle {
            assert!(Instant::now() < deadline && b.poll(&m));
            thread::sleep(Duration::from_millis(5));
        }
        m.release();
        assert!(!b.poll(&m));
        drop(b);
        assert!(matches!(pending.join(), Ok(Err(_))));
        assert!(client::send(std::process::id(), &first, "click").is_err());
        let Some(next) = m.arm_bridge() else {
            panic!("ready")
        };
        let mut b = Bridge::open(next)?;
        assert_ne!(first, b.key);
        assert!(b.poll(&m));
        m.release();
        assert!(!b.poll(&m));
        Ok(())
    }
}
