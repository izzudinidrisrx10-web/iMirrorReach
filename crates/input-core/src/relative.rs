//! One movement accumulator plus ordered, lossless button/key transitions.
//! Physical motion has no FIFO. The local GUI uses short, ordered requests.
use crate::{
    PointerScale,
    metrics::{Metrics, now_ns},
};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU16, Ordering},
    },
};

pub const MAX_TRANSITIONS: usize = 128;
const MAX_GUI_QUEUE: usize = 8;
const MAX_GUI_AGE_NS: u64 = 500_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Fine,
    Coarse,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuiAction {
    Move(Direction, Step),
    Relative(i8, i8),
    /// Hold the primary button, repeat this step DRAG_REPORTS times, then release.
    Drag(i8, i8),
    /// One key press and release: HID modifiers and usage.
    Key(u8, u8),
    Click,
}

pub const DRAG_REPORTS: u32 = 8;
const LEFT_SHIFT: u8 = 2;

impl GuiAction {
    /// Bounded input for a local agent. Shift is the only modifier and the keys
    /// are text, Enter, Escape, Backspace, Tab and arrows, so no system shortcut fits.
    pub fn bridge_allowed(self) -> bool {
        let bounded = |x: i8, y: i8, limit: u8| {
            (x != 0 || y != 0) && x.unsigned_abs() <= limit && y.unsigned_abs() <= limit
        };
        match self {
            Self::Relative(x, y) => bounded(x, y, 80),
            Self::Drag(x, y) => bounded(x, y, 60),
            Self::Key(modifiers, usage) => {
                matches!(modifiers, 0 | LEFT_SHIFT) && matches!(usage, 4..=49 | 51..=56 | 79..=82)
            }
            Self::Move(..) | Self::Click => true,
        }
    }
    pub fn delta(self) -> Option<(i32, i32)> {
        let (direction, step) = match self {
            Self::Click | Self::Drag(..) | Self::Key(..) => return None,
            Self::Relative(x, y) => return Some((i32::from(x), i32::from(y))),
            Self::Move(direction, step) => (direction, step),
        };
        let units = match step {
            Step::Fine => 8,
            Step::Coarse => 40,
        };
        Some(match direction {
            Direction::Up => (0, -units),
            Direction::Down => (0, units),
            Direction::Left => (-units, 0),
            Direction::Right => (units, 0),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuiRequest {
    pub action: GuiAction,
    generation: u64,
    queued: u64,
}

impl GuiRequest {
    pub fn expired(self, now: u64) -> bool {
        now.saturating_sub(self.queued) > MAX_GUI_AGE_NS
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetSelection {
    pub id: String,
    generation: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Timing {
    pub capture_generation: u64,
    pub received: u64,
    pub extracted: u64,
    pub queued: u64,
    pub latest: u64,
    pub button: u64,
    pub wheel: u64,
    pub motion_events: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Packet {
    Gui(GuiRequest),
    Button {
        previous: u8,
        buttons: u8,
        dx: i32,
        dy: i32,
        wheel: i32,
        timing: Timing,
    },
    Mouse {
        buttons: u8,
        dx: i32,
        dy: i32,
        wheel: i32,
        timing: Timing,
    },
    Keyboard {
        modifiers: u8,
        keys: [u8; 6],
        timing: Timing,
    },
}
impl Packet {
    pub fn is_neutral(self) -> bool {
        match self {
            Self::Gui(_) => false,
            Self::Mouse {
                buttons,
                dx,
                dy,
                wheel,
                ..
            }
            | Self::Button {
                buttons,
                dx,
                dy,
                wheel,
                ..
            } => buttons == 0 && dx == 0 && dy == 0 && wheel == 0,
            Self::Keyboard {
                modifiers, keys, ..
            } => modifiers == 0 && keys == [0; 6],
        }
    }
    pub fn timing(self) -> Timing {
        match self {
            Self::Gui(_) => Timing::default(),
            Self::Mouse { timing, .. }
            | Self::Keyboard { timing, .. }
            | Self::Button { timing, .. } => timing,
        }
    }
    fn expire_motion(&mut self, now: u64, age: u64, metrics: &Metrics) {
        if let Self::Mouse { dx, dy, timing, .. } | Self::Button { dx, dy, timing, .. } = self
            && timing.motion_events > 0
            && now.saturating_sub(timing.latest) > age
        {
            *dx = 0;
            *dy = 0;
            metrics
                .stale
                .fetch_add(timing.motion_events, Ordering::Relaxed);
            timing.motion_events = 0;
        }
    }
}
#[derive(Default)]
struct Motion {
    dx: i64,
    dy: i64,
    timing: Timing,
}
impl Motion {
    fn add(&mut self, dx: i32, dy: i32, received: u64, extracted: u64) {
        if self.timing.motion_events == 0 {
            self.timing.received = received;
            self.timing.extracted = extracted;
            self.timing.queued = now_ns();
        }
        self.dx = self.dx.saturating_add(i64::from(dx));
        self.dy = self.dy.saturating_add(i64::from(dy));
        self.timing.latest = received;
        self.timing.motion_events += 1;
    }
    fn packet(self, buttons: u8) -> Packet {
        Packet::Mouse {
            buttons,
            dx: self.dx.clamp(-32767, 32767) as i32,
            dy: self.dy.clamp(-32767, 32767) as i32,
            wheel: 0,
            timing: self.timing,
        }
    }
}
struct State {
    motion: Motion,
    transitions: VecDeque<Packet>,
    buttons: u8,
    modifiers: u8,
    keys: [u8; 6],
    gain: PointerScale,
    wheel_remainder: i32,
    gui_generation: u64,
    gui_armed: bool,
    bridge: Option<u64>,
    bridge_pending: Option<GuiRequest>,
    capture_generation: u64,
    target_generation: u64,
    target_blocked: bool,
    target_switch: Option<TargetSelection>,
    cancel_prepared: Option<Arc<dyn Fn() + Send + Sync>>,
}
impl Default for State {
    fn default() -> Self {
        Self {
            motion: Motion::default(),
            transitions: VecDeque::with_capacity(MAX_TRANSITIONS),
            buttons: 0,
            modifiers: 0,
            keys: [0; 6],
            gain: PointerScale::default(),
            wheel_remainder: 0,
            gui_generation: 0,
            gui_armed: false,
            bridge: None,
            bridge_pending: None,
            capture_generation: 0,
            target_generation: 0,
            target_blocked: false,
            target_switch: None,
            cancel_prepared: None,
        }
    }
}
pub struct Mailbox {
    state: Mutex<State>,
    submission: Mutex<()>,
    wake: Arc<dyn Fn() + Send + Sync>,
    pub metrics: Arc<Metrics>,
    pub captured: AtomicBool,
    pub ready: AtomicBool,
    pub enabled: AtomicBool,
    pub sensitivity: AtomicU16,
}
impl Mailbox {
    pub fn new(metrics: Arc<Metrics>, wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self {
            state: Mutex::new(State::default()),
            submission: Mutex::new(()),
            wake,
            metrics,
            captured: AtomicBool::new(false),
            ready: AtomicBool::new(false),
            enabled: AtomicBool::new(false),
            sensitivity: AtomicU16::new(100),
        }
    }
    pub fn wake(&self) {
        (self.wake)();
    }
    /// Install the BLE worker's atomic cancellation hook before publishing
    /// readiness. It runs under the state lock and must never reenter the mailbox.
    pub fn set_cancellation_handler(&self, cancel: Arc<dyn Fn() + Send + Sync>) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.cancel_prepared = Some(cancel);
    }
    pub fn capture(&self, initial_buttons: u8, at: u64) -> bool {
        self.capture_if_current(self.capture_generation(), initial_buttons, at)
    }
    pub fn capture_generation(&self) -> u64 {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .capture_generation
    }
    pub fn capture_if_current(&self, generation: u64, initial_buttons: u8, at: u64) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !self.available()
            || state.gui_armed
            || state.target_blocked
            || state.capture_generation != generation
            || self.captured.load(Ordering::Acquire)
        {
            return false;
        }
        self.captured.store(true, Ordering::Release);
        drop(state);
        self.mouse(0, 0, initial_buttons, 0, at, at);
        true
    }
    fn available(&self) -> bool {
        self.enabled.load(Ordering::Acquire) && self.ready.load(Ordering::Acquire)
    }
    pub fn gui_available(&self) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.gui_available_in(&state)
    }
    fn gui_available_in(&self, state: &State) -> bool {
        self.available() && !state.target_blocked && !self.captured.load(Ordering::Acquire)
    }
    pub fn arm_gui(&self) -> bool {
        self.arm_relative(false).is_some()
    }
    pub fn arm_bridge(&self) -> Option<u64> {
        self.arm_relative(true)
    }
    fn arm_relative(&self, bridge: bool) -> Option<u64> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !self.gui_available_in(&state) || state.gui_armed {
            return None;
        }
        state.gui_generation = state.gui_generation.wrapping_add(1);
        state.gui_armed = true;
        state.bridge = bridge.then_some(state.gui_generation);
        Some(state.gui_generation)
    }
    pub fn bridge_current(&self, generation: u64) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.bridge == Some(generation) && self.gui_available_in(&state)
    }
    /// An armed bridge owns pointer input, so physical capture is refused.
    pub fn bridge_armed(&self) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.bridge.is_some() && self.gui_available_in(&state)
    }
    pub fn gui_armed(&self) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.gui_armed && self.gui_available_in(&state)
    }
    pub fn queue_gui(&self, action: GuiAction, at: u64) -> bool {
        self.queue_relative(None, action, at)
    }
    pub fn queue_bridge(&self, generation: u64, action: GuiAction, at: u64) -> bool {
        self.queue_relative(Some(generation), action, at)
    }
    /// Only the BLE worker can complete an outstanding bridge action.
    pub fn submitted(&self, request: GuiRequest) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.bridge_pending == Some(request) {
            state.bridge_pending = None;
        }
    }
    pub fn bridge_submitted(&self, generation: u64) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.bridge == Some(generation)
            && state.bridge_pending.is_none()
            && self.gui_available_in(&state)
    }
    fn queue_relative(&self, bridge: Option<u64>, action: GuiAction, at: u64) -> bool {
        let submission = self.submission.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !state.gui_armed
            || state.bridge != bridge
            || state.bridge_pending.is_some()
            || !self.gui_available_in(&state)
        {
            return false;
        }
        let bridge_only = !matches!(action, GuiAction::Move(..) | GuiAction::Click);
        if (bridge_only && bridge.is_none()) || !action.bridge_allowed() {
            return false;
        }
        let pending = state
            .transitions
            .iter()
            .filter(|p| matches!(p, Packet::Gui(_)))
            .count();
        if pending >= MAX_GUI_QUEUE {
            // A dropped move could leave a subsequent click aimed at the wrong place.
            self.neutralize(&mut state);
            drop(state);
            drop(submission);
            self.wake();
            return false;
        }
        let generation = state.gui_generation;
        let request = GuiRequest {
            action,
            generation,
            queued: at,
        };
        state.bridge_pending = bridge.map(|_| request);
        state.transitions.push_back(Packet::Gui(request));
        drop(state);
        drop(submission);
        self.wake();
        true
    }
    pub fn gui_current(&self, request: GuiRequest) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.gui_current_in(&state, request)
    }
    fn gui_current_in(&self, state: &State, request: GuiRequest) -> bool {
        state.gui_armed
            && state.gui_generation == request.generation
            && self.gui_available_in(state)
    }
    /// Hold only until the BLE epoch reserves the report, before entering WinRT.
    pub fn gui_submission(&self, request: GuiRequest) -> Option<MutexGuard<'_, ()>> {
        self.submission_if(|state| {
            self.gui_current_in(state, request) && !request.expired(now_ns())
        })
    }
    /// Later reports of a drag that already started. Release still stops it, but
    /// its own duration must not expire it halfway.
    pub fn gui_continuation(&self, request: GuiRequest) -> Option<MutexGuard<'_, ()>> {
        self.submission_if(|state| self.gui_current_in(state, request))
    }
    /// Physical reports carrying input must also respect release and target selection.
    pub fn physical_submission(
        &self,
        generation: u64,
        neutral: bool,
    ) -> Option<MutexGuard<'_, ()>> {
        self.submission_if(|state| {
            neutral
                || (self.available()
                    && state.capture_generation == generation
                    && !state.target_blocked
                    && self.captured.load(Ordering::Acquire))
        })
    }
    fn submission_if(&self, allowed: impl FnOnce(&State) -> bool) -> Option<MutexGuard<'_, ()>> {
        let submission = self.submission.lock().unwrap_or_else(|e| e.into_inner());
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        allowed(&state).then_some(submission)
    }
    pub fn select_target(&self, id: String) {
        let submission = self.submission.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !self.enabled.load(Ordering::Acquire) {
            return;
        }
        state.target_generation = state.target_generation.wrapping_add(1);
        state.target_switch = Some(TargetSelection {
            id,
            generation: state.target_generation,
        });
        state.target_blocked = true;
        self.ready.store(false, Ordering::Release);
        self.captured.store(false, Ordering::Release);
        self.neutralize(&mut state);
        drop(state);
        drop(submission);
        self.wake();
    }
    pub fn take_target_switch(&self) -> Option<TargetSelection> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .target_switch
            .take()
    }
    pub fn target_selected(&self, selection: &TargetSelection) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.target_generation == selection.generation {
            state.target_blocked = false;
        }
    }
    pub fn reset_target_selection(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.target_generation = state.target_generation.wrapping_add(1);
        state.target_switch = None;
        state.target_blocked = false;
    }
    pub fn publish_ble_ready(&self, peer_ready: bool) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let ready = peer_ready && !state.target_blocked && self.enabled.load(Ordering::Acquire);
        if self.ready.swap(ready, Ordering::AcqRel) && !ready {
            self.captured.store(false, Ordering::Release);
            self.neutralize(&mut state);
        }
        ready
    }
    pub fn release_gui(&self, request: Option<GuiRequest>) {
        let submission = self.submission.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.gui_armed && request.is_none_or(|r| r.generation == state.gui_generation) {
            self.neutralize(&mut state);
            drop(state);
            drop(submission);
            self.wake();
        }
    }
    pub fn release(&self) {
        let submission = self.submission.lock().unwrap_or_else(|e| e.into_inner());
        self.clear_input();
        drop(submission);
        self.wake();
    }
    /// Focus changes release physical and GUI input. The user explicitly arms
    /// the local bridge to allow input while another Windows window has focus.
    pub fn release_on_focus_loss(&self) -> bool {
        let submission = self.submission.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.bridge.is_some() {
            return false;
        }
        self.captured.store(false, Ordering::Release);
        self.neutralize(&mut state);
        drop(state);
        drop(submission);
        self.wake();
        true
    }
    fn clear_input(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.captured.store(false, Ordering::Release);
        self.neutralize(&mut state);
    }
    /// Invalidate locally before the worker can finish any pending GATT operation.
    pub fn invalidate(&self) {
        // A WinRT callback can run while Notify is starting. Its peer epoch is
        // already invalidated, so clear local input without waiting on submission.
        self.ready.store(false, Ordering::Release);
        self.clear_input();
        self.wake();
    }
    fn neutralize(&self, state: &mut State) {
        if let Some(cancel) = &state.cancel_prepared {
            cancel();
        }
        state.capture_generation = state.capture_generation.wrapping_add(1);
        self.metrics
            .stale
            .fetch_add(state.motion.timing.motion_events, Ordering::Relaxed);
        state.motion = Motion::default();
        state.transitions.clear();
        state.gui_armed = false;
        state.bridge = None;
        state.bridge_pending = None;
        state.buttons = 0;
        state.keys = [0; 6];
        state.modifiers = 0;
        state.gain.reset();
        state.wheel_remainder = 0;
        // All-UP supersedes every queued release, including an UP whose DOWN
        // is already in flight. Reserved capacity makes emergency release infallible.
        {
            let at = now_ns();
            let timing = Timing {
                received: 0, // Safety neutral, not a physical input-latency sample.
                extracted: 0,
                queued: at,
                latest: at,
                ..Timing::default()
            };
            state.transitions.push_back(Packet::Mouse {
                buttons: 0,
                dx: 0,
                dy: 0,
                wheel: 0,
                timing,
            });
            state.transitions.push_back(Packet::Keyboard {
                modifiers: 0,
                keys: [0; 6],
                timing,
            });
        }
        self.metrics.pending(0);
    }
    fn overload(&self, state: &mut State) -> bool {
        if state.transitions.len() < MAX_TRANSITIONS {
            return false;
        }
        // Stop accepting presses. Never lose a release: collapse all outstanding
        // mouse/key UPs into two all-UP reports and return local capture immediately.
        self.captured.store(false, Ordering::Release);
        self.metrics.rejected.fetch_add(1, Ordering::Relaxed);
        self.neutralize(state);
        self.wake();
        true
    }
    pub fn transition_depth(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .transitions
            .len()
    }
    pub fn mouse(
        &self,
        dx: i32,
        dy: i32,
        buttons: u8,
        wheel_units: i32,
        received: u64,
        extracted: u64,
    ) {
        if !self.captured.load(Ordering::Acquire) {
            return;
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !self.captured.load(Ordering::Acquire) {
            return;
        }
        let gain = self.sensitivity.load(Ordering::Relaxed);
        if state.gain.percent() != gain {
            state.gain.set_percent(gain);
        }
        let (dx, dy) = state.gain.scale(dx, dy);
        self.metrics
            .scale
            .record(now_ns().saturating_sub(extracted));
        let had_motion = state.motion.timing.motion_events > 0;
        if dx != 0 || dy != 0 {
            state.motion.timing.capture_generation = state.capture_generation;
            if had_motion {
                self.metrics.coalesced.fetch_add(1, Ordering::Relaxed);
            }
            state.motion.add(dx, dy, received, extracted);
        }
        state.wheel_remainder = state.wheel_remainder.saturating_add(wheel_units);
        let wheel = state.wheel_remainder / 120;
        state.wheel_remainder %= 120;
        let changed = buttons != state.buttons;
        if changed || wheel != 0 {
            if self.overload(&mut state) {
                return;
            }
            let motion = std::mem::take(&mut state.motion);
            let mut timing = motion.timing;
            if timing.received == 0 {
                timing = Timing {
                    received,
                    extracted,
                    queued: now_ns(),
                    latest: received,
                    ..Timing::default()
                };
            }
            timing.capture_generation = state.capture_generation;
            if changed {
                timing.button = received;
            }
            if wheel != 0 {
                timing.wheel = received;
            }
            let dx = motion.dx.clamp(-32767, 32767) as i32;
            let dy = motion.dy.clamp(-32767, 32767) as i32;
            // A transition carries its pre-transition aggregate. The sender flushes
            // that movement with the PREVIOUS button state, then sends the transition.
            // This prevents the last drag segment from being applied after mouse-up.
            let previous = state.buttons;
            state.transitions.push_back(if changed {
                Packet::Button {
                    previous,
                    buttons,
                    dx,
                    dy,
                    wheel,
                    timing,
                }
            } else {
                Packet::Mouse {
                    buttons,
                    dx,
                    dy,
                    wheel,
                    timing,
                }
            });
            state.buttons = buttons;
            self.metrics.pending(0);
            drop(state);
            self.wake();
        } else {
            self.metrics
                .pending(u64::from(state.motion.timing.motion_events > 0));
            drop(state);
            if !had_motion && (dx != 0 || dy != 0) {
                self.wake();
            }
        }
    }
    pub fn key(&self, modifiers: u8, keys: [u8; 6], received: u64) {
        if !self.captured.load(Ordering::Acquire) {
            return;
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !self.captured.load(Ordering::Acquire) {
            return;
        }
        if (state.modifiers, state.keys) == (modifiers, keys) {
            return;
        }
        if self.overload(&mut state) {
            return;
        }
        state.modifiers = modifiers;
        state.keys = keys;
        let capture_generation = state.capture_generation;
        state.transitions.push_back(Packet::Keyboard {
            modifiers,
            keys,
            timing: Timing {
                capture_generation,
                received,
                extracted: received,
                queued: now_ns(),
                latest: received,
                ..Timing::default()
            },
        });
        drop(state);
        self.wake();
    }
    pub fn take(&self, now: u64, movement_due: bool, stale_age: u64) -> Option<Packet> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !movement_due && matches!(state.transitions.front(), Some(Packet::Gui(_))) {
            return None;
        }
        if let Some(mut packet) = state.transitions.pop_front() {
            packet.expire_motion(now, stale_age, &self.metrics);
            return Some(packet);
        }
        if !movement_due || state.motion.timing.motion_events == 0 {
            return None;
        }
        let motion = std::mem::take(&mut state.motion);
        let mut packet = motion.packet(state.buttons);
        self.metrics.pending(0);
        packet.expire_motion(now, stale_age, &self.metrics);
        if let Packet::Mouse { dx: 0, dy: 0, .. } = packet {
            return None;
        }
        Some(packet)
    }
    pub fn has_pending(&self) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.motion.timing.motion_events > 0 || !state.transitions.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_loss_only_preserves_explicit_background_bridge() {
        let m = Mailbox::new(Arc::new(Metrics::default()), Arc::new(|| {}));
        m.enabled.store(true, Ordering::Release);
        m.ready.store(true, Ordering::Release);
        assert!(m.capture(0, now_ns()));
        assert!(m.release_on_focus_loss());
        assert!(!m.captured.load(Ordering::Acquire));
        assert!(m.arm_gui());
        assert!(m.release_on_focus_loss());
        assert!(!m.gui_armed());
        let Some(generation) = m.arm_bridge() else {
            panic!("ready")
        };
        assert!(m.queue_bridge(generation, GuiAction::Relative(3, 0), now_ns()));
        assert!(!m.release_on_focus_loss());
        assert!(m.bridge_current(generation));
        assert!(!m.bridge_submitted(generation));
        m.release();
        assert!(!m.bridge_current(generation));
        assert_neutral_reports(&m);
    }

    #[test]
    fn armed_bridge_is_reported_while_it_blocks_physical_capture() {
        let m = Mailbox::new(Arc::new(Metrics::default()), Arc::new(|| {}));
        m.enabled.store(true, Ordering::Release);
        m.ready.store(true, Ordering::Release);
        assert!(!m.bridge_armed());
        assert!(m.arm_gui());
        assert!(!m.bridge_armed());
        m.release();
        assert!(m.arm_bridge().is_some());
        assert!(m.bridge_armed());
        assert!(!m.capture(0, now_ns()));
        m.release();
        assert!(!m.bridge_armed());
        assert!(m.capture(0, now_ns()));
    }

    #[test]
    fn bridge_completion_is_bound_to_one_report_and_session() {
        let m = Mailbox::new(Arc::new(Metrics::default()), Arc::new(|| {}));
        m.enabled.store(true, Ordering::Release);
        m.ready.store(true, Ordering::Release);
        let Some(id) = m.arm_bridge() else {
            panic!("ready")
        };
        for delta in [(0, 0), (-128, 0), (1, 81)] {
            assert!(!m.queue_bridge(id, GuiAction::Relative(delta.0, delta.1), now_ns()));
        }
        let move_xy = GuiAction::Relative(-80, 31);
        assert_eq!(move_xy.delta(), Some((-80, 31)));
        assert!(m.queue_bridge(id, move_xy, now_ns()));
        let Some(Packet::Gui(old)) = m.take(now_ns(), true, 100) else {
            panic!("move")
        };
        assert!(!m.queue_bridge(id, GuiAction::Click, now_ns()));
        assert!(!m.bridge_submitted(id));
        m.release();
        assert_neutral_reports(&m);
        let Some(new) = m.arm_bridge() else {
            panic!("ready")
        };
        assert!(m.queue_bridge(new, move_xy, now_ns()));
        let Some(Packet::Gui(current)) = m.take(now_ns(), true, 100) else {
            panic!("move")
        };
        m.submitted(old);
        assert!(!m.bridge_submitted(new));
        m.submitted(current);
        assert!(m.bridge_submitted(new));
        m.invalidate();
        assert!(!m.bridge_submitted(new));
    }

    #[test]
    fn drags_and_keys_are_bounded_and_need_the_bridge() {
        let m = Mailbox::new(Arc::new(Metrics::default()), Arc::new(|| {}));
        m.enabled.store(true, Ordering::Release);
        m.ready.store(true, Ordering::Release);
        assert!(m.arm_gui());
        for action in [
            GuiAction::Drag(-40, 0),
            GuiAction::Key(0, 4),
            GuiAction::Relative(1, 0),
        ] {
            assert!(!m.queue_gui(action, now_ns()));
        }
        m.release();
        assert_neutral_reports(&m);
        let Some(id) = m.arm_bridge() else {
            panic!("ready")
        };
        for action in [
            GuiAction::Drag(0, 0),
            GuiAction::Drag(61, 0),
            GuiAction::Drag(0, -128),
            GuiAction::Key(0, 0),
            GuiAction::Key(0, 3),
            GuiAction::Key(0, 50),
            GuiAction::Key(0, 57),
            GuiAction::Key(0, 101),
            GuiAction::Key(1, 4),  // Ctrl
            GuiAction::Key(4, 4),  // Alt
            GuiAction::Key(8, 11), // Command+H
            GuiAction::Key(10, 4),
        ] {
            assert!(!m.queue_bridge(id, action, now_ns()));
        }
        // A drag may outlive the queue limit, but never a release.
        assert!(m.queue_bridge(id, GuiAction::Drag(-40, 0), now_ns()));
        let Some(Packet::Gui(drag)) = m.take(now_ns(), true, 100) else {
            panic!("drag")
        };
        assert!(m.gui_submission(drag).is_some());
        std::thread::sleep(std::time::Duration::from_nanos(MAX_GUI_AGE_NS + 20_000_000));
        assert!(m.gui_submission(drag).is_none());
        assert!(m.gui_continuation(drag).is_some());
        m.release();
        assert!(m.gui_continuation(drag).is_none());
    }

    #[test]
    fn bridge_commands_cannot_cross_modes_release_or_target_switch() {
        let m = Mailbox::new(Arc::new(Metrics::default()), Arc::new(|| {}));
        assert_eq!(m.arm_bridge(), None);
        m.enabled.store(true, Ordering::Release);
        m.ready.store(true, Ordering::Release);
        let Some(first) = m.arm_bridge() else {
            panic!("ready")
        };
        assert!(!m.arm_gui());
        assert!(!m.capture(0, 1));
        assert!(!m.queue_gui(GuiAction::Click, now_ns()));
        assert!(m.queue_bridge(first, GuiAction::Click, now_ns()));
        let Some(Packet::Gui(request)) = m.take(now_ns(), true, 100) else {
            panic!("click")
        };
        m.release();
        assert!(m.arm_gui());
        assert!(!m.queue_bridge(first, GuiAction::Click, now_ns()));
        m.release_gui(None);
        let Some(second) = m.arm_bridge() else {
            panic!("ready")
        };
        assert_ne!(first, second);
        assert!(m.gui_submission(request).is_none());
        assert!(!m.queue_bridge(first, GuiAction::Click, now_ns()));
        assert!(m.queue_bridge(second, GuiAction::Click, now_ns()));
        m.select_target("other".into());
        assert!(!m.bridge_current(second));
        assert!(!m.queue_bridge(second, GuiAction::Click, now_ns()));
        assert_neutral_reports(&m);
    }

    #[test]
    fn gui_steps_have_fixed_signed_hid_deltas() {
        for (direction, fine, coarse) in [
            (Direction::Up, (0, -8), (0, -40)),
            (Direction::Down, (0, 8), (0, 40)),
            (Direction::Left, (-8, 0), (-40, 0)),
            (Direction::Right, (8, 0), (40, 0)),
        ] {
            assert_eq!(GuiAction::Move(direction, Step::Fine).delta(), Some(fine));
            assert_eq!(
                GuiAction::Move(direction, Step::Coarse).delta(),
                Some(coarse)
            );
        }
        assert_eq!(GuiAction::Click.delta(), None);
    }

    #[test]
    fn gui_is_opt_in_and_keeps_move_before_click_without_raw_capture() {
        let m = Mailbox::new(Arc::new(Metrics::default()), Arc::new(|| {}));
        let movement = GuiAction::Move(Direction::Up, Step::Fine);
        assert!(!m.arm_gui());
        m.enabled.store(true, Ordering::Release);
        m.ready.store(true, Ordering::Release);
        assert!(!m.queue_gui(movement, 1));
        assert!(m.capture(0, 1));
        assert!(!m.arm_gui());
        m.release();
        assert!(m.arm_gui());
        assert!(!m.capture(0, 2));
        assert!(m.queue_gui(movement, 2));
        assert!(m.queue_gui(GuiAction::Click, 3));
        assert_neutral_reports(&m);
        assert!(m.take(4, false, 100).is_none());
        for expected in [movement, GuiAction::Click] {
            let Some(Packet::Gui(request)) = m.take(4, true, 100) else {
                panic!("expected ordered GUI request");
            };
            assert_eq!(request.action, expected);
            assert!(m.gui_current(request));
        }
        assert!(m.take(4, true, 100).is_none());
    }

    #[test]
    fn gui_release_invalidates_in_flight_work_across_rearm() {
        let m = mailbox();
        m.release();
        assert_neutral_reports(&m);
        assert!(m.arm_gui());
        assert!(m.queue_gui(GuiAction::Click, 1));
        let Some(Packet::Gui(request)) = m.take(2, true, 100) else {
            panic!("expected GUI request");
        };
        assert!(m.queue_gui(GuiAction::Click, 2));
        m.release();
        assert!(!m.gui_current(request));
        assert!(m.arm_gui());
        assert!(!m.gui_current(request));
        m.release_gui(Some(request));
        assert!(m.gui_armed());
        assert_neutral_reports(&m);
        assert!(m.take(3, true, 100).is_none());

        m.invalidate();
        assert!(!m.arm_gui());
        m.ready.store(true, Ordering::Release);
        assert!(!m.queue_gui(GuiAction::Click, 4));
        assert_neutral_reports(&m);
        assert!(m.capture(0, 4));
    }

    #[test]
    fn physical_reports_and_pending_capture_expire_across_recapture() {
        let m = mailbox();
        // Start from a nonzero generation so missing stamps cannot pass.
        m.release();
        assert_neutral_reports(&m);
        assert!(m.capture(0, 2));
        let old = m.capture_generation();
        m.mouse(7, 3, 0, 0, 3, 3);
        let motion = m.take(3, true, 100);
        m.mouse(8, 2, 1, 0, 4, 4);
        let button = m.take(4, true, 100);
        m.mouse(0, 0, 1, 120, 5, 5);
        let wheel = m.take(5, true, 100);
        m.key(0, [4, 0, 0, 0, 0, 0], 6);
        let key = m.take(6, true, 100);
        assert!(m.physical_submission(old, false).is_some());

        m.release();
        assert!(!m.capture_if_current(old, 0, 7));
        assert!(m.capture(0, 8));
        assert_neutral_reports(&m);
        for packet in [motion, button, wheel, key] {
            let Some(packet) = packet else {
                panic!("expected a physical report");
            };
            assert!(!packet.is_neutral());
            let generation = packet.timing().capture_generation;
            assert_eq!(generation, old);
            assert!(m.physical_submission(generation, false).is_none());
        }
        assert!(m.physical_submission(old, true).is_some());
        assert!(
            m.physical_submission(m.capture_generation(), false)
                .is_some()
        );
    }

    #[test]
    fn dequeued_gui_work_cannot_start_submission_after_release_or_rearm() {
        let m = mailbox();
        m.release();
        assert_neutral_reports(&m);
        assert!(m.arm_gui());
        assert!(m.queue_gui(GuiAction::Click, now_ns()));
        let Some(Packet::Gui(request)) = m.take(now_ns(), true, 100) else {
            panic!("expected dequeued GUI request");
        };
        assert!(m.gui_current(request));
        m.release_gui(None);
        assert!(m.gui_submission(request).is_none());
        assert!(m.arm_gui());
        assert!(m.gui_submission(request).is_none());
        assert_neutral_reports(&m);
    }

    #[test]
    fn pending_target_blocks_old_readiness_and_superseded_selection_results() {
        let m = mailbox();
        m.release();
        assert_neutral_reports(&m);
        assert!(m.arm_gui());
        assert!(m.queue_gui(GuiAction::Click, now_ns()));
        let Some(Packet::Gui(request)) = m.take(now_ns(), true, 100) else {
            panic!("expected dequeued GUI request");
        };

        m.select_target("superseded before dequeue".into());
        m.select_target("first peer".into());
        let Some(first) = m.take_target_switch() else {
            panic!("expected first selection");
        };
        assert_eq!(first.id, "first peer");
        assert!(m.gui_submission(request).is_none());
        assert!(!m.publish_ble_ready(true));
        assert!(
            m.physical_submission(m.capture_generation(), false)
                .is_none()
        );
        assert!(
            m.physical_submission(m.capture_generation(), true)
                .is_some()
        );
        assert!(!m.arm_gui());
        assert!(!m.capture(0, now_ns()));

        m.select_target("second peer".into());
        m.target_selected(&first);
        assert!(!m.publish_ble_ready(true));
        let Some(second) = m.take_target_switch() else {
            panic!("expected newest selection");
        };
        assert_eq!(second.id, "second peer");
        m.invalidate(); // A failed select/disconnect must not unblock the previous peer.
        assert!(!m.publish_ble_ready(true));
        assert!(!m.queue_gui(GuiAction::Click, now_ns()));

        m.target_selected(&second);
        assert!(!m.publish_ble_ready(false));
        assert!(m.publish_ble_ready(true));
        assert!(!m.gui_armed());
        assert_neutral_reports(&m);
        assert!(m.arm_gui());
        assert!(m.gui_submission(request).is_none());
    }

    #[test]
    fn bluetooth_invalidation_can_clear_input_during_submission_start() {
        let m = mailbox();
        m.release();
        assert_neutral_reports(&m);
        assert!(m.arm_gui());
        assert!(m.queue_gui(GuiAction::Click, now_ns()));
        let Some(Packet::Gui(request)) = m.take(now_ns(), true, 100) else {
            panic!("expected dequeued GUI request");
        };
        let Some(submission) = m.gui_submission(request) else {
            panic!("expected submission guard");
        };
        assert!(matches!(
            m.submission.try_lock(),
            Err(std::sync::TryLockError::WouldBlock)
        ));
        // WinRT can wait for a callback while starting a report. Release the
        // guard after the timeout so a regression fails instead of hanging.
        std::thread::scope(|scope| {
            let (done, callback) = std::sync::mpsc::channel();
            let mailbox = &m;
            scope.spawn(move || {
                mailbox.invalidate();
                let _ = done.send(());
            });
            let invalidated = callback.recv_timeout(std::time::Duration::from_secs(2));
            drop(submission);
            assert!(invalidated.is_ok());
        });
        assert!(m.gui_submission(request).is_none());
        assert_neutral_reports(&m);
    }

    #[test]
    fn expired_or_overloaded_gui_queue_releases_without_late_click() {
        let m = mailbox();
        m.release();
        assert_neutral_reports(&m);
        assert!(m.arm_gui());
        assert!(m.queue_gui(GuiAction::Move(Direction::Down, Step::Fine), 1));
        assert!(m.queue_gui(GuiAction::Click, 2));
        let Some(Packet::Gui(request)) = m.take(MAX_GUI_AGE_NS + 2, true, 100) else {
            panic!("expected GUI request");
        };
        assert!(!request.expired(MAX_GUI_AGE_NS + 1));
        assert!(request.expired(MAX_GUI_AGE_NS + 2));
        m.release_gui(Some(request));
        assert!(!m.gui_armed());
        assert_neutral_reports(&m);
        assert!(m.take(MAX_GUI_AGE_NS + 2, true, 100).is_none());

        assert!(m.arm_gui());
        for _ in 0..MAX_GUI_QUEUE {
            assert!(m.queue_gui(GuiAction::Click, MAX_GUI_AGE_NS + 3));
        }
        assert!(!m.queue_gui(GuiAction::Click, MAX_GUI_AGE_NS + 3));
        assert!(!m.gui_armed());
        assert_neutral_reports(&m);
        assert!(m.take(MAX_GUI_AGE_NS + 4, true, 100).is_none());
    }

    fn assert_neutral_reports(m: &Mailbox) {
        assert!(matches!(
            m.take(0, false, 0),
            Some(packet @ Packet::Mouse { .. }) if packet.is_neutral()
        ));
        assert!(matches!(
            m.take(0, false, 0),
            Some(packet @ Packet::Keyboard { .. }) if packet.is_neutral()
        ));
    }
    #[test]
    fn overload_keeps_all_up_bounded_and_stops_new_presses() {
        let m = mailbox();
        for t in 0..10000 {
            m.mouse(0, 0, (t % 2) as u8, 120, t + 1, t + 1);
            m.key((t % 2) as u8, [4, 0, 0, 0, 0, 0], t + 1);
            assert!(m.transition_depth() <= MAX_TRANSITIONS);
        }
        assert!(!m.captured.load(Ordering::Acquire));
        assert!(matches!(
            m.take(20000, false, 100),
            Some(Packet::Mouse {
                buttons: 0,
                dx: 0,
                dy: 0,
                wheel: 0,
                ..
            })
        ));
        assert!(matches!(
            m.take(20001, false, 100),
            Some(Packet::Keyboard {
                modifiers: 0,
                keys: [0, 0, 0, 0, 0, 0],
                ..
            })
        ));
        assert!(m.take(20002, true, 100).is_none());
    }
    #[test]
    fn invalidation_clears_motion_even_with_worker_packet_in_flight() {
        let m = mailbox();
        m.mouse(4, 2, 1, 0, 2, 2);
        let _in_flight = m.take(3, false, 100);
        m.mouse(90, 30, 1, 0, 4, 4);
        m.invalidate();
        assert!(!m.ready.load(Ordering::Acquire));
        assert!(!m.capture(0, 5));
        assert_eq!(m.metrics.pending.load(Ordering::Relaxed), 0);
        assert!(matches!(
            m.take(6, false, 100),
            Some(Packet::Mouse {
                buttons: 0,
                dx: 0,
                dy: 0,
                ..
            })
        ));
    }
    #[test]
    fn taking_capture_does_not_hold_a_remote_button() {
        let m = mailbox();
        assert!(m.take(10, true, 100).is_none());
        m.mouse(20, 5, 0, 0, 11, 11);
        assert!(matches!(
            m.take(12, true, 100),
            Some(Packet::Mouse {
                buttons: 0,
                dx: 20,
                dy: 5,
                ..
            })
        ));
    }
    fn mailbox() -> Mailbox {
        let m = Mailbox::new(Arc::new(Metrics::default()), Arc::new(|| {}));
        m.ready.store(true, Ordering::Relaxed);
        m.enabled.store(true, Ordering::Relaxed);
        m.capture(0, 1);
        m
    }
    #[test]
    fn thousand_events_coalesce_to_one_packet_and_no_tail() {
        let m = mailbox();
        for t in 1..=1000 {
            m.mouse(1, -1, 0, 0, t, t);
        }
        assert_eq!(m.metrics.max_pending.load(Ordering::Relaxed), 1);
        assert!(matches!(
            m.take(1001, true, 10000),
            Some(Packet::Mouse {
                dx: 1000,
                dy: -1000,
                ..
            })
        ));
        assert!(m.take(1002, true, 10000).is_none());
        assert_eq!(m.metrics.coalesced.load(Ordering::Relaxed), 999);
    }
    #[test]
    fn button_transitions_preserve_order_without_movement_wait() {
        let m = mailbox();
        m.mouse(10, 0, 0, 0, 1, 1);
        m.mouse(0, 0, 1, 0, 2, 2);
        m.mouse(20, 0, 1, 0, 3, 3);
        m.mouse(0, 0, 0, 0, 4, 4);
        assert!(matches!(
            m.take(5, false, 100),
            Some(Packet::Button {
                buttons: 1,
                dx: 10,
                ..
            })
        ));
        assert!(matches!(
            m.take(6, false, 100),
            Some(Packet::Button {
                buttons: 0,
                dx: 20,
                ..
            })
        ));
        assert!(m.take(7, true, 100).is_none());
    }
    #[test]
    fn stale_motion_is_discarded_but_button_up_is_not() {
        let m = mailbox();
        m.mouse(50, 0, 1, 0, 1, 1);
        m.mouse(0, 0, 0, 0, 2, 2);
        assert!(matches!(
            m.take(100, false, 20),
            Some(Packet::Button {
                buttons: 1,
                dx: 0,
                ..
            })
        ));
        assert!(matches!(
            m.take(101, false, 20),
            Some(Packet::Button { buttons: 0, .. })
        ));
        assert_eq!(m.metrics.stale.load(Ordering::Relaxed), 1);
    }
    #[test]
    fn wheel_bypasses_motion_pacing_and_release_neutralizes() {
        let m = mailbox();
        m.mouse(0, 0, 0, 60, 1, 1);
        assert!(m.take(2, false, 100).is_none());
        m.mouse(0, 0, 0, 60, 3, 3);
        assert!(matches!(
            m.take(4, false, 100),
            Some(Packet::Mouse { wheel: 1, .. })
        ));
        m.key(2, [4, 0, 0, 0, 0, 0], 5);
        m.release();
        assert!(!m.captured.load(Ordering::Relaxed));
        assert!(matches!(
            m.take(6, false, 100),
            Some(Packet::Mouse { buttons: 0, .. })
        ));
        assert!(matches!(
            m.take(7, false, 100),
            Some(Packet::Keyboard {
                modifiers: 0,
                keys: [0, 0, 0, 0, 0, 0],
                ..
            })
        ));
    }
}
