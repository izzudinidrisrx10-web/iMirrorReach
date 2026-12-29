//! Native modeless settings; actions are posted to the main window.
use crate::{
    companion, control, i18n,
    shapes::{self, Shape},
    theme,
};
use imirror_device::{Config, ConnectionChoice, ControlChoice, DisplayChoice, Language};
use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::*,
        System::{
            LibraryLoader::GetModuleHandleW,
            SystemServices::{SS_CENTERIMAGE, SS_RIGHT},
        },
        UI::{
            Controls::*,
            Input::KeyboardAndMouse::EnableWindow,
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, w},
};
pub const EVENT: u32 = WM_APP + 70;
pub const AUTO: usize = 210;
pub const USB: usize = 211;
pub const WIRELESS: usize = 212;
pub const DEVICE: usize = 213;
pub const REFRESH: usize = 214;
pub const RECEIVER: usize = 215;
pub const CONTROL: usize = 220;
pub const CONTROL_AUTO: usize = 221;
pub const CONTROL_BT: usize = 222;
pub const CONTROL_WDA: usize = 223;
pub const SPEED: usize = 224;
pub const FIT: usize = 230;
pub const ONE: usize = 231;
pub const FILL: usize = 232;
pub const VSYNC: usize = 233;
pub const ADVANCED: usize = 240;
pub const DIAGNOSTICS: usize = 241;
pub const WDA: usize = 242;
pub const COPY_DIAGNOSTICS: usize = 243;
pub const LANGUAGE_EN: usize = 280;
pub const LANGUAGE_VI: usize = 281;
pub const GENERAL_PAGE: usize = 4;
const PAGE_COUNT: usize = 5;
const FRAME: usize = PAGE_COUNT;
const REVEAL_FOCUS: u32 = WM_APP + 91;
const CANVAS: i32 = 270;
const APPLY: usize = 250;
const STATUS: i32 = 260;
const SPEED_LABEL: i32 = 261;
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
/// How an item takes part in the top-to-bottom flow of its page.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    Tab,
    Done,
    /// Names the card that follows.
    Heading,
    /// A card row of this height, holding a control of the second height.
    Row(i32, i32),
    /// A control of this width and height at the right end of the previous row.
    Beside(i32, i32),
    /// A framed text field of this width at the right end of the previous row.
    Field(i32),
    /// Wrapped text inside the card.
    Text,
    /// Wrapped text below the card.
    Note,
}
#[derive(Clone, Copy, PartialEq)]
enum When {
    Always,
    Advanced,
    Wireless,
}
struct Item {
    id: usize,
    window: HWND,
    page: usize,
    place: Place,
    when: When,
    source_text: String,
}
/// A group of rows, painted behind its controls. Coordinates before scrolling.
struct Card {
    top: i32,
    bottom: i32,
    lines: Vec<i32>,
    field: Option<RECT>,
}
struct Context {
    owner: HWND,
    page: usize,
    items: Vec<Item>,
    advanced: bool,
    wireless: bool,
    pending_speed: Option<u16>,
    cards: RefCell<Vec<Card>>,
    offset: Cell<i32>,
}
pub struct Panel {
    window: HWND,
    context: Box<RefCell<Context>>,
    devices: Vec<String>,
    last_speed: Option<u16>,
    last_status: Option<&'static str>,
    language: Language,
}
struct CreatingWindow {
    window: HWND,
    armed: bool,
}
impl Drop for CreatingWindow {
    fn drop(&mut self) {
        if self.armed {
            // SAFETY: Failed construction must revoke userdata before its context allocation is freed.
            unsafe {
                SetWindowLongPtrW(self.window, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.window);
            }
            theme::forget(self.window);
        }
    }
}
impl Panel {
    pub fn create(owner: HWND) -> windows::core::Result<Self> {
        let context = Box::new(RefCell::new(Context {
            owner,
            page: 0,
            items: Vec::new(),
            advanced: false,
            wireless: false,
            pending_speed: None,
            cards: RefCell::default(),
            offset: Cell::new(0),
        }));
        // SAFETY: Window is owned by this UI thread; context remains allocated until it is destroyed.
        unsafe {
            let instance = GetModuleHandleW(None)?;
            let initial_scale = theme::dpi(owner) as f64 / 96.0;
            let mut work_area = RECT::default();
            SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some((&mut work_area as *mut RECT).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )?;
            let class = WNDCLASSW {
                lpfnWndProc: Some(procedure),
                hInstance: instance.into(),
                lpszClassName: w!("iMirrorReachSettings"),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 {
                return Err(windows::core::Error::from_win32());
            }
            let title = wide(i18n::tr("iMirrorReach Settings"));
            let window = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("iMirrorReachSettings"),
                PCWSTR(title.as_ptr()),
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN | WS_VSCROLL,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                ((f64::from(companion::WIDTH) * initial_scale).round() as i32)
                    .min(work_area.right - work_area.left),
                ((f64::from(companion::HEIGHT) * initial_scale).round() as i32)
                    .min(work_area.bottom - work_area.top),
                Some(owner),
                None,
                Some(instance.into()),
                Some((&*context as *const RefCell<Context>).cast()),
            )?;
            let mut guard = CreatingWindow {
                window,
                armed: true,
            };
            let canvas = CreateWindowExW(
                WS_EX_CONTROLPARENT,
                w!("STATIC"),
                w!(""),
                WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                0,
                0,
                1,
                1,
                Some(window),
                Some(HMENU(CANVAS as usize as *mut c_void)),
                Some(instance.into()),
                None,
            )?;
            if !SetWindowSubclass(canvas, Some(canvas_proc), 0x5344, window.0 as usize).as_bool() {
                return Err(windows::core::Error::from_win32());
            }
            let common = INITCOMMONCONTROLSEX {
                dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_BAR_CLASSES,
            };
            let _ = InitCommonControlsEx(&common);
            let add = |id: usize,
                       text: &str,
                       class: PCWSTR,
                       style: WINDOW_STYLE,
                       page: usize,
                       place: Place,
                       when: When,
                       flags: isize|
             -> windows::core::Result<HWND> {
                let value = wide(&translate(text));
                let child = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    class,
                    PCWSTR(value.as_ptr()),
                    WS_CHILD | WS_VISIBLE | style,
                    0,
                    0,
                    1,
                    1,
                    Some(if page < PAGE_COUNT { canvas } else { window }),
                    Some(HMENU(id as *mut c_void)),
                    Some(instance.into()),
                    None,
                )?;
                if style.0 & 0xf == BS_OWNERDRAW as u32 {
                    theme::style_button(child);
                }
                let card = matches!(place, Place::Row(..) | Place::Beside(..) | Place::Text);
                theme::add_flags(child, flags | if card { theme::ON_CARD } else { 0 });
                let _ = SetWindowSubclass(child, Some(focus_child), 0x5343, window.0 as usize);
                context.borrow_mut().items.push(Item {
                    id,
                    window: child,
                    page,
                    place,
                    when,
                    source_text: text.to_owned(),
                });
                Ok(child)
            };
            use When::*;
            let radio = WS_TABSTOP | WINDOW_STYLE(BS_AUTORADIOBUTTON as u32);
            let check = WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32);
            let button = WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32);
            for (index, title) in TABS {
                add(
                    200 + index,
                    title,
                    w!("BUTTON"),
                    button,
                    FRAME,
                    Place::Tab,
                    Always,
                    8,
                )?;
            }
            let next_label = Cell::new(300usize);
            let label = |title: &str,
                         page: usize,
                         place: Place,
                         when: When,
                         role: isize,
                         style: WINDOW_STYLE| {
                next_label.set(next_label.get() + 1);
                add(
                    next_label.get(),
                    title,
                    w!("STATIC"),
                    style,
                    page,
                    place,
                    when,
                    role,
                )
            };
            let heading = |title: &str, page: usize, when: When| {
                label(
                    title,
                    page,
                    Place::Heading,
                    when,
                    3,
                    WINDOW_STYLE::default(),
                )
            };
            let single = WINDOW_STYLE(SS_CENTERIMAGE.0);
            // Options are ticked rows. Text after a line break is a short explanation.
            let options =
                |page: usize, rows: &[(usize, &str, When)]| -> windows::core::Result<()> {
                    for (index, (id, title, when)) in rows.iter().enumerate() {
                        let group = if index == 0 {
                            WS_GROUP
                        } else {
                            WINDOW_STYLE::default()
                        };
                        let height = if title.contains('\n') { 54 } else { 42 };
                        let place = Place::Row(height, height - 4);
                        add(
                            *id,
                            title,
                            w!("BUTTON"),
                            radio | group,
                            page,
                            place,
                            *when,
                            0,
                        )?;
                    }
                    Ok(())
                };

            heading("Connection mode", 0, Always)?;
            options(
                0,
                &[
                    (AUTO, "Automatic", Always),
                    (USB, "USB", Always),
                    (WIRELESS, "Wireless", Always),
                ],
            )?;
            heading("Device", 0, Always)?;
            let devices = add(
                DEVICE,
                "",
                w!("COMBOBOX"),
                WS_TABSTOP
                    | WS_VSCROLL
                    | WINDOW_STYLE((CBS_DROPDOWNLIST | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS) as u32),
                0,
                Place::Row(56, 32),
                Always,
                0,
            )?;
            theme::style_combo(devices);
            add(
                REFRESH,
                "Refresh",
                w!("BUTTON"),
                button,
                0,
                Place::Beside(88, 32),
                Always,
                0,
            )?;
            heading("Wireless", 0, Wireless)?;
            label("Receiver name", 0, Place::Row(56, 24), Wireless, 0, single)?;
            add(
                RECEIVER,
                "iMirrorReach",
                w!("EDIT"),
                WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                0,
                Place::Field(200),
                Wireless,
                0,
            )?;
            label(
                "The iPhone shows this name in Screen Mirroring.",
                0,
                Place::Note,
                Wireless,
                2,
                WINDOW_STYLE::default(),
            )?;

            heading("Control", 1, Always)?;
            add(
                CONTROL,
                "Enable Control",
                w!("BUTTON"),
                check,
                1,
                Place::Row(46, 40),
                Always,
                0,
            )?;
            add(
                STATUS as usize,
                "",
                w!("STATIC"),
                WINDOW_STYLE::default(),
                1,
                Place::Text,
                Always,
                2,
            )?;
            heading("Input mode", 1, Always)?;
            options(
                1,
                &[
                    (CONTROL_AUTO, "Automatic", Always),
                    (CONTROL_BT, "Bluetooth Mouse", Always),
                    (CONTROL_WDA, "Advanced automation (WDA)", Advanced),
                ],
            )?;
            heading("Pointer sensitivity", 1, Always)?;
            let slider = add(
                SPEED,
                "Pointer sensitivity",
                w!("msctls_trackbar32"),
                WS_TABSTOP | WINDOW_STYLE(TBS_NOTICKS),
                1,
                Place::Row(52, 24),
                Always,
                0,
            )?;
            theme::style_slider(slider);
            SendMessageW(slider, TBM_SETRANGEMIN, Some(WPARAM(0)), Some(LPARAM(5)));
            SendMessageW(slider, TBM_SETRANGEMAX, Some(WPARAM(1)), Some(LPARAM(200)));
            SendMessageW(slider, TBM_SETPAGESIZE, None, Some(LPARAM(20)));
            let trailing = WINDOW_STYLE(SS_CENTERIMAGE.0 | SS_RIGHT.0);
            add(
                SPEED_LABEL as usize,
                "100%",
                w!("STATIC"),
                trailing,
                1,
                Place::Beside(48, 24),
                Always,
                0,
            )?;
            heading("Release shortcut", 1, Always)?;
            label(
                "Give the mouse back to Windows",
                1,
                Place::Row(46, 24),
                Always,
                0,
                single,
            )?;
            label(
                "Ctrl + Alt + Q",
                1,
                Place::Beside(110, 24),
                Always,
                3,
                trailing,
            )?;

            heading("Scaling", 2, Always)?;
            options(
                2,
                &[
                    (FIT, "Fit\nShow the entire iPhone screen.", Always),
                    (ONE, "1:1\nOne source pixel per screen pixel.", Always),
                    (FILL, "Fill\nFill the window; edges may be cropped.", Always),
                ],
            )?;
            heading("Rendering", 2, Always)?;
            add(
                VSYNC,
                "Synchronized display",
                w!("BUTTON"),
                check,
                2,
                Place::Row(46, 40),
                Always,
                0,
            )?;

            heading("Troubleshooting", 3, Always)?;
            add(
                DIAGNOSTICS,
                "Diagnostics\nBluetooth status, pointer pad and bridge.",
                w!("BUTTON"),
                button,
                3,
                Place::Row(58, 50),
                Always,
                theme::ROW | theme::OPENS,
            )?;
            add(
                COPY_DIAGNOSTICS,
                "Copy Diagnostics\nPaste the report where you ask for help.",
                w!("BUTTON"),
                button,
                3,
                Place::Row(58, 50),
                Always,
                theme::ROW,
            )?;
            heading("Advanced features", 3, Always)?;
            add(
                ADVANCED,
                "Enable advanced features",
                w!("BUTTON"),
                check,
                3,
                Place::Row(46, 40),
                Always,
                0,
            )?;
            add(
                WDA,
                "Connect WDA",
                w!("BUTTON"),
                button,
                3,
                Place::Row(48, 40),
                Advanced,
                theme::ROW,
            )?;
            label(
                "Requires a signed iPhone runner, Developer Mode and a local connection. Optional.",
                3,
                Place::Note,
                Advanced,
                2,
                WINDOW_STYLE::default(),
            )?;

            heading("Language", GENERAL_PAGE, Always)?;
            options(
                GENERAL_PAGE,
                &[
                    (LANGUAGE_EN, "English", Always),
                    (LANGUAGE_VI, "Tiếng Việt", Always),
                ],
            )?;
            label(
                "Changes apply immediately and are saved automatically.",
                GENERAL_PAGE,
                Place::Note,
                Always,
                2,
                WINDOW_STYLE::default(),
            )?;
            // Filled with the accent colour: the one way out of this window.
            add(
                APPLY,
                "Done",
                w!("BUTTON"),
                button,
                FRAME,
                Place::Done,
                Always,
                1,
            )?;
            theme::refresh(window).apply_fonts(window);
            layout(window, &context.borrow());
            guard.armed = false;
            Ok(Self {
                window,
                context,
                devices: Vec::new(),
                last_speed: None,
                last_status: None,
                language: i18n::language(),
            })
        }
    }
    pub fn show(&self, page: usize) {
        self.context.borrow_mut().page = page.min(PAGE_COUNT - 1);
        layout(self.window, &self.context.borrow());
        let owner = self.context.borrow().owner;
        companion::open(owner, self.window, companion::Side::Right);
        // SAFETY: Owned modeless window, no input sent to the phone.
        unsafe {
            let _ = ShowWindow(self.window, SW_SHOW);
            let _ = SetForegroundWindow(self.window);
        }
    }
    pub fn update(
        &mut self,
        config: &Config,
        input: &control::Snapshot,
        devices: &[imirror_native_core::Device],
    ) {
        if self.language != config.language {
            self.language = config.language;
            // SAFETY: Re-label only static app-owned controls; keep device names,
            // receiver input and current numeric values unchanged.
            unsafe {
                for item in &self.context.borrow().items {
                    if !item.source_text.is_empty()
                        && !matches!(item.id, RECEIVER | DEVICE)
                        && item.id != SPEED_LABEL as usize
                    {
                        let value = wide(&translate(&item.source_text));
                        let _ = SetWindowTextW(item.window, PCWSTR(value.as_ptr()));
                    }
                }
                let title = wide(i18n::tr("iMirrorReach Settings"));
                let _ = SetWindowTextW(self.window, PCWSTR(title.as_ptr()));
            }
            self.last_status = None;
            layout(self.window, &self.context.borrow());
        }
        let (mut layout_changed, display_speed) = {
            let mut state = self.context.borrow_mut();
            let wireless = config.connection == ConnectionChoice::Wireless;
            let changed = state.advanced != config.advanced || state.wireless != wireless;
            state.advanced = config.advanced;
            state.wireless = wireless;
            if state.pending_speed == Some(input.pointer_speed_percent) {
                state.pending_speed = None;
            }
            (
                changed,
                state
                    .pending_speed
                    .unwrap_or(if input.pointer_speed_percent >= 5 {
                        input.pointer_speed_percent
                    } else {
                        100
                    }),
            )
        };
        // SAFETY: All child IDs refer to this owned settings window; state updates use native control messages.
        unsafe {
            for (id, checked) in [
                (AUTO, config.connection == ConnectionChoice::Automatic),
                (USB, config.connection == ConnectionChoice::Usb),
                (WIRELESS, config.connection == ConnectionChoice::Wireless),
                (CONTROL, config.control_enabled),
                (CONTROL_AUTO, config.control == ControlChoice::Automatic),
                (CONTROL_BT, config.control == ControlChoice::BluetoothMouse),
                (CONTROL_WDA, config.control == ControlChoice::Wda),
                (FIT, config.display == DisplayChoice::Fit),
                (ONE, config.display == DisplayChoice::OneToOne),
                (FILL, config.display == DisplayChoice::Fill),
                (VSYNC, config.vsync),
                (ADVANCED, config.advanced),
                (LANGUAGE_EN, config.language == Language::English),
                (LANGUAGE_VI, config.language == Language::Vietnamese),
            ] {
                if let Ok(child) = child_control(self.window, id as i32)
                    && SendMessageW(child, BM_GETCHECK, None, None).0 != isize::from(checked)
                {
                    SendMessageW(child, BM_SETCHECK, Some(WPARAM(usize::from(checked))), None);
                }
            }
            if !self
                .devices
                .iter()
                .map(String::as_str)
                .eq(devices.iter().map(|d| d.id.as_str()))
            {
                if let Ok(combo) = child_control(self.window, DEVICE as i32) {
                    SendMessageW(combo, CB_RESETCONTENT, None, None);
                    for device in devices {
                        let name = wide(&device.name);
                        SendMessageW(
                            combo,
                            CB_ADDSTRING,
                            None,
                            Some(LPARAM(name.as_ptr() as isize)),
                        );
                    }
                    SendMessageW(combo, CB_SETCURSEL, Some(WPARAM(0)), None);
                }
                self.devices = devices.iter().map(|d| d.id.clone()).collect();
            }
            if let Ok(slider) = child_control(self.window, SPEED as i32)
                && windows::Win32::UI::Input::KeyboardAndMouse::GetCapture() != slider
                && SendMessageW(slider, WM_USER, None, None).0 != display_speed as isize
            {
                SendMessageW(
                    slider,
                    TBM_SETPOS,
                    Some(WPARAM(1)),
                    Some(LPARAM(display_speed as isize)),
                );
            }
            if self.last_speed != Some(display_speed) {
                let speed = wide(&format!("{display_speed}%"));
                if let Ok(label) = child_control(self.window, SPEED_LABEL) {
                    let _ = SetWindowTextW(label, PCWSTR(speed.as_ptr()));
                }
                self.last_speed = Some(display_speed);
            }
            let status = i18n::tr(control_guidance(config, input));
            if self.last_status != Some(status) {
                let value = wide(status);
                if let Ok(label) = child_control(self.window, STATUS) {
                    let _ = SetWindowTextW(label, PCWSTR(value.as_ptr()));
                }
                self.last_status = Some(status);
                // A longer status needs a taller card.
                layout_changed = true;
            }
            if let Ok(wda) = child_control(self.window, WDA as i32) {
                let _ = EnableWindow(wda, config.advanced);
            }
        }
        if layout_changed {
            layout(self.window, &self.context.borrow());
        }
    }
    pub fn receiver_name(&self) -> String {
        let mut text = [0u16; 128]; // SAFETY: Fixed writable UTF-16 buffer for owned edit control.
        unsafe {
            if let Ok(edit) = child_control(self.window, RECEIVER as i32) {
                let n = GetWindowTextW(edit, &mut text).max(0) as usize;
                return String::from_utf16_lossy(&text[..n]);
            }
        }
        String::new()
    }
    pub fn set_receiver_name(&self, name: &str) {
        let name = wide(name); // SAFETY: Native edit copies the temporary NUL-terminated string.
        unsafe {
            if let Ok(edit) = child_control(self.window, RECEIVER as i32) {
                let _ = SetWindowTextW(edit, PCWSTR(name.as_ptr()));
            }
        }
    }
    pub fn handle(&self) -> HWND {
        self.window
    }
    pub fn hide(&self) {
        // SAFETY: Hide only this owned modeless window; keep its HWND alive until teardown finishes.
        unsafe {
            let _ = ShowWindow(self.window, SW_HIDE);
        }
    }
    pub fn validate_navigation(&self) -> Result<(), String> {
        let context = self.context.borrow();
        let mut checked = 0;
        // SAFETY: Smoke test inspects and scrolls only this owned window; it never
        // dispatches an input action to the phone or changes the system DPI.
        unsafe {
            if std::env::args().any(|a| a == "--ui-test-small-window") {
                let theme = theme::current(self.window);
                SetWindowPos(
                    self.window,
                    None,
                    0,
                    0,
                    theme.px(430),
                    theme.px(320),
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                )
                .map_err(|e| e.to_string())?;
                layout(self.window, &context);
            }
            for item in &context.items {
                if !IsWindowVisible(item.window).as_bool()
                    || GetWindowLongW(item.window, GWL_STYLE) as u32 & WS_TABSTOP.0 == 0
                {
                    continue;
                }
                reveal(self.window, item.window);
                layout(self.window, &context);
                let mut rect = RECT::default();
                let mut client = RECT::default();
                let mut origin = windows::Win32::Foundation::POINT::default();
                GetWindowRect(item.window, &mut rect).map_err(|e| e.to_string())?;
                let parent = GetParent(item.window).map_err(|e| e.to_string())?;
                GetClientRect(parent, &mut client).map_err(|e| e.to_string())?;
                let _ = windows::Win32::Graphics::Gdi::ClientToScreen(parent, &mut origin);
                rect.left -= origin.x;
                rect.right -= origin.x;
                rect.top -= origin.y;
                rect.bottom -= origin.y;
                if rect.bottom <= 0
                    || rect.top >= client.bottom
                    || rect.right <= 0
                    || rect.left >= client.right
                {
                    return Err(format!(
                        "Settings control {} is unreachable",
                        GetDlgCtrlID(item.window)
                    ));
                }
                if rect.bottom - rect.top <= client.bottom - 16
                    && (rect.top < 0 || rect.bottom > client.bottom)
                {
                    return Err(
                        "Settings vertical scrolling did not reveal the complete control".into(),
                    );
                }
                checked += 1;
            }
        }
        scroll(
            self.window,
            if std::env::args().any(|a| a == "--ui-test-scroll-end") {
                7
            } else {
                6
            },
            0,
        );
        layout(self.window, &context);
        // SAFETY: Footer is a pinned child. Verify its actual rectangle after the
        // final scroll position, not only while temporarily revealing each item.
        unsafe {
            let done = child_control(self.window, APPLY as i32).map_err(|e| e.to_string())?;
            let mut rect = RECT::default();
            let mut client = RECT::default();
            let mut origin = windows::Win32::Foundation::POINT::default();
            GetWindowRect(done, &mut rect).map_err(|e| e.to_string())?;
            GetClientRect(self.window, &mut client).map_err(|e| e.to_string())?;
            let _ = windows::Win32::Graphics::Gdi::ClientToScreen(self.window, &mut origin);
            if rect.left < origin.x
                || rect.right > origin.x + client.right
                || rect.top < origin.y
                || rect.bottom > origin.y + client.bottom
            {
                return Err("Settings Done button is clipped after scrolling".into());
            }
        }
        println!(
            "Settings navigation passed: dpi={}, controls={checked}",
            theme::dpi(self.window)
        );
        Ok(())
    }
}
const TABS: [(usize, &str); PAGE_COUNT] = [
    (0, "Connection"),
    (1, "Control"),
    (2, "Display"),
    (3, "Advanced"),
    (GENERAL_PAGE, "General"),
];
/// Each line has its own translation.
fn translate(text: &str) -> String {
    let lines: Vec<_> = text.split('\n').map(i18n::tr).collect();
    lines.join("\n")
}
fn child_control(window: HWND, id: i32) -> windows::core::Result<HWND> {
    // SAFETY: Lookup is limited to the owned settings window and its content viewport.
    unsafe {
        GetDlgItem(Some(window), id)
            .or_else(|_| GetDlgItem(Some(GetDlgItem(Some(window), CANVAS)?), id))
    }
}
fn paint_cards(canvas: HWND, parent: HWND, dc: HDC) {
    let theme = theme::current(parent);
    let mut client = RECT::default();
    let mut marks = Vec::new();
    // SAFETY: The parent's user data is the Context that its Panel keeps allocated
    // until both windows are destroyed. A busy RefCell only delays the cards.
    unsafe {
        let _ = GetClientRect(canvas, &mut client);
        let context = GetWindowLongPtrW(parent, GWLP_USERDATA) as *const RefCell<Context>;
        if let Some(context) = context.as_ref().and_then(|cell| cell.try_borrow().ok()) {
            let (left, right) = (theme.px(16), client.right - theme.px(16));
            let offset = context.offset.get();
            for card in context.cards.borrow().iter() {
                marks.push(theme.card(RECT {
                    left,
                    right,
                    top: card.top - offset,
                    bottom: card.bottom - offset,
                }));
                if let Some(field) = card.field {
                    marks.push(theme.field(RECT {
                        top: field.top - offset,
                        bottom: field.bottom - offset,
                        ..field
                    }));
                }
                marks.extend(
                    card.lines
                        .iter()
                        .map(|y| theme.divider(left + theme.px(14), right, y - offset)),
                );
            }
        }
    }
    shapes::draw(dc, client, theme.background, &marks);
}
unsafe extern "system" fn canvas_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    owner: usize,
) -> LRESULT {
    let parent = HWND(owner as *mut c_void);
    // The STATIC class would fill its whole area, so paint the cards here instead.
    if matches!(message, WM_ERASEBKGND | WM_PRINTCLIENT) {
        paint_cards(window, parent, HDC(wparam.0 as *mut c_void));
        return LRESULT(isize::from(message == WM_ERASEBKGND));
    }
    if message == WM_PAINT {
        // SAFETY: A matched BeginPaint/EndPaint pair for this live viewport.
        unsafe {
            let mut paint = PAINTSTRUCT::default();
            let dc = BeginPaint(window, &mut paint);
            paint_cards(window, parent, dc);
            let _ = EndPaint(window, &paint);
        }
        return LRESULT(0);
    }
    if let Some(result) = theme::paint_message(parent, message, wparam, lparam) {
        return result;
    }
    // SAFETY: Forward synchronous native control notifications only to this owned
    // viewport's parent; all message buffers remain live until the call returns.
    unsafe {
        if matches!(message, WM_COMMAND | WM_HSCROLL | WM_MOUSEWHEEL) {
            return SendMessageW(parent, message, Some(wparam), Some(lparam));
        }
        if message == WM_NCDESTROY {
            let _ = RemoveWindowSubclass(window, Some(canvas_proc), id);
        }
        DefSubclassProc(window, message, wparam, lparam)
    }
}
fn control_guidance(config: &Config, input: &control::Snapshot) -> &'static str {
    if !config.control_enabled {
        return "Control is off.";
    }
    if config.advanced && config.control == ControlChoice::Wda {
        return if input.mode == 2 && input.ready {
            "Advanced control connected."
        } else if input.wda_runtime.is_some() {
            "Starting advanced control. Keep the iPhone unlocked; see Diagnostics if this continues."
        } else {
            "Advanced control is not ready. Start the signed runner and local connection; see Diagnostics."
        };
    }
    if input.ready && input.ble.mouse_ready() {
        "Ready. Click the iPhone screen. Ctrl+Alt+Q releases control."
    } else if input.ble.adapter.as_ref().is_some_and(|a| !a.peripheral) {
        "Bluetooth control is unavailable on this adapter. See Diagnostics."
    } else if input
        .ble
        .adapter
        .as_ref()
        .is_some_and(|a| a.radio_state != "ON")
    {
        "Turn on Windows Bluetooth."
    } else if input.ble.advertising_status == "STARTED" {
        "Pair this PC in iPhone Bluetooth settings. Enable AssistiveTouch."
    } else {
        "Starting Bluetooth control. See Diagnostics if it does not start."
    }
}
fn item_visible(item: &Item, context: &Context) -> bool {
    (item.page == FRAME || item.page == context.page)
        && match item.when {
            When::Always => true,
            When::Advanced => context.advanced,
            When::Wireless => context.wireless,
        }
}
fn strip(theme: &theme::Theme, client: &RECT) -> RECT {
    RECT {
        left: theme.px(16),
        top: theme.px(12),
        right: client.right - theme.px(16),
        bottom: theme.px(48),
    }
}
/// Position the current page's items from top to bottom, for a viewport this wide.
fn flow(
    context: &Context,
    theme: &theme::Theme,
    width: i32,
) -> (Vec<(HWND, RECT)>, Vec<Card>, i32) {
    let px = |n| theme.px(n);
    let (edge, pad) = (px(16), px(14));
    let mut placed: Vec<(HWND, RECT)> = Vec::new();
    let mut cards: Vec<Card> = Vec::new();
    let mut open = false;
    let mut y = 0;
    let visible = |item: &&Item| item.page < PAGE_COUNT && item_visible(item, context);
    for item in context.items.iter().filter(visible) {
        let row = |top: i32, height: i32, inset: i32| RECT {
            left: edge + inset,
            top,
            right: (width - edge - inset).max(edge + inset + 1),
            bottom: top + height,
        };
        if matches!(item.place, Place::Row(..) | Place::Text) && !open {
            open = true;
            cards.push(Card {
                top: y,
                bottom: y,
                lines: Vec::new(),
                field: None,
            });
        }
        let rect = match item.place {
            Place::Tab | Place::Done => continue,
            Place::Heading => {
                open = false;
                y += px(if y == 0 { 8 } else { 22 });
                let rect = row(y, px(20), px(2));
                y += px(28);
                rect
            }
            Place::Row(height, control) => {
                if let Some(card) = cards.last_mut()
                    && card.top != y
                {
                    card.lines.push(y);
                }
                // A row button carries its own padding, so its text still lines up.
                // A slider's track also starts a little inside its control.
                let inset = if theme::is_row(item.window) || item.id == SPEED {
                    px(6)
                } else {
                    pad
                };
                let (height, control) = (px(height), px(control));
                let rect = row(y + (height - control) / 2, control, inset);
                y += height;
                rect
            }
            Place::Beside(..) | Place::Field(_) => {
                let (wide, tall) = match item.place {
                    Place::Beside(wide, tall) => (wide, tall),
                    Place::Field(wide) => (wide, 32),
                    _ => continue,
                };
                let mut rect = row(0, px(tall), pad);
                if let Some((_, previous)) = placed.last_mut() {
                    rect.left = (rect.right - px(wide)).max(previous.left + px(60));
                    previous.right = rect.left - px(10);
                    rect.top = (previous.top + previous.bottom - px(tall)) / 2;
                    rect.bottom = rect.top + px(tall);
                }
                if matches!(item.place, Place::Field(_))
                    && let Some(card) = cards.last_mut()
                {
                    // The edit control sits inside its painted frame.
                    card.field = Some(rect);
                    rect.left += px(10);
                    rect.right -= px(10);
                    rect.top += px(7);
                    rect.bottom -= px(5);
                }
                rect
            }
            Place::Text | Place::Note => {
                let inside = item.place == Place::Text;
                let inset = if inside { pad } else { px(2) };
                if !inside {
                    open = false;
                    y += px(8);
                }
                let mut rect = row(y, 0, inset);
                rect.bottom += theme.text_height(item.window, rect.right - rect.left);
                y = rect.bottom + if inside { px(12) } else { 0 };
                rect
            }
        };
        if open && let Some(card) = cards.last_mut() {
            card.bottom = y;
        }
        placed.push((item.window, rect));
    }
    (placed, cards, y + px(16))
}
fn layout(window: HWND, context: &Context) {
    let theme = theme::current(window);
    let px = |n| theme.px(n);
    // SAFETY: All controls are owned by this UI thread and remain alive while context is borrowed.
    unsafe {
        let Ok(canvas) = GetDlgItem(Some(window), CANVAS) else {
            return;
        };
        let mut client = RECT::default();
        let _ = GetClientRect(window, &mut client);
        let top = px(56);
        let mut view = (0, 0);
        let mut page = (Vec::new(), Vec::new(), 0);
        let mut offset = 0;
        // Showing or hiding the scroll bar changes the width, so measure again once.
        for _ in 0..2 {
            let _ = GetClientRect(window, &mut client);
            let next = (client.right.max(1), (client.bottom - top - px(58)).max(1));
            if next == view {
                break;
            }
            view = next;
            page = flow(context, &theme, view.0);
            let mut info = SCROLLINFO {
                cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
                fMask: SIF_POS,
                ..Default::default()
            };
            let _ = GetScrollInfo(window, SB_VERT, &mut info);
            info.fMask = SIF_RANGE | SIF_PAGE | SIF_POS;
            info.nMin = 0;
            info.nMax = page.2.max(view.1) - 1;
            info.nPage = view.1 as u32;
            offset = SetScrollInfo(window, SB_VERT, &info, true);
        }
        let (placed, cards, _) = page;
        context.cards.replace(cards);
        context.offset.set(offset);
        let _ = MoveWindow(canvas, 0, top, view.0, view.1, true);
        for item in &context.items {
            let show = item_visible(item, context);
            let _ = ShowWindow(item.window, if show { SW_SHOW } else { SW_HIDE });
        }
        for (child, rect) in placed {
            let drop = if GetDlgCtrlID(child) == DEVICE as i32 {
                px(128)
            } else {
                0
            };
            let _ = MoveWindow(
                child,
                rect.left,
                rect.top - offset,
                rect.right - rect.left,
                rect.bottom - rect.top + drop,
                true,
            );
        }
        let _ = InvalidateRect(Some(canvas), None, false);
        // Every tab gets its text width plus an equal share of what is left.
        let strip = strip(&theme, &client);
        let tabs: Vec<_> = context
            .items
            .iter()
            .filter(|item| item.place == Place::Tab)
            .map(|item| (item, theme.text_width(item.window)))
            .collect();
        let text: i32 = tabs.iter().map(|(_, width)| width).sum();
        let inner = strip.right - strip.left - px(6);
        let count = tabs.len().max(1) as i32;
        let mut x = strip.left + px(3);
        for (index, (item, width)) in tabs.into_iter().enumerate() {
            let left = (inner - text).max(0);
            let share = left * (index as i32 + 1) / count - left * index as i32 / count;
            let width = if text > inner {
                inner / count
            } else {
                width + share
            };
            let height = strip.bottom - strip.top - px(6);
            let _ = MoveWindow(item.window, x, strip.top + px(3), width, height, true);
            theme::set_active(item.window, item.id - 200 == context.page);
            x += width;
        }
        if let Ok(done) = GetDlgItem(Some(window), APPLY as i32) {
            let (width, height) = (px(96), px(34));
            let _ = MoveWindow(
                done,
                client.right - px(16) - width,
                client.bottom - px(12) - height,
                width,
                height,
                true,
            );
        }
        let _ = InvalidateRect(Some(window), None, true);
    }
}
unsafe extern "system" fn procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_MOUSEACTIVATE {
        crate::ui_input::modality(false);
        return LRESULT(MA_ACTIVATE as isize);
    }
    if message == WM_USER {
        return crate::ui_input::default_button(window);
    }
    if message == WM_USER + 1 {
        return LRESULT(1);
    }
    if message == WM_ERASEBKGND {
        let theme = theme::current(window);
        let mut client = RECT::default();
        // SAFETY: Read-only size of this live window.
        let _ = unsafe { GetClientRect(window, &mut client) };
        let tabs = Shape::Box {
            rect: strip(&theme, &client),
            radius: theme.px(9),
            fill: theme.well,
            line: None,
        };
        shapes::draw(
            HDC(wparam.0 as *mut c_void),
            client,
            theme.background,
            &[tabs],
        );
        return LRESULT(1);
    }
    if let Some(result) = theme::paint_message(window, message, wparam, lparam) {
        return result;
    }
    // SAFETY: CREATESTRUCT carries the stable RefCell allocated by Panel; all UI mutation stays on its owning thread.
    unsafe {
        if message == WM_NCCREATE {
            let create = &*(lparam.0 as *const CREATESTRUCTW);
            SetWindowLongPtrW(window, GWLP_USERDATA, create.lpCreateParams as isize);
        }
        let ptr = GetWindowLongPtrW(window, GWLP_USERDATA) as *const RefCell<Context>;
        if !ptr.is_null() {
            let cell = &*ptr;
            match message {
                WM_COMMAND => {
                    let id = wparam.0 & 0xffff;
                    if (200..200 + PAGE_COUNT).contains(&id) {
                        cell.borrow_mut().page = id - 200;
                        layout(window, &cell.borrow());
                        return LRESULT(0);
                    }
                    if id == APPLY {
                        let owner = cell.borrow().owner;
                        let _ = PostMessageW(Some(owner), EVENT, WPARAM(RECEIVER), LPARAM(0));
                        let _ = ShowWindow(window, SW_HIDE);
                        return LRESULT(0);
                    }
                    let value = if id == DEVICE {
                        SendMessageW(HWND(lparam.0 as *mut _), CB_GETCURSEL, None, None).0
                    } else {
                        SendMessageW(HWND(lparam.0 as *mut _), BM_GETCHECK, None, None).0
                    };
                    if ((210..244).contains(&id) && id != RECEIVER)
                        || matches!(id, LANGUAGE_EN | LANGUAGE_VI)
                    {
                        let _ = PostMessageW(
                            Some(cell.borrow().owner),
                            EVENT,
                            WPARAM(id),
                            LPARAM(value),
                        );
                    }
                    return LRESULT(0);
                }
                WM_HSCROLL => {
                    if let Ok(slider) = child_control(window, SPEED as i32) {
                        let value = SendMessageW(slider, WM_USER, None, None).0;
                        cell.borrow_mut().pending_speed = Some(value.clamp(5, 200) as u16);
                        let _ = PostMessageW(
                            Some(cell.borrow().owner),
                            EVENT,
                            WPARAM(SPEED),
                            LPARAM(value),
                        );
                    }
                    return LRESULT(0);
                }
                WM_VSCROLL => {
                    scroll(window, (wparam.0 & 0xffff) as i32, 0);
                    layout(window, &cell.borrow());
                    return LRESULT(0);
                }
                WM_MOUSEWHEEL => {
                    let steps = ((wparam.0 >> 16) as u16 as i16) as i32;
                    scroll(window, -1, -steps * theme::current(window).px(48) / 120);
                    layout(window, &cell.borrow());
                    return LRESULT(0);
                }
                REVEAL_FOCUS => {
                    reveal(window, HWND(lparam.0 as *mut c_void));
                    layout(window, &cell.borrow());
                    return LRESULT(0);
                }
                WM_EXITSIZEMOVE => {
                    companion::dropped(window);
                    return LRESULT(0);
                }
                WM_CLOSE => {
                    let _ = ShowWindow(window, SW_HIDE);
                    return LRESULT(0);
                }
                WM_SIZE => {
                    if let Ok(context) = cell.try_borrow() {
                        layout(window, &context);
                    }
                    return LRESULT(0);
                }
                WM_GETMINMAXINFO => {
                    let info = &mut *(lparam.0 as *mut MINMAXINFO);
                    let theme = theme::current(window);
                    info.ptMinTrackSize.x = theme.px(380);
                    info.ptMinTrackSize.y = theme.px(360);
                    return LRESULT(0);
                }
                WM_DPICHANGED => {
                    theme::refresh(window);
                    let rect = &*(lparam.0 as *const RECT);
                    let _ = SetWindowPos(
                        window,
                        None,
                        rect.left,
                        rect.top,
                        rect.right - rect.left,
                        rect.bottom - rect.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    return LRESULT(0);
                }
                WM_THEMECHANGED | WM_SETTINGCHANGE => {
                    theme::refresh(window);
                    layout(window, &cell.borrow());
                    return LRESULT(0);
                }
                _ => {}
            }
        }
        DefWindowProcW(window, message, wparam, lparam)
    }
}
pub fn scroll(window: HWND, command: i32, delta: i32) {
    let bar = SB_VERT;
    // SAFETY: Window owns its native scroll bar; structure sizes and masks are initialized.
    unsafe {
        let mut info = SCROLLINFO {
            cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
            fMask: SIF_ALL,
            ..Default::default()
        };
        if GetScrollInfo(window, bar, &mut info).is_err() {
            return;
        }
        let step = theme::current(window).px(32);
        info.nPos = match command {
            0 => info.nPos - step,
            1 => info.nPos + step,
            2 => info.nPos - info.nPage as i32,
            3 => info.nPos + info.nPage as i32,
            4 | 5 => info.nTrackPos,
            6 => info.nMin,
            7 => info.nMax,
            -1 => info.nPos + delta,
            _ => info.nPos,
        };
        info.fMask = SIF_POS;
        SetScrollInfo(window, bar, &info, true);
    }
}
fn reveal(window: HWND, child: HWND) {
    // SAFETY: Child was supplied by an owned subclass; validate parent before querying geometry.
    unsafe {
        let Ok(canvas) = GetDlgItem(Some(window), CANVAS) else {
            return;
        };
        if GetParent(child).ok() != Some(canvas) {
            return;
        }
        let mut bounds = RECT::default();
        let mut client = RECT::default();
        if GetWindowRect(child, &mut bounds).is_err() || GetClientRect(canvas, &mut client).is_err()
        {
            return;
        }
        let mut origin = windows::Win32::Foundation::POINT::default();
        if !windows::Win32::Graphics::Gdi::ClientToScreen(canvas, &mut origin).as_bool() {
            return;
        }
        let top = bounds.top - origin.y;
        let bottom = bounds.bottom - origin.y;
        let dy = if top < 8 {
            top - 8
        } else if bottom > client.bottom - 8 {
            bottom - client.bottom + 8
        } else {
            0
        };
        scroll(window, -1, dy);
    }
}
unsafe extern "system" fn focus_child(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    owner: usize,
) -> LRESULT {
    // SAFETY: Subclass data is our live parent HWND. Posted focus messages carry no borrowed allocation.
    unsafe {
        if message == WM_SETFOCUS {
            let _ = PostMessageW(
                Some(HWND(owner as *mut c_void)),
                REVEAL_FOCUS,
                WPARAM(0),
                LPARAM(window.0 as isize),
            );
        }
        if message == WM_NCDESTROY {
            let _ = RemoveWindowSubclass(window, Some(focus_child), id);
        }
        DefSubclassProc(window, message, wparam, lparam)
    }
}
impl Drop for Panel {
    fn drop(&mut self) {
        // SAFETY: Destroy synchronously before freeing the stable context pointer.
        unsafe {
            let _ = DestroyWindow(self.window);
        }
        theme::forget(self.window);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pairing_guidance_requires_started_and_wda_is_separate() {
        let mut config = Config {
            control_enabled: true,
            ..Config::default()
        };
        let mut input = control::Snapshot::default();
        for status in ["NOT_REQUESTED", "CREATED", "ABORTED", "STOPPED"] {
            input.ble.advertising_status = status.into();
            assert!(!control_guidance(&config, &input).contains("Pair"));
        }
        input.ble.advertising_status = "STARTED".into();
        assert!(control_guidance(&config, &input).contains("Pair"));
        config.advanced = true;
        config.control = ControlChoice::Wda;
        assert!(!control_guidance(&config, &input).contains("Bluetooth"));
        input.mode = 2;
        input.ready = true;
        assert_eq!(
            control_guidance(&config, &input),
            "Advanced control connected."
        );
    }
}
