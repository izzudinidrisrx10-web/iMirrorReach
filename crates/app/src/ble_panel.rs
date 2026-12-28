//! Modeless BLE diagnostics and foreground relative control.
use crate::control::Snapshot;
use crate::local_bridge::Bridge;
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
    ICC_BAR_CLASSES, INITCOMMONCONTROLSEX, InitCommonControlsEx, TBM_SETLINESIZE, TBM_SETPAGESIZE,
    TBM_SETPOS, TBM_SETRANGEMAX, TBM_SETRANGEMIN, TBS_AUTOTICKS,
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{COLOR_WINDOW, HBRUSH},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{EnableWindow, GetCapture},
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
const BRIDGE_TIMER: usize = 1;
const MODES: [(i32, &str); 3] = [
    (ARM, "Arm GUI Control"),
    (RELEASE, "Release"),
    (BRIDGE, "Arm Bridge (BG)"),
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
    speed_label: HWND,
    clients: Vec<String>,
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
                hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as *mut c_void),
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
            });
            let window = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("iMirrorReachBleDiagnostics"),
                w!("iMirrorReach - Advanced Diagnostics / BLE control"),
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                560,
                490,
                Some(owner),
                None,
                Some(instance.into()),
                Some((&*context as *const PanelContext).cast()),
            )?;
            let result = (|| {
                crate::app_icon::apply(window)?;
                let speed_label = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    w!("STATIC"),
                    w!("Mouse speed: loading..."),
                    WS_CHILD | WS_VISIBLE,
                    8,
                    8,
                    180,
                    26,
                    Some(window),
                    Some(HMENU(SPEED_LABEL as *mut c_void)),
                    Some(instance.into()),
                    None,
                )?;
                let speed = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    w!("msctls_trackbar32"),
                    w!("Mouse speed"),
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(TBS_AUTOTICKS),
                    190,
                    8,
                    550,
                    32,
                    Some(window),
                    Some(HMENU(SPEED_SLIDER as *mut c_void)),
                    Some(instance.into()),
                    None,
                )?;
                SendMessageW(
                    speed,
                    TBM_SETRANGEMIN,
                    Some(WPARAM(0)),
                    Some(LPARAM(MIN_POINTER_SPEED as isize)),
                );
                SendMessageW(
                    speed,
                    TBM_SETRANGEMAX,
                    Some(WPARAM(1)),
                    Some(LPARAM(MAX_POINTER_SPEED as isize)),
                );
                SendMessageW(speed, TBM_SETLINESIZE, None, Some(LPARAM(5)));
                SendMessageW(speed, TBM_SETPAGESIZE, None, Some(LPARAM(25)));
                SendMessageW(
                    speed,
                    TBM_SETPOS,
                    Some(WPARAM(1)),
                    Some(LPARAM(DEFAULT_POINTER_SPEED as isize)),
                );
                CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    w!("STATIC"),
                    w!("Mouse speed applies to physical capture. GUI buttons use fixed steps."),
                    WS_CHILD | WS_VISIBLE,
                    8,
                    44,
                    730,
                    24,
                    Some(window),
                    Some(HMENU(SPEED_HINT as *mut c_void)),
                    Some(instance.into()),
                    None,
                )?;
                let details = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    w!("EDIT"),
                    w!("Starting BLE diagnostics..."),
                    WS_CHILD
                        | WS_VISIBLE
                        | WS_BORDER
                        | WS_VSCROLL
                        | WINDOW_STYLE((ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32),
                    8,
                    8,
                    750,
                    450,
                    Some(window),
                    Some(HMENU(DETAILS as *mut c_void)),
                    Some(instance.into()),
                    None,
                )?;
                let targets = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    w!("COMBOBOX"),
                    w!(""),
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
                    8,
                    470,
                    750,
                    180,
                    Some(window),
                    Some(HMENU(TARGETS as *mut c_void)),
                    Some(instance.into()),
                    None,
                )?;
                CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    w!("STATIC"),
                    w!(""),
                    WS_CHILD | WS_VISIBLE,
                    0,
                    0,
                    0,
                    0,
                    Some(window),
                    Some(HMENU(GUI_STATUS as usize as *mut c_void)),
                    Some(instance.into()),
                    None,
                )?;
                let actions = ACTIONS
                    .iter()
                    .enumerate()
                    .map(|(index, (title, _))| (FIRST_ACTION + index as i32, *title));
                for (id, title) in MODES.into_iter().chain(actions) {
                    let title = wide(title);
                    CreateWindowExW(
                        WINDOW_EX_STYLE::default(),
                        w!("BUTTON"),
                        PCWSTR(title.as_ptr()),
                        WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_DISABLED,
                        0,
                        0,
                        0,
                        0,
                        Some(window),
                        Some(HMENU(id as usize as *mut c_void)),
                        Some(instance.into()),
                        None,
                    )?;
                }
                Ok((details, targets, speed, speed_label))
            })();
            let (details, targets, speed, speed_label) = match result {
                Ok(controls) => controls,
                Err(error) => {
                    let _ = DestroyWindow(window);
                    return Err(error);
                }
            };
            layout(window);
            Ok(Self {
                window,
                context,
                details,
                targets,
                speed,
                speed_label,
                clients: Vec::new(),
                last_text: String::new(),
                language: None,
            })
        }
    }
    pub fn show(&self) {
        // SAFETY: This modeless window belongs to the current UI thread.
        unsafe {
            let _ = ShowWindow(self.window, SW_SHOW);
            let _ = SetForegroundWindow(self.window);
        }
        refresh_gui(self.window, &self.context);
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
                let title = wide(&format!(
                    "iMirrorReach — {}",
                    crate::i18n::tr("Advanced Diagnostics")
                ));
                let _ = SetWindowTextW(self.window, PCWSTR(title.as_ptr()));
                let actions = ACTIONS
                    .iter()
                    .enumerate()
                    .map(|(index, (title, _))| (FIRST_ACTION + index as i32, *title));
                for (id, name) in MODES.into_iter().chain(actions) {
                    if let Ok(button) = GetDlgItem(Some(self.window), id) {
                        let caption = wide(crate::i18n::tr(name));
                        let _ = SetWindowTextW(button, PCWSTR(caption.as_ptr()));
                    }
                }
                self.context.status.borrow_mut().clear();
            }
        }
        let d = &input.ble;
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
        let pointer_clients = &d.mouse_subscribers;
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
            "Control ready: {} | Transition queue: {}/{}\r\nDiagnostic file error: {}\r\nInput performance (software latency, not phone display latency):\r\n{:#?}\r\n\r\n{}",
            input.ready,
            input.transition_queue_depth,
            imirror_input_core::relative::MAX_TRANSITIONS,
            input.diagnostics_error.as_deref().unwrap_or("none"),
            input.performance,
            text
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
                let caption = wide(&format!("{}: {percent}%", crate::i18n::tr("Mouse speed")));
                let _ = SetWindowTextW(self.speed_label, PCWSTR(caption.as_ptr()));
            }
            if text != self.last_text {
                let utf16 = wide(&text);
                let _ = SetWindowTextW(self.details, PCWSTR(utf16.as_ptr()));
                self.last_text = text;
            }
            if &self.clients != pointer_clients {
                SendMessageW(self.targets, CB_RESETCONTENT, None, None);
                for id in pointer_clients {
                    let id = wide(id);
                    SendMessageW(
                        self.targets,
                        CB_ADDSTRING,
                        None,
                        Some(LPARAM(id.as_ptr() as isize)),
                    );
                }
                self.clients = pointer_clients.clone();
            }
            let selection = d
                .selected_target
                .as_ref()
                .and_then(|id| self.clients.iter().position(|x| x == id));
            SendMessageW(
                self.targets,
                CB_SETCURSEL,
                Some(WPARAM(selection.unwrap_or(usize::MAX))),
                None,
            );
        }
        refresh_gui(self.window, &self.context);
    }
}
impl Drop for BlePanel {
    fn drop(&mut self) {
        // SAFETY: Owner may already have destroyed its modeless child. Check validity first.
        unsafe {
            if IsWindow(Some(self.window)).as_bool() {
                let _ = DestroyWindow(self.window);
            }
        }
    }
}
fn layout(hwnd: HWND) {
    // SAFETY: Only handles of this live panel's own child controls are used.
    unsafe {
        let mut rect = RECT::default();
        if GetClientRect(hwnd, &mut rect).is_err() {
            return;
        }
        let scale = GetDpiForWindow(hwnd) as f64 / 96.0;
        let px = |n: f64| (n * scale).round() as i32;
        let width = (rect.right - px(16.0)).max(1);
        let place = |id, x, y, w, h| {
            if let Ok(control) = GetDlgItem(Some(hwnd), id) {
                let _ = MoveWindow(control, x, px(y), w, px(h), true);
            }
        };
        place(GUI_STATUS, px(8.0), 8.0, width, 24.0);
        let cell = width / 4;
        let button_width = (cell - px(4.0)).max(1);
        for (index, id) in [ARM, RELEASE, FIRST_ACTION + 8, BRIDGE]
            .into_iter()
            .enumerate()
        {
            place(id, px(8.0) + index as i32 * cell, 32.0, button_width, 28.0);
        }
        for index in 0..8 {
            place(
                FIRST_ACTION + index,
                px(8.0) + (index % 4) * cell,
                64.0 + f64::from(index / 4) * 32.0,
                button_width,
                28.0,
            );
        }
        if let Ok(control) = GetDlgItem(Some(hwnd), SPEED_LABEL) {
            let _ = MoveWindow(control, px(8.0), px(136.0), px(176.0), px(26.0), true);
        }
        if let Ok(control) = GetDlgItem(Some(hwnd), SPEED_SLIDER) {
            let _ = MoveWindow(
                control,
                px(188.0),
                px(132.0),
                (width - px(180.0)).max(1),
                px(32.0),
                true,
            );
        }
        if let Ok(control) = GetDlgItem(Some(hwnd), SPEED_HINT) {
            let _ = MoveWindow(control, px(8.0), px(166.0), width, px(26.0), true);
        }
        if let Ok(control) = GetDlgItem(Some(hwnd), DETAILS) {
            let _ = MoveWindow(
                control,
                px(8.0),
                px(228.0),
                width,
                (rect.bottom - px(236.0)).max(1),
                true,
            );
        }
        if let Ok(control) = GetDlgItem(Some(hwnd), TARGETS) {
            let _ = MoveWindow(control, px(8.0), px(196.0), width, px(180.0), true);
        }
    }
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
            "GUI armed. Watch the iPhone pointer. Ctrl+Alt+Q releases."
        } else if let Some(notice) = context.notice.get() {
            notice
        } else if available && !context.live.get() {
            "GUI released. Connect video to enable Arm Bridge."
        } else if available {
            "GUI released. Arm to use relative movement and click."
        } else {
            "GUI control requires Bluetooth Ready and this window in front."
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
        match msg {
            WM_SIZE => {
                layout(hwnd);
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
                let scale = GetDpiForWindow(hwnd).max(96) as i32;
                let info = &mut *(lparam.0 as *mut MINMAXINFO);
                info.ptMinTrackSize.x = info.ptMinTrackSize.x.max(500 * scale / 96);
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
                    if let Ok(label) = GetDlgItem(Some(hwnd), SPEED_LABEL) {
                        let caption =
                            wide(&format!("{}: {percent}%", crate::i18n::tr("Mouse speed")));
                        let _ = SetWindowTextW(label, PCWSTR(caption.as_ptr()));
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
                    let index = SendMessageW(targets, CB_GETCURSEL, None, None);
                    if index.0 >= 0 {
                        let index = WPARAM(index.0 as usize);
                        let len = SendMessageW(targets, CB_GETLBTEXTLEN, Some(index), None).0;
                        if len > 0 {
                            // Both reads are synchronous on this UI thread. Capture
                            // the displayed ID before a new subscriber list arrives.
                            let mut id = vec![0u16; len as usize + 1];
                            let copied = SendMessageW(
                                targets,
                                CB_GETLBTEXT,
                                Some(index),
                                Some(LPARAM(id.as_mut_ptr() as isize)),
                            )
                            .0;
                            if copied == len
                                && let Ok(id) = String::from_utf16(&id[..len as usize])
                            {
                                context.mailbox.select_target(id);
                            }
                        }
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
