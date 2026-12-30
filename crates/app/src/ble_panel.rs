//! Modeless BLE diagnostics and foreground relative control.
use crate::companion;
use crate::control::Snapshot;
use crate::local_bridge::Bridge;
use crate::shapes::{self, Shape};
use crate::theme;
use crate::toolbar::Tooltips;
use imirror_input_core::{DEFAULT_POINTER_SPEED, MAX_POINTER_SPEED, MIN_POINTER_SPEED};
use imirror_input_core::{
    metrics::now_ns,
    relative::{Direction, GuiAction, Mailbox, Step},
};
use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    sync::Arc,
};
use windows::Win32::UI::Controls::{
    ICC_BAR_CLASSES, INITCOMMONCONTROLSEX, InitCommonControlsEx, SetScrollInfo, TBM_SETLINESIZE,
    TBM_SETPAGESIZE, TBM_SETPOS, TBM_SETRANGEMAX, TBM_SETRANGEMIN, TBS_NOTICKS,
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::{ClientToScreen, HDC, InvalidateRect},
        System::{
            LibraryLoader::GetModuleHandleW,
            SystemServices::{SS_CENTERIMAGE, SS_RIGHT},
        },
        UI::{
            Input::KeyboardAndMouse::{EnableWindow, GetCapture, GetFocus},
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, w},
};
const DETAILS: i32 = 425;
const TARGETS: i32 = 426;
pub const SET_SPEED: usize = 430;
const SPEED_LABEL: i32 = 431;
const SPEED_SLIDER: i32 = 432;
const SPEED_HINT: i32 = 433;
const GUI_STATUS: i32 = 434;
const ARM: i32 = 435;
const RELEASE: i32 = 436;
const FIRST_ACTION: i32 = 437;
const BRIDGE: i32 = 446;
const READY: i32 = 447;
const TARGET_TITLE: i32 = 448;
const PAD_TITLE: i32 = 449;
const PAD_HINT: i32 = 450;
const DETAILS_TITLE: i32 = 451;
const SPEED_VALUE: i32 = 452;
const BRIDGE_TIMER: usize = 1;
const MODES: [(i32, &str); 3] = [
    (ARM, "Arm pad"),
    (BRIDGE, "Arm bridge"),
    (RELEASE, "Release"),
];
/// Screen readers name a list or text box after the label created just before it,
/// so the last two come right before the device list and the technical details.
const LABELS: [(i32, &str, isize); 8] = [
    (READY, "Bluetooth mouse not ready", 3 | theme::ON_CARD),
    (GUI_STATUS, "", 2 | theme::ON_CARD),
    (PAD_TITLE, "Pointer pad", 3),
    (
        PAD_HINT,
        "Inner arrows move a little. Outer arrows move farther.",
        2,
    ),
    (SPEED_LABEL, "Mouse speed", theme::ON_CARD),
    (
        SPEED_HINT,
        "For your own mouse only. The pad uses fixed steps.",
        2 | theme::ON_CARD,
    ),
    (TARGET_TITLE, "Send control to", theme::ON_CARD),
    (DETAILS_TITLE, "Technical details", 3),
];
const ACTIONS: [(&str, GuiAction); 9] = [
    ("Fine Left", GuiAction::Move(Direction::Left, Step::Fine)),
    ("Fine Up", GuiAction::Move(Direction::Up, Step::Fine)),
    ("Fine Down", GuiAction::Move(Direction::Down, Step::Fine)),
    ("Fine Right", GuiAction::Move(Direction::Right, Step::Fine)),
    (
        "Coarse Left",
        GuiAction::Move(Direction::Left, Step::Coarse),
    ),
    ("Coarse Up", GuiAction::Move(Direction::Up, Step::Coarse)),
    (
        "Coarse Down",
        GuiAction::Move(Direction::Down, Step::Coarse),
    ),
    (
        "Coarse Right",
        GuiAction::Move(Direction::Right, Step::Coarse),
    ),
    ("Left Click", GuiAction::Click),
];
// CommCtrl.h defines TBM_GETPOS as WM_USER; this alias is omitted by windows-rs 0.61.
const TBM_GETPOS: u32 = WM_USER;
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}
pub struct BlePanel {
    window: HWND,
    context: Box<PanelContext>,
    details: HWND,
    targets: HWND,
    speed: HWND,
    speed_value: HWND,
    tips: Tooltips,
    targets_shown: Vec<(String, String)>,
    last_text: String,
    language: Option<imirror_device::Language>,
}
struct PanelContext {
    owner: HWND,
    mailbox: Arc<Mailbox>,
    status: RefCell<String>,
    bridge: RefCell<Option<Bridge>>,
    live: Cell<bool>,
    notice: Cell<Option<&'static str>>,
    ready: Cell<bool>,
    /// Subscriber IDs in the same order as the names in the target list.
    clients: RefCell<Vec<String>>,
}
impl BlePanel {
    pub fn create(owner: HWND, mailbox: Arc<Mailbox>) -> windows::core::Result<Self> {
        // SAFETY: Created and used only by the owning UI thread. Owner remains
        // alive throughout the modeless window's lifetime. Child text is copied.
        unsafe {
            let instance = GetModuleHandleW(None)?;
            let controls = INITCOMMONCONTROLSEX {
                dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_BAR_CLASSES,
            };
            if !InitCommonControlsEx(&controls).as_bool() {
                return Err(windows::core::Error::from_win32());
            }
            let class = WNDCLASSW {
                hInstance: instance.into(),
                lpszClassName: w!("iMirrorReachBleDiagnostics"),
                lpfnWndProc: Some(panel_proc),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 {
                return Err(windows::core::Error::from_win32());
            }
            let context = Box::new(PanelContext {
                owner,
                mailbox,
                status: RefCell::default(),
                bridge: RefCell::default(),
                live: Cell::new(false),
                notice: Cell::new(None),
                ready: Cell::new(false),
                clients: RefCell::default(),
            });
            let scale = theme::dpi(owner) as i32;
            let window = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("iMirrorReachBleDiagnostics"),
                w!("iMirrorReach Diagnostics"),
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN | WS_VSCROLL,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                companion::WIDTH * scale / 96,
                companion::HEIGHT * scale / 96,
                Some(owner),
                None,
                Some(instance.into()),
                Some((&*context as *const PanelContext).cast()),
            )?;
            let result = (|| {
                let add =
                    |id: i32, class: PCWSTR, text: &str, style: WINDOW_STYLE, flags: isize| {
                        let text = wide(crate::i18n::tr(text));
                        let child = CreateWindowExW(
                            WINDOW_EX_STYLE::default(),
                            class,
                            PCWSTR(text.as_ptr()),
                            WS_CHILD | WS_VISIBLE | style,
                            0,
                            0,
                            1,
                            1,
                            Some(window),
                            Some(HMENU(id as usize as *mut c_void)),
                            Some(instance.into()),
                            None,
                        )?;
                        theme::add_flags(child, flags);
                        windows::core::Result::Ok(child)
                    };
                let label =
                    |(id, text, flags)| add(id, w!("STATIC"), text, WINDOW_STYLE::default(), flags);
                let [others @ .., details_title] = LABELS;
                for item in others {
                    label(item)?;
                }
                let targets = add(
                    TARGETS,
                    w!("COMBOBOX"),
                    "",
                    WS_TABSTOP
                        | WS_VSCROLL
                        | WINDOW_STYLE(
                            (CBS_DROPDOWNLIST | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS) as u32,
                        ),
                    theme::ON_CARD,
                )?;
                theme::style_combo(targets);
                let button = WS_TABSTOP | WS_DISABLED | WINDOW_STYLE(BS_OWNERDRAW as u32);
                for (id, title) in MODES {
                    theme::style_button(add(id, w!("BUTTON"), title, button, 0)?);
                }
                let tips = Tooltips::new(window)?;
                for (index, (title, _)) in ACTIONS.iter().enumerate() {
                    let id = FIRST_ACTION + index as i32;
                    let pad = (index as isize + 1) << theme::PAD_SHIFT;
                    theme::style_button(add(id, w!("BUTTON"), title, button, pad)?);
                }
                let speed = add(
                    SPEED_SLIDER,
                    w!("msctls_trackbar32"),
                    "Mouse speed",
                    WS_TABSTOP | WINDOW_STYLE(TBS_NOTICKS),
                    theme::ON_CARD,
                )?;
                theme::style_slider(speed);
                for (message, wparam, value) in [
                    (TBM_SETRANGEMIN, 0, MIN_POINTER_SPEED as isize),
                    (TBM_SETRANGEMAX, 1, MAX_POINTER_SPEED as isize),
                    (TBM_SETLINESIZE, 0, 5),
                    (TBM_SETPAGESIZE, 0, 25),
                    (TBM_SETPOS, 1, DEFAULT_POINTER_SPEED as isize),
                ] {
                    SendMessageW(speed, message, Some(WPARAM(wparam)), Some(LPARAM(value)));
                }
                let speed_value = add(
                    SPEED_VALUE,
                    w!("STATIC"),
                    "",
                    WINDOW_STYLE(SS_CENTERIMAGE.0 | SS_RIGHT.0),
                    theme::ON_CARD,
                )?;
                label(details_title)?;
                let details = add(
                    DETAILS,
                    w!("EDIT"),
                    "Starting BLE diagnostics...",
                    WS_VSCROLL
                        | WS_TABSTOP
                        | WINDOW_STYLE((ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32),
                    2 | theme::ON_CARD,
                )?;
                Ok((details, targets, speed, speed_value, tips))
            })();
            let (details, targets, speed, speed_value, tips) = match result {
                Ok(controls) => controls,
                Err(error) => {
                    let _ = DestroyWindow(window);
                    theme::forget(window);
                    return Err(error);
                }
            };
            theme::refresh(window).apply_fonts(window);
            layout(window);
            Ok(Self {
                window,
                context,
                details,
                targets,
                speed,
                speed_value,
                tips,
                targets_shown: Vec::new(),
                last_text: String::new(),
                language: None,
            })
        }
    }
    pub fn show(&self) {
        companion::open(self.context.owner, self.window, companion::Side::Left);
        // SAFETY: This modeless window belongs to the current UI thread.
        unsafe {
            let _ = ShowWindow(self.window, SW_SHOW);
            let _ = SetForegroundWindow(self.window);
        }
        refresh_gui(self.window, &self.context);
    }
    pub fn handle(&self) -> HWND {
        self.window
    }
    pub fn hide(&self) {
        self.context.mailbox.release_gui(None);
        // SAFETY: This modeless diagnostic window belongs to the UI thread.
        unsafe {
            let _ = ShowWindow(self.window, SW_HIDE);
        }
    }
    pub fn update(&mut self, input: &Snapshot, live: bool) {
        self.context.live.set(live);
        if !live && self.context.bridge.borrow().is_some() {
            self.context
                .notice
                .set(Some("Bridge stopped: video disconnected."));
            stop_panel(self.window, &self.context);
        }
        let language = crate::i18n::language();
        if self.language != Some(language) {
            self.language = Some(language);
            // SAFETY: Update only this diagnostic window's title/buttons. Protocol
            // names, peer data and raw driver errors remain technical text.
            unsafe {
                let title = wide(crate::i18n::tr("iMirrorReach Diagnostics"));
                let _ = SetWindowTextW(self.window, PCWSTR(title.as_ptr()));
                let relabel = |id, name: &str| {
                    let control = GetDlgItem(Some(self.window), id).ok()?;
                    let caption = wide(crate::i18n::tr(name));
                    let _ = SetWindowTextW(control, PCWSTR(caption.as_ptr()));
                    Some(control)
                };
                for (id, name) in MODES {
                    relabel(id, name);
                }
                for (id, name, _) in LABELS {
                    relabel(id, name);
                }
                for (index, (name, _)) in ACTIONS.iter().enumerate() {
                    if let Some(button) = relabel(FIRST_ACTION + index as i32, name) {
                        self.tips.set(button, name);
                    }
                }
                self.context.status.borrow_mut().clear();
                self.show_ready(self.context.ready.get());
                layout(self.window);
            }
        }
        let d = &input.ble;
        let ready = input.ready && (input.mode == 2 || d.mouse_ready());
        if self.context.ready.get() != ready {
            self.show_ready(ready);
        }
        let percent =
            if (MIN_POINTER_SPEED..=MAX_POINTER_SPEED).contains(&input.pointer_speed_percent) {
                input.pointer_speed_percent
            } else {
                DEFAULT_POINTER_SPEED
            };
        let yes = |v: bool| if v { "YES" } else { "NO" };
        let adapter=d.adapter.as_ref().map(|a|format!(
            "Bluetooth adapter: {}\r\nPeripheral role supported: {} | LE supported: {}\r\nComputer name: {}\r\nAdapter ID: {}\r\nRadio state: {}",
            a.adapter_name,yes(a.peripheral),yes(a.low_energy),a.computer_name,a.adapter_id,a.radio_state))
            .unwrap_or_else(||"Bluetooth adapter: awaiting probe".into());
        let selected = d
            .selected_target
            .as_deref()
            .unwrap_or("NONE - select the iPhone below");
        let mouse = if d.mouse_subscribers.is_empty() {
            "(none)".into()
        } else {
            d.mouse_subscribers.join("\r\n")
        };
        let keyboard = if d.keyboard_subscribers.is_empty() {
            "(none)".into()
        } else {
            d.keyboard_subscribers.join("\r\n")
        };
        let observations = &d.enumeration;
        let targets = target_names(&d.mouse_subscribers, observations);
        let events = observations
            .events
            .iter()
            .rev()
            .take(12)
            .rev()
            .map(|event| format!("{} {}", event.unix_ms, event.detail))
            .collect::<Vec<_>>()
            .join("\r\n");
        let peers = |values: &std::collections::BTreeMap<String, imirror_input_ble::Peer>| {
            values
                .values()
                .map(|p| format!("{} (paired at discovery={:?})", p.name, p.paired))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let stored = format!(
            "\r\nWindows stored subscriptions: mouse {}, keyboard {} (may remain cached after disconnect)",
            d.stored_mouse_subscriptions, d.stored_keyboard_subscriptions
        );
        let enumeration = format!(
            "{stored}\r\n\r\nBluetooth connected via LE: {} [{}]\r\nBluetooth connected via Classic: {} [{}]\r\nThese connections do not establish HID subscription.\r\nProtocol Mode: {} | Suspended: {}\r\nHID read counts: {:?}\r\nMouse subscription callbacks: {} | Keyboard subscription callbacks: {}\r\nGAP Appearance: {}\r\nCCCD: {}\r\n\r\nLive HID events (latest 12):\r\n{}",
            observations.connected_le.len(),
            peers(&observations.connected_le),
            observations.connected_classic.len(),
            peers(&observations.connected_classic),
            observations.protocol_mode,
            observations.suspended,
            observations.reads,
            observations.mouse_subscription_events,
            observations.keyboard_subscription_events,
            d.gap_appearance,
            d.cccd_support,
            events
        );
        let settings_notice = input
            .pointer_settings_notice
            .as_deref()
            .unwrap_or("Speed preference is saved automatically.");
        let text = format!(
            "Mouse speed: {percent}% (relative mouse only)\r\n{settings_notice}\r\n\r\n{adapter}\r\n\r\nHID service 0x1812 created: {}\r\nAdvertising status: {}\r\nSTARTED observed: {} | startup timeout: {} | error: {:?}\r\n\r\nActive mouse report subscribers: {}\r\n{mouse}\r\nActive keyboard report subscribers: {}\r\n{keyboard}\r\n\r\nSelected target subscriber: {selected}\r\nMouse report ready: {} | keyboard report ready: {}\r\n\r\n{}\r\nError: {}\r\nLast GUI action: {}\r\n\r\nLocal diagnostics: {}{enumeration}",
            yes(d.hid_service_created),
            d.advertising_status,
            yes(d.started_observed),
            yes(d.startup_timed_out),
            d.advertising_error,
            d.mouse_subscribers.len(),
            d.keyboard_subscribers.len(),
            yes(input.ready && d.mouse_ready()),
            yes(input.ready && d.keyboard_ready()),
            input.message,
            input.ble_error.as_deref().unwrap_or("none"),
            input.last_gui_action.as_deref().unwrap_or("not sent"),
            crate::control::diagnostic_path()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "unavailable".into())
        );
        let text = format!(
            "{text}\r\n\r\nControl ready: {} | Transition queue: {}/{}\r\nDiagnostic file error: {}\r\n\r\nInput performance (software latency, not phone display latency):\r\n{}",
            input.ready,
            input.transition_queue_depth,
            imirror_input_core::relative::MAX_TRANSITIONS,
            input.diagnostics_error.as_deref().unwrap_or("none"),
            // The native edit control needs CRLF to start a new line.
            format!("{:#?}", input.performance).replace('\n', "\r\n"),
        );
        let text = if input.wda_runtime.is_some() || input.mode == 2 {
            format!(
                "Advanced WDA control ready: {}\r\n{}\r\nCurrent error: {}\r\n\r\nBLE is not the selected backend. Its subscription and speed fields do not apply.\r\n\r\nWDA session: {}\r\n\r\nLast failed operation (retained across sessions): {}\r\n\r\nClick path: {}\r\n\r\nRuntime: {}",
                input.ready,
                input.message,
                input.ble_error.as_deref().unwrap_or("none"),
                input
                    .wda_metrics
                    .as_ref()
                    .unwrap_or(&serde_json::Value::Null),
                input
                    .wda_last_failure
                    .as_ref()
                    .unwrap_or(&serde_json::Value::Null),
                crate::wda_input_trace::snapshot(),
                input
                    .wda_runtime
                    .as_ref()
                    .unwrap_or(&serde_json::Value::Null)
            )
        } else {
            text
        };
        // SAFETY: HWNDs are retained by this panel; Win32 copies strings synchronously.
        unsafe {
            let _ = EnableWindow(self.speed, true);
            if GetCapture() != self.speed {
                SendMessageW(
                    self.speed,
                    TBM_SETPOS,
                    Some(WPARAM(1)),
                    Some(LPARAM(percent as isize)),
                );
                set_text(self.speed_value, &format!("{percent}%"));
            }
            if text != self.last_text {
                let utf16 = wide(&text);
                let _ = SetWindowTextW(self.details, PCWSTR(utf16.as_ptr()));
                self.last_text = text;
            }
            if self.targets_shown != targets {
                SendMessageW(self.targets, CB_RESETCONTENT, None, None);
                for (_, name) in &targets {
                    let name = wide(name);
                    SendMessageW(
                        self.targets,
                        CB_ADDSTRING,
                        None,
                        Some(LPARAM(name.as_ptr() as isize)),
                    );
                }
                self.context
                    .clients
                    .replace(targets.iter().map(|(id, _)| id.clone()).collect());
                self.targets_shown = targets;
            }
            let selection = d
                .selected_target
                .as_ref()
                .and_then(|id| self.targets_shown.iter().position(|(x, _)| x == id));
            // Leave an open list alone, so an update cannot move the user's choice.
            let wanted = selection.map_or(-1, |index| index as isize);
            if SendMessageW(self.targets, CB_GETDROPPEDSTATE, None, None).0 == 0
                && SendMessageW(self.targets, CB_GETCURSEL, None, None).0 != wanted
            {
                SendMessageW(
                    self.targets,
                    CB_SETCURSEL,
                    Some(WPARAM(wanted as usize)),
                    None,
                );
            }
        }
        refresh_gui(self.window, &self.context);
    }
    fn show_ready(&self, ready: bool) {
        self.context.ready.set(ready);
        // SAFETY: Owned label and window; the dot beside the label is repainted.
        unsafe {
            if let Ok(label) = GetDlgItem(Some(self.window), READY) {
                set_text(
                    label,
                    crate::i18n::tr(if ready {
                        "Ready to control the iPhone"
                    } else {
                        "Bluetooth mouse not ready"
                    }),
                );
            }
            let _ = InvalidateRect(Some(self.window), None, true);
        }
    }
}
/// Change a label only when needed, so periodic updates do not flicker.
fn set_text(window: HWND, text: &str) {
    let text = wide(text);
    let mut old = [0u16; 128];
    // SAFETY: Owned control, fixed writable buffer and NUL-terminated input.
    unsafe {
        let count = GetWindowTextW(window, &mut old).max(0) as usize;
        if old[..count] != text[..text.len() - 1] {
            let _ = SetWindowTextW(window, PCWSTR(text.as_ptr()));
        }
    }
}
/// Subscriber IDs with the names Windows knows. Addresses are not shown in the
/// list; equal names are numbered. Unknown subscribers keep their full ID.
fn target_names(ids: &[String], seen: &imirror_input_ble::Observation) -> Vec<(String, String)> {
    fn name<'a>(seen: &'a imirror_input_ble::Observation, id: &'a str) -> &'a str {
        seen.connected_le
            .get(id)
            .map(|peer| peer.name.trim())
            .filter(|name| !name.is_empty())
            .unwrap_or(id)
    }
    ids.iter()
        .enumerate()
        .map(|(index, id)| {
            let same = |other: &&String| name(seen, other) == name(seen, id);
            let text = if ids.iter().filter(same).count() > 1 {
                let number = ids[..=index].iter().filter(same).count();
                format!("{} ({number})", name(seen, id))
            } else {
                name(seen, id).to_owned()
            };
            (id.clone(), text)
        })
        .collect()
}
impl Drop for BlePanel {
    fn drop(&mut self) {
        // SAFETY: Owner may already have destroyed its modeless child. Check validity first.
        unsafe {
            if IsWindow(Some(self.window)).as_bool() {
                let _ = DestroyWindow(self.window);
            }
            theme::forget(self.window);
        }
    }
}
/// Vertical positions at 100% scale. The pad is centred; technical details take
/// whatever height is left.
const STATUS_CARD: (i32, i32) = (12, 146);
const DIVIDER: i32 = 94;
const PAD_CENTER: i32 = 346;
const PAD_OUTER: i32 = 112;
const PAD_INNER: i32 = 68;
const SPEED_CARD: (i32, i32) = (500, 592);
const DETAILS_TOP: i32 = 612;
/// A window shorter than this scrolls instead of hiding the technical details.
const LEAST: i32 = DETAILS_TOP + 26 + 150 + 16;
/// The drawing area, moved up by the scroll position and at least `LEAST` tall.
fn content(hwnd: HWND, theme: &theme::Theme) -> RECT {
    let mut client = RECT::default();
    let mut info = SCROLLINFO {
        cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
        fMask: SIF_POS,
        ..Default::default()
    };
    // SAFETY: Read-only size and scroll position of this live window.
    unsafe {
        let _ = GetClientRect(hwnd, &mut client);
        let _ = GetScrollInfo(hwnd, SB_VERT, &mut info);
    }
    client.top = -info.nPos;
    client.bottom = client.top + client.bottom.max(theme.px(LEAST));
    client
}
/// Scroll just enough to show a control reached with the keyboard.
pub fn reveal_focus(hwnd: HWND) {
    // SAFETY: Read-only geometry of the focused child of this live window.
    unsafe {
        let focus = GetFocus();
        let (mut child, mut client) = (RECT::default(), RECT::default());
        if !IsChild(hwnd, focus).as_bool()
            || GetWindowRect(focus, &mut child).is_err()
            || GetClientRect(hwnd, &mut client).is_err()
        {
            return;
        }
        let mut origin = POINT::default();
        let _ = ClientToScreen(hwnd, &mut origin);
        let (top, bottom) = (child.top - origin.y, child.bottom - origin.y);
        let delta = if top < 8 {
            top - 8
        } else {
            (bottom + 8 - client.bottom).max(0).min(top - 8)
        };
        if delta != 0 {
            crate::settings_window::scroll(hwnd, -1, delta);
            layout(hwnd);
        }
    }
}
fn layout(hwnd: HWND) {
    let theme = theme::current(hwnd);
    let px = |n| theme.px(n);
    // SAFETY: Only handles of this live panel's own child controls are used.
    unsafe {
        let mut view = RECT::default();
        if GetClientRect(hwnd, &mut view).is_err() {
            return;
        }
        let info = SCROLLINFO {
            cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
            fMask: SIF_RANGE | SIF_PAGE,
            nMax: view.bottom.max(px(LEAST)) - 1,
            nPage: view.bottom.max(1) as u32,
            ..Default::default()
        };
        SetScrollInfo(hwnd, SB_VERT, &info, true);
        // Read again: the scroll bar may have changed the width.
        let client = content(hwnd, &theme);
        let place = |id, x: i32, y: i32, w: i32, h: i32| {
            if let Ok(control) = GetDlgItem(Some(hwnd), id) {
                theme::place(control, x, client.top + y, w.max(1), h.max(1));
            }
        };
        let (left, right) = (px(16), client.right - px(16));
        let (inner, inner_width) = (left + px(14), right - left - px(28));
        let top = px(STATUS_CARD.0);
        place(
            READY,
            inner + px(18),
            top + px(12),
            inner_width - px(18),
            px(20),
        );
        // Room for two lines: the bridge label is long.
        place(GUI_STATUS, inner, top + px(38), inner_width, px(36));
        let target = px(DIVIDER) + px(10);
        let title = GetDlgItem(Some(hwnd), TARGET_TITLE)
            .map(|label| theme.text_width(label))
            .unwrap_or(0)
            .min(inner_width / 2);
        place(TARGET_TITLE, inner, target + px(6), title, px(20));
        let list = inner + title + px(14);
        place(TARGETS, list, target, right - px(14) - list, px(160));

        place(PAD_TITLE, left + px(2), px(162), right - left, px(20));
        let gap = px(8);
        let width = (right - left - 2 * gap) / 3;
        for (index, (id, _)) in MODES.into_iter().enumerate() {
            let x = left + index as i32 * (width + gap);
            place(id, x, px(188), width, px(34));
        }
        let center = (client.right / 2, px(PAD_CENTER));
        for index in 0..ACTIONS.len() as i32 {
            let (distance, size) = match index {
                0..4 => (px(48), px(32)),
                4..8 => (px(90), px(36)),
                _ => (0, px(56)),
            };
            let (dx, dy) = if index == 8 {
                (0, 0)
            } else {
                [(-1, 0), (0, -1), (0, 1), (1, 0)][(index % 4) as usize]
            };
            place(
                FIRST_ACTION + index,
                center.0 + dx * distance - size / 2,
                center.1 + dy * distance - size / 2,
                size,
                size,
            );
        }
        if let Ok(hint) = GetDlgItem(Some(hwnd), PAD_HINT) {
            let width = theme.text_width(hint).min(right - left);
            place(PAD_HINT, center.0 - width / 2, px(466), width, px(18));
        }

        let top = px(SPEED_CARD.0);
        place(
            SPEED_LABEL,
            inner,
            top + px(10),
            inner_width - px(60),
            px(20),
        );
        place(SPEED_VALUE, right - px(74), top + px(8), px(60), px(24));
        // The track starts a little inside the slider, so move it out to line up.
        place(
            SPEED_SLIDER,
            inner - px(6),
            top + px(36),
            inner_width + px(12),
            px(24),
        );
        place(SPEED_HINT, inner, top + px(66), inner_width, px(18));

        place(
            DETAILS_TITLE,
            left + px(2),
            px(DETAILS_TOP),
            right - left,
            px(20),
        );
        let card = details_card(&theme, &client);
        place(
            DETAILS,
            inner,
            card.top - client.top + px(8),
            card.right - inner - px(4),
            card.bottom - card.top - px(16),
        );
        let _ = InvalidateRect(Some(hwnd), None, true);
    }
}
fn details_card(theme: &theme::Theme, client: &RECT) -> RECT {
    let top = client.top + theme.px(DETAILS_TOP + 26);
    RECT {
        left: theme.px(16),
        top,
        right: client.right - theme.px(16),
        bottom: client.bottom - theme.px(16),
    }
}
fn paint(hwnd: HWND, dc: HDC, ready: bool) {
    let theme = theme::current(hwnd);
    let px = |n| theme.px(n);
    let client = content(hwnd, &theme);
    let y = |n| client.top + px(n);
    let card = |(top, bottom)| {
        theme.card(RECT {
            left: px(16),
            top: y(top),
            right: client.right - px(16),
            bottom: y(bottom),
        })
    };
    let disc = |radius, fill, line| Shape::Disc {
        x: client.right / 2,
        y: y(PAD_CENTER),
        radius: px(radius),
        fill,
        line,
    };
    shapes::draw(
        dc,
        client,
        theme.background,
        &[
            card(STATUS_CARD),
            theme.divider(px(30), client.right - px(16), y(DIVIDER)),
            Shape::Disc {
                x: px(35),
                y: y(STATUS_CARD.0 + 22),
                radius: px(5),
                fill: if ready { theme.ready } else { theme.muted },
                line: None,
            },
            disc(PAD_OUTER, theme.surface, Some(theme.border)),
            disc(PAD_INNER, theme.well, None),
            card(SPEED_CARD),
            theme.card(details_card(&theme, &client)),
        ],
    );
}
fn stop_panel(hwnd: HWND, context: &PanelContext) {
    context.mailbox.release_gui(None);
    if context.bridge.take().is_some() {
        // SAFETY: this timer belongs only to this panel.
        unsafe {
            let _ = KillTimer(Some(hwnd), BRIDGE_TIMER);
        }
    }
}
fn refresh_gui(hwnd: HWND, context: &PanelContext) {
    // SAFETY: Only controls owned by this live panel are updated.
    unsafe {
        let available = GetForegroundWindow() == hwnd && context.mailbox.gui_available();
        let armed = available && context.mailbox.gui_armed();
        let bridge = context
            .bridge
            .borrow()
            .as_ref()
            .filter(|pipe| context.mailbox.bridge_current(pipe.generation))
            .map(Bridge::label);
        let status = if armed {
            "Pad armed. Watch the iPhone pointer. Ctrl+Alt+Q releases."
        } else if let Some(notice) = context.notice.get() {
            notice
        } else if available && !context.live.get() {
            "Arm the pad to move and click. The bridge also needs the iPhone picture."
        } else if available {
            "Arm the pad to move and click, or arm the bridge for a local agent."
        } else {
            "To arm, connect Bluetooth and keep this window in front."
        };
        let text = if let Some(label) = &bridge {
            label.clone()
        } else {
            crate::i18n::tr(status).to_string()
        };
        if *context.status.borrow() != text
            && let Ok(label) = GetDlgItem(Some(hwnd), GUI_STATUS)
        {
            let caption = wide(&text);
            context.status.replace(text);
            let _ = SetWindowTextW(label, PCWSTR(caption.as_ptr()));
        }
        let can_arm = available && !armed && context.bridge.borrow().is_none();
        for (id, enabled) in [
            (ARM, can_arm),
            (BRIDGE, can_arm && context.live.get()),
            (RELEASE, armed || bridge.is_some()),
        ]
        .into_iter()
        .chain((0..ACTIONS.len() as i32).map(|i| (FIRST_ACTION + i, armed && bridge.is_none())))
        {
            if let Ok(button) = GetDlgItem(Some(hwnd), id) {
                let _ = EnableWindow(button, enabled);
            }
        }
    }
}
unsafe extern "system" fn panel_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: WM_NCCREATE installs a pointer to the boxed context, which outlives
    // DestroyWindow. The procedure uses shared references during reentrant calls.
    unsafe {
        if msg == WM_NCCREATE {
            let create = &*(lparam.0 as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
        }
        let Some(context) =
            (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const PanelContext).as_ref()
        else {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };
        if msg == WM_ERASEBKGND {
            paint(hwnd, HDC(wparam.0 as *mut c_void), context.ready.get());
            return LRESULT(1);
        }
        if let Some(result) = theme::paint_message(hwnd, msg, wparam, lparam) {
            return result;
        }
        match msg {
            WM_THEMECHANGED | WM_SETTINGCHANGE => {
                theme::refresh(hwnd);
                layout(hwnd);
                return LRESULT(0);
            }
            WM_SIZE => {
                layout(hwnd);
                return LRESULT(0);
            }
            WM_VSCROLL => {
                crate::settings_window::scroll(hwnd, (wparam.0 & 0xffff) as i32, 0);
                layout(hwnd);
                return LRESULT(0);
            }
            WM_MOUSEWHEEL => {
                let steps = i32::from((wparam.0 >> 16) as u16 as i16);
                let distance = -steps * theme::current(hwnd).px(48) / 120;
                crate::settings_window::scroll(hwnd, -1, distance);
                layout(hwnd);
                return LRESULT(0);
            }
            WM_EXITSIZEMOVE => {
                companion::dropped(hwnd);
                return LRESULT(0);
            }
            WM_CLOSE => {
                stop_panel(hwnd, context);
                let _ = ShowWindow(hwnd, SW_HIDE);
                return LRESULT(0);
            }
            WM_ACTIVATE if wparam.0 & 0xffff == WA_INACTIVE as usize => {
                if context.bridge.borrow().is_none() {
                    stop_panel(hwnd, context);
                }
            }
            WM_SHOWWINDOW if wparam.0 == 0 => stop_panel(hwnd, context),
            WM_DESTROY => stop_panel(hwnd, context),
            WM_TIMER if wparam.0 == BRIDGE_TIMER => {
                let active = context.live.get()
                    && IsWindowVisible(hwnd).as_bool()
                    && !IsIconic(hwnd).as_bool()
                    && !IsIconic(context.owner).as_bool();
                let reason = context.bridge.borrow_mut().as_mut().and_then(|bridge| {
                    if !active {
                        Some("Bridge stopped: window hidden or minimized.")
                    } else if !context.mailbox.bridge_current(bridge.generation) {
                        Some("Bridge released: control stopped or target changed.")
                    } else if !bridge.poll(&context.mailbox) {
                        Some("Bridge stopped: delivery unconfirmed. Check phone.")
                    } else {
                        None
                    }
                });
                if let Some(message) = reason {
                    context.notice.set(Some(message));
                    stop_panel(hwnd, context);
                    refresh_gui(hwnd, context);
                }
                return LRESULT(0);
            }
            WM_DPICHANGED => {
                theme::refresh(hwnd);
                let bounds = &*(lparam.0 as *const RECT);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    bounds.left,
                    bounds.top,
                    bounds.right - bounds.left,
                    bounds.bottom - bounds.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                layout(hwnd);
                return LRESULT(0);
            }
            WM_GETMINMAXINFO => {
                let scale = theme::dpi(hwnd) as i32;
                let info = &mut *(lparam.0 as *mut MINMAXINFO);
                info.ptMinTrackSize.x = info.ptMinTrackSize.x.max(380 * scale / 96);
                info.ptMinTrackSize.y = info.ptMinTrackSize.y.max(360 * scale / 96);
                return LRESULT(0);
            }
            WM_HSCROLL => {
                if let Ok(slider) = GetDlgItem(Some(hwnd), SPEED_SLIDER)
                    && lparam.0 == slider.0 as isize
                {
                    let percent = SendMessageW(slider, TBM_GETPOS, None, None)
                        .0
                        .clamp(MIN_POINTER_SPEED as isize, MAX_POINTER_SPEED as isize);
                    if let Ok(value) = GetDlgItem(Some(hwnd), SPEED_VALUE) {
                        set_text(value, &format!("{percent}%"));
                    }
                    let _ = PostMessageW(
                        Some(context.owner),
                        WM_COMMAND,
                        WPARAM(SET_SPEED),
                        LPARAM(percent),
                    );
                }
                return LRESULT(0);
            }
            WM_COMMAND => {
                let id = (wparam.0 & 0xffff) as i32;
                if id == TARGETS
                    && (wparam.0 >> 16) as u32 == CBN_SELCHANGE
                    && let Ok(targets) = GetDlgItem(Some(hwnd), TARGETS)
                    && targets.0 as isize == lparam.0
                {
                    // The list and these IDs change together on this UI thread.
                    let index = SendMessageW(targets, CB_GETCURSEL, None, None).0;
                    let id = usize::try_from(index)
                        .ok()
                        .and_then(|index| context.clients.borrow().get(index).cloned());
                    if let Some(id) = id {
                        context.mailbox.select_target(id);
                    }
                } else if GetForegroundWindow() == hwnd
                    && IsWindowVisible(hwnd).as_bool()
                    && crate::ui_input::native_click(hwnd, wparam, lparam)
                {
                    match id {
                        ARM if context.bridge.borrow().is_none() => {
                            context.notice.set(None);
                            context.mailbox.arm_gui();
                        }
                        BRIDGE if context.live.get() && context.bridge.borrow().is_none() => {
                            if let Some(generation) = context.mailbox.arm_bridge() {
                                context.notice.set(None);
                                match Bridge::open(generation) {
                                    Ok(pipe)
                                        if SetTimer(Some(hwnd), BRIDGE_TIMER, 25, None) != 0 =>
                                    {
                                        context.bridge.replace(Some(pipe));
                                    }
                                    _ => {
                                        context
                                            .notice
                                            .set(Some("Bridge unavailable. Check the local pipe."));
                                        stop_panel(hwnd, context);
                                    }
                                }
                            }
                        }
                        RELEASE => stop_panel(hwnd, context),
                        _ => {
                            if let Some((_, action)) = ACTIONS.get((id - FIRST_ACTION) as usize) {
                                context.mailbox.queue_gui(*action, now_ns());
                            }
                        }
                    }
                    refresh_gui(hwnd, context);
                }
                return LRESULT(0);
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn target_names_hide_addresses_and_number_equal_names() {
        let mut seen = imirror_input_ble::Observation::default();
        for (id, name) in [("le-1", "iPhone"), ("le-2", "iPhone"), ("le-3", "iPad")] {
            let peer = imirror_input_ble::Peer {
                id: id.into(),
                name: name.into(),
                paired: Some(true),
            };
            seen.connected_le.insert(id.into(), peer);
        }
        let ids = ["le-1", "le-2", "le-3", "le-4"].map(String::from);
        let names: Vec<_> = target_names(&ids, &seen)
            .into_iter()
            .map(|(id, name)| {
                assert!(ids.contains(&id));
                name
            })
            .collect();
        // An unknown subscriber stays identifiable.
        assert_eq!(names, ["iPhone (1)", "iPhone (2)", "iPad", "le-4"]);
    }
}
