//! Every cache belongs to one observed subscription/session epoch.
use super::BluetoothError;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};

// The single BLE worker owns the reservation. Release can revoke a prepared
// report without blocking on Windows. Disconnect changes the same atomic word.
const PREPARED: u64 = 1;
const CANCELLED: u64 = 2;
const STARTING: u64 = 3;
const PHASE: u64 = 3;
const NEXT_GENERATION: u64 = 4;
struct Reservation<'a>(&'a AtomicU64);
impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        self.0.fetch_and(!PHASE, Ordering::Release);
    }
}

pub(crate) struct Epoch {
    generation: AtomicU64,
    invalidated: Mutex<Arc<dyn Fn() + Send + Sync>>,
}
impl Default for Epoch {
    fn default() -> Self {
        Self {
            generation: AtomicU64::new(NEXT_GENERATION),
            invalidated: Mutex::new(Arc::new(|| {})),
        }
    }
}
impl Epoch {
    pub fn current(&self) -> u64 {
        self.generation.load(Ordering::Acquire) & !PHASE
    }
    pub fn matches(&self, generation: u64) -> bool {
        self.current() == generation
    }
    pub fn cancellation_handler(self: &Arc<Self>) -> Arc<dyn Fn() + Send + Sync> {
        // The service already holds the mailbox via its invalidation handler.
        let weak = Arc::downgrade(self);
        Arc::new(move || {
            if let Some(epoch) = weak.upgrade() {
                let _ =
                    epoch
                        .generation
                        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |word| {
                            (word & PHASE == PREPARED).then_some((word & !PHASE) | CANCELLED)
                        });
            }
        })
    }
    pub fn start<G, T>(
        &self,
        generation: u64,
        permit: G,
        neutral: bool,
        notify: impl FnOnce() -> Result<T, BluetoothError>,
        cancel: impl FnOnce(&T),
    ) -> Result<Option<T>, BluetoothError> {
        // All-UP is safety cleanup. It must survive local release, but never
        // cross a subscription generation.
        let phase = if neutral { STARTING } else { PREPARED };
        self.generation
            .compare_exchange(
                generation,
                generation | phase,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .map_err(|_| BluetoothError::Disconnected)?;
        let _reservation = Reservation(&self.generation);
        drop(permit);
        // Commit at the last local boundary. A release after this CAS sees
        // an in-flight report. No local mutex spans the external call.
        if let Err(word) = self.generation.compare_exchange(
            generation | phase,
            generation | STARTING,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            if word == (generation | CANCELLED) {
                return Ok(None);
            }
            return Err(BluetoothError::Disconnected);
        }
        let operation = notify()?;
        if !self.matches(generation) {
            cancel(&operation);
            return Err(BluetoothError::Disconnected);
        }
        Ok(Some(operation))
    }
    pub fn set_handler(&self, handler: Arc<dyn Fn() + Send + Sync>) {
        *self.invalidated.lock().unwrap_or_else(|e| e.into_inner()) = handler;
    }
    pub fn invalidate(&self) {
        self.generation.fetch_add(NEXT_GENERATION, Ordering::AcqRel);
        let handler = self
            .invalidated
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        handler();
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use imirror_input_core::{
        metrics::{Metrics, now_ns},
        relative::{GuiAction, Mailbox, Packet},
    };

    struct ReleaseOnDrop<'a>(&'a Mailbox);
    impl Drop for ReleaseOnDrop<'_> {
        fn drop(&mut self) {
            self.0.release();
        }
    }

    #[test]
    fn release_before_notify_revokes_gui_click_and_physical_movement() {
        let epoch = Arc::new(Epoch::default());
        let mailbox = Mailbox::new(Arc::new(Metrics::default()), Arc::new(|| {}));
        mailbox.set_cancellation_handler(epoch.cancellation_handler());
        mailbox.enabled.store(true, Ordering::Release);
        assert!(mailbox.publish_ble_ready(true));
        assert!(mailbox.arm_gui());
        assert!(mailbox.queue_gui(GuiAction::Click, now_ns()));
        let Some(Packet::Gui(request)) = mailbox.take(now_ns(), true, 100) else {
            panic!("expected a queued click");
        };
        let Some(permit) = mailbox.gui_submission(request) else {
            panic!("expected an armed click");
        };
        let generation = epoch.current();
        // Tuple fields drop in order. Release immediately after unlocking the
        // real mailbox permit, before the worker can enter notify().
        let click = epoch.start(
            generation,
            (permit, ReleaseOnDrop(&mailbox)),
            false,
            || -> Result<(), BluetoothError> { panic!("released click reached Windows") },
            |_| panic!("no operation to cancel"),
        );
        assert!(matches!(click, Ok(None)));
        assert!(!mailbox.gui_armed());

        assert!(mailbox.capture(0, now_ns()));
        let Some(permit) = mailbox.physical_submission(mailbox.capture_generation(), false) else {
            panic!("expected physical capture");
        };
        let movement = epoch.start(
            generation,
            (permit, ReleaseOnDrop(&mailbox)),
            false,
            || -> Result<(), BluetoothError> { panic!("released movement reached Windows") },
            |_| panic!("no operation to cancel"),
        );
        assert!(matches!(movement, Ok(None)));
        assert!(!mailbox.captured.load(Ordering::Acquire));

        // The same release must still allow all-UP on this subscription.
        let up = epoch.start(
            generation,
            ReleaseOnDrop(&mailbox),
            true,
            || Ok(()),
            |_| unreachable!(),
        );
        assert!(matches!(up, Ok(Some(()))));
    }

    #[test]
    fn disconnect_before_commit_rejects_the_prepared_report() {
        let epoch = Epoch::default();
        let old = epoch.current();
        epoch.invalidate();
        let result = epoch.start(
            old,
            (),
            false,
            || -> Result<(), BluetoothError> { panic!("stale report reached WinRT") },
            |_| panic!("no operation was started"),
        );
        assert!(matches!(result, Err(BluetoothError::Disconnected)));
    }

    #[test]
    fn disconnect_as_local_permit_is_released_skips_windows_call() {
        struct Disconnect<'a>(&'a Epoch);
        impl Drop for Disconnect<'_> {
            fn drop(&mut self) {
                self.0.invalidate();
            }
        }

        let epoch = Epoch::default();
        for neutral in [false, true] {
            let generation = epoch.current();
            let result = epoch.start(
                generation,
                Disconnect(&epoch),
                neutral,
                || -> Result<(), BluetoothError> { panic!("invalidated report reached Windows") },
                |_| panic!("no operation was started"),
            );
            assert!(matches!(result, Err(BluetoothError::Disconnected)));
            assert!(!epoch.matches(generation));
        }
    }

    #[test]
    fn stalled_notification_allows_local_release_and_disconnect_cancels_it() {
        let epoch = Epoch::default();
        let old = epoch.current();
        let gate = Mutex::new(());
        let permit = gate.lock().unwrap_or_else(|e| e.into_inner());
        let cancelled = std::cell::Cell::new(false);
        let result = epoch.start(
            old,
            permit,
            false,
            || {
                // Simulate a stalled Windows call while another thread releases
                // capture and invalidates the peer. Bound the wait on regressions.
                std::thread::scope(|scope| {
                    let (done, callback) = std::sync::mpsc::channel();
                    let local_gate = &gate;
                    let connection = &epoch;
                    scope.spawn(move || {
                        let released = local_gate.try_lock().is_ok();
                        connection.invalidate();
                        let _ = done.send(released);
                    });
                    assert_eq!(
                        callback.recv_timeout(std::time::Duration::from_secs(2)),
                        Ok(true)
                    );
                });
                Ok(42)
            },
            |operation| {
                assert_eq!(*operation, 42);
                cancelled.set(true);
            },
        );
        assert!(matches!(result, Err(BluetoothError::Disconnected)));
        assert!(cancelled.get());
        assert!(!epoch.matches(old));
        let fresh = epoch.current();
        assert!(matches!(
            epoch.start(fresh, (), false, || Ok(()), |_| unreachable!()),
            Ok(Some(()))
        ));
    }

    #[test]
    fn failed_start_releases_reservation_for_button_up() {
        let epoch = Epoch::default();
        let current = epoch.current();
        let failed = epoch.start(
            current,
            (),
            false,
            || Err::<(), _>(BluetoothError::Disconnected),
            |_| unreachable!(),
        );
        assert!(failed.is_err());
        assert!(matches!(
            epoch.start(current, (), true, || Ok(()), |_| unreachable!()),
            Ok(Some(()))
        ));
    }

    #[test]
    fn reconnect_cannot_revive_a_previous_subscription_epoch() {
        let epoch = Epoch::default();
        let notifications = Arc::new(AtomicU64::new(0));
        let seen = notifications.clone();
        epoch.set_handler(Arc::new(move || {
            seen.fetch_add(1, Ordering::Relaxed);
        }));
        let old = epoch.current();
        epoch.invalidate(); // CCCD removal/disconnect
        assert!(!epoch.matches(old));
        let reconnect = epoch.current();
        epoch.invalidate(); // fresh subscription or protocol transition
        assert!(!epoch.matches(old));
        assert!(!epoch.matches(reconnect));
        assert_eq!(notifications.load(Ordering::Acquire), 2);
    }
}
