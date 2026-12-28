//! Local client. A session reuses the process, never the pipe or an old arm.
use std::{
    fs::OpenOptions,
    io::{self, Read, Write},
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows::Win32::{
    Foundation::HANDLE,
    Storage::FileSystem::{SECURITY_ANONYMOUS, SECURITY_SQOS_PRESENT},
    System::Pipes::{GetNamedPipeServerProcessId, PeekNamedPipe},
};

/// Estimate one relative move from two signed calibration samples, one per axis.
/// Leave a margin for iOS pointer acceleration and verify the next video frame.
fn estimate_move(
    error: [i32; 2],
    probe: [i32; 2],
    observed: [i32; 2],
) -> io::Result<Option<[i32; 2]>> {
    let mut counts = [0; 2];
    for axis in 0..2 {
        if !(1..=80).contains(&probe[axis].unsigned_abs())
            || observed[axis].unsigned_abs() < 2
            || probe[axis].signum() != observed[axis].signum()
        {
            return Err(io::Error::other(
                "Use a visible, unclipped calibration move on each axis",
            ));
        }
        if error[axis].unsigned_abs() <= 2 {
            continue;
        }
        let gain = f64::from(observed[axis]) / f64::from(probe[axis]);
        let estimate = 0.75 * f64::from(error[axis]) / gain;
        counts[axis] = (estimate.round().abs().clamp(1.0, 80.0) as i32) * error[axis].signum();
    }
    Ok((counts != [0, 0]).then_some(counts))
}

/// HID modifier and usage for one character on a US keyboard.
fn key_for(character: char) -> Option<(u8, u8)> {
    const PLAIN: &str = "1234567890\n\u{1b}\u{8}\t -=[]\\\0;'`,./";
    const SHIFTED: &str = "!@#$%^&*()\0\0\0\0\0_+{}|\0:\"~<>?";
    let at = |row: &str| (character != '\0').then(|| row.chars().position(|c| c == character))?;
    match character {
        'a'..='z' => Some((0, 4 + (character as u8 - b'a'))),
        'A'..='Z' => Some((2, 4 + (character as u8 - b'A'))),
        _ => at(PLAIN)
            .map(|i| (0, 30 + i as u8))
            .or_else(|| at(SHIFTED).map(|i| (2, 30 + i as u8))),
    }
}

/// Expand one session line. Text is checked completely before any key is sent.
fn actions(line: &str) -> io::Result<Vec<String>> {
    let named = |usage: u8| Ok(vec![format!("key:0:{usage}")]);
    match line {
        "enter" => named(40),
        "escape" => named(41),
        "backspace" => named(42),
        "tab" => named(43),
        _ => match line.strip_prefix("type ") {
            Some(text) if text.is_empty() || text.len() > 200 => {
                Err(io::Error::other("Type between 1 and 200 characters"))
            }
            Some(text) => text
                .chars()
                .map(|c| {
                    key_for(c)
                        .filter(|_| !c.is_control())
                        .map(|(modifiers, usage)| format!("key:{modifiers}:{usage}"))
                        .ok_or_else(|| {
                            io::Error::other("Only plain US keyboard characters can be typed")
                        })
                })
                .collect(),
            None => Ok(vec![line.to_owned()]),
        },
    }
}

pub fn send(pid: u32, key: &str, action: &str) -> io::Result<String> {
    if key.len() != 32
        || !key.bytes().all(|b| b.is_ascii_hexdigit())
        || action.is_empty()
        || action.len() > 16
        || !action
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b':'))
    {
        return Err(io::Error::other("Invalid key or action"));
    }
    let mut pipe = OpenOptions::new()
        .read(true)
        .write(true)
        .security_qos_flags((SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS).0)
        .open(format!(r"\\.\pipe\iMirrorReach-{pid}"))?;
    let mut server = 0;
    let handle = HANDLE(pipe.as_raw_handle());
    // SAFETY: pipe owns the handle until the end of this call.
    unsafe {
        GetNamedPipeServerProcessId(handle, &mut server)?;
    }
    if server != pid {
        return Err(io::Error::other("Unexpected pipe server"));
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?;
    let message = format!("{key} {} {action}", now.as_millis());
    if pipe.write(message.as_bytes())? != message.len() {
        return Err(io::Error::other("Incomplete message"));
    }
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(2) {
        let mut n = 0;
        // SAFETY: synchronous peek on the same live pipe, no buffer requested.
        unsafe {
            PeekNamedPipe(handle, None, 0, None, Some(&mut n), None)?;
        }
        if n > 0 {
            let mut buf = [0; 16];
            let len = pipe.read(&mut buf)?;
            if len == 0 {
                return Err(io::Error::other("Pipe closed without confirmation"));
            }
            return Ok(String::from_utf8_lossy(&buf[..len]).into_owned());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Err(io::Error::other(
        "Unknown outcome. Check phone before sending again.",
    ))
}

#[cfg(not(test))]
fn read_key() -> io::Result<String> {
    use std::io::IsTerminal;
    use windows::Win32::System::Console::*;
    let mut key = String::new();
    if io::stdin().is_terminal() {
        // SAFETY: keep the original console mode and restore it even on read error.
        unsafe {
            let input = GetStdHandle(STD_INPUT_HANDLE)?;
            let mut mode = CONSOLE_MODE::default();
            GetConsoleMode(input, &mut mode)?;
            SetConsoleMode(input, mode & !ENABLE_ECHO_INPUT)?;
            let result = io::stdin().read_line(&mut key);
            SetConsoleMode(input, mode)?;
            result?;
        }
    } else {
        io::stdin().read_line(&mut key)?;
    }
    Ok(key)
}

#[cfg(not(test))]
fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args().collect();
    if let [_, flag, dx, dy, hx, hy, px, py] = args.as_slice()
        && flag == "--estimate"
    {
        let parse = |value: &str| value.parse::<i32>().map_err(io::Error::other);
        match estimate_move(
            [parse(dx)?, parse(dy)?],
            [parse(hx)?, parse(hy)?],
            [parse(px)?, parse(py)?],
        )? {
            Some([x, y]) => println!("move:{x}:{y}"),
            None => println!("within 2 pixels per axis; verify target visually"),
        }
        return Ok(());
    }
    let [_, pid, action] = args.as_slice() else {
        return Err(io::Error::other(
            "Usage: bridge.exe PID ACTION (key on stdin)",
        ));
    };
    let pid = pid.parse().map_err(io::Error::other)?;
    let session = action == "--session";
    if session {
        println!("Waiting for the current Bridge key on stdin");
    }
    let key = read_key()?;
    if session {
        println!("ready for one action per line, stop exits the client");
    }
    loop {
        let mut line = String::new();
        let verb = if session {
            if io::stdin().read_line(&mut line)? == 0 || line.trim() == "stop" {
                break;
            }
            // Keep spaces that belong to typed text.
            let line = line.trim_end_matches(['\r', '\n']);
            if line.starts_with("type ") {
                line
            } else {
                line.trim()
            }
        } else {
            action.as_str()
        };
        let list = actions(verb)?;
        for (sent, action) in list.iter().enumerate() {
            if sent > 0 {
                // The server accepts one action per 150 ms.
                std::thread::sleep(Duration::from_millis(165));
            }
            if send(pid, key.trim(), action)? != "submitted" {
                return Err(io::Error::other(format!(
                    "Request rejected or unknown response after {sent} of {} actions",
                    list.len()
                )));
            }
        }
        println!("submitted; check the iPhone");
        if !session {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_becomes_plain_us_key_presses() -> io::Result<()> {
        assert_eq!(actions("click")?, ["click"]);
        assert_eq!(actions("enter")?, ["key:0:40"]);
        assert_eq!(
            actions("type aZ 1!")?,
            ["key:0:4", "key:2:29", "key:0:44", "key:0:30", "key:2:30"]
        );
        assert_eq!(
            actions("type 0)-_=+[{]}\\|;:'\"`~,<.>/?")?,
            [
                "key:0:39", "key:2:39", "key:0:45", "key:2:45", "key:0:46", "key:2:46", "key:0:47",
                "key:2:47", "key:0:48", "key:2:48", "key:0:49", "key:2:49", "key:0:51", "key:2:51",
                "key:0:52", "key:2:52", "key:0:53", "key:2:53", "key:0:54", "key:2:54", "key:0:55",
                "key:2:55", "key:0:56", "key:2:56"
            ]
        );
        for bad in ["type ", "type caf\u{e9}", "type a\tb", "type a\0"] {
            assert!(actions(bad).is_err());
        }
        assert!(actions(&format!("type {}", "a".repeat(201))).is_err());
        Ok(())
    }

    #[test]
    fn estimates_bounded_corrections_from_observed_movement() -> io::Result<()> {
        assert_eq!(
            estimate_move([40, -30], [10, -10], [20, -30])?,
            Some([15, -8])
        );
        assert_eq!(
            estimate_move([1000, -3], [10, 10], [20, 100])?,
            Some([80, -1])
        );
        assert_eq!(estimate_move([2, -1], [10, 10], [20, 20])?, None);
        assert!(estimate_move([40, -30], [10, 10], [0, 20]).is_err());
        assert!(estimate_move([40, -30], [10, 10], [20, -20]).is_err());
        Ok(())
    }
}
