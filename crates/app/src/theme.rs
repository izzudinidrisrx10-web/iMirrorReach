//! Small native styling layer. Standard BUTTON semantics remain available to accessibility.
use crate::shapes::{self, Shape};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
use windows::{
    UI::ViewManagement::{UIColorType, UISettings},
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::{Dwm::*, Gdi::*},
        UI::{
            Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
            Controls::*,
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent},
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
};
/// Flags in a control's user data, above the visual state, text role and icon bits.
/// The control sits on a card, not on the window background.
pub const ON_CARD: isize = 1 << 16;
/// A full-width button inside a card, with its text on the left.
pub const ROW: isize = 1 << 17;
/// A row that opens another window; it ends in a chevron.
pub const OPENS: isize = 1 << 18;
/// Pointer pad: 1 to 4 near, 5 to 8 far (left, up, down, right), 9 click.
pub const PAD_SHIFT: isize = 20;
const TEXT_ROLE: isize = 15;
fn flags(window: HWND) -> isize {
    // SAFETY: Read-only user data of a control created by this app.
    unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) }
}
pub fn is_row(window: HWND) -> bool {
    flags(window) & ROW != 0
}
/// Move a control and draw it afresh. Copying its old pixels would carry over parts
/// of a neighbour that it overlaps while a layout is only half applied.
pub fn place(window: HWND, x: i32, y: i32, width: i32, height: i32) {
    // SAFETY: Geometry of a control created by this app; no pointers are retained.
    unsafe {
        let _ = SetWindowPos(
            window,
            None,
            x,
            y,
            width,
            height,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOCOPYBITS,
        );
    }
}
pub fn add_flags(window: HWND, extra: isize) {
    // SAFETY: Scalar user data of a control created by this app.
    unsafe {
        SetWindowLongPtrW(window, GWLP_USERDATA, flags(window) | extra);
    }
}
thread_local! {static THEMES:RefCell<BTreeMap<usize,Rc<Theme>>>=const{RefCell::new(BTreeMap::new())};}
pub fn current(window: HWND) -> Rc<Theme> {
    if let Some(theme) = THEMES.with(|themes| themes.borrow().get(&(window.0 as usize)).cloned()) {
        return theme;
    }
    refresh(window)
}
pub fn refresh(window: HWND) -> Rc<Theme> {
    // SAFETY: The caller owns the window; absent early-create DPI falls back to 96.
    let dpi = dpi(window);
    let theme = Rc::new(Theme::new(dpi));
    if let Some(previous) = THEMES.with(|themes| themes.borrow().get(&(window.0 as usize)).cloned())
        && previous.dpi == theme.dpi
        && previous.dark == theme.dark
        && previous.high_contrast == theme.high_contrast
        && previous.background == theme.background
        && previous.text == theme.text
        && previous.accent == theme.accent
    {
        return previous;
    }
    let old = THEMES.with(|themes| themes.borrow_mut().insert(window.0 as usize, theme.clone()));
    theme.apply_window(window);
    // SAFETY: Synchronous enumeration only updates fonts on this owned window's children.
    unsafe {
        let _ = EnumChildWindows(
            Some(window),
            Some(font_child),
            LPARAM(Rc::as_ptr(&theme) as isize),
        );
        let _ = RedrawWindow(
            Some(window),
            None,
            None,
            RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_ERASE,
        );
    }
    drop(old);
    theme
}
pub fn dpi(window: HWND) -> u32 {
    // Test override affects only app-owned smoke layouts, never system settings.
    let args: Vec<_> = std::env::args().collect();
    if args.iter().any(|a| a == "--ui-smoke-test")
        && let Some(index) = args.iter().position(|a| a == "--ui-test-dpi")
        && let Some(value) = args.get(index + 1).and_then(|v| v.parse::<u32>().ok())
        && [96, 120, 144, 168, 192].contains(&value)
    {
        return value;
    }
    // SAFETY: Read-only DPI query; early creation may return zero.
    unsafe { GetDpiForWindow(window) }.max(96)
}
/// Native scroll bars follow the dark palette where this Windows version can.
fn scroll_bars(window: HWND, theme: &Theme) {
    let name = if theme.dark && !theme.high_contrast {
        windows::core::w!("DarkMode_Explorer")
    } else {
        windows::core::w!("Explorer")
    };
    // SAFETY: Visual style name only, for a live app window; unknown names are ignored.
    unsafe {
        let _ = SetWindowTheme(window, name, None);
    }
}
unsafe extern "system" fn font_child(window: HWND, font: LPARAM) -> windows::core::BOOL {
    // SAFETY: EnumChildWindows supplies live child handles; the theme retains the font.
    unsafe {
        let theme = &*(font.0 as *const Theme);
        let mut class = [0u16; 20];
        let n = GetClassNameW(window, &mut class).max(0) as usize;
        let class = String::from_utf16_lossy(&class[..n]);
        let style = if ["Static", "Edit"]
            .iter()
            .any(|c| class.eq_ignore_ascii_case(c))
        {
            flags(window) & TEXT_ROLE
        } else {
            0
        };
        if class.eq_ignore_ascii_case("Edit") {
            scroll_bars(window, theme);
        }
        let selected = match style {
            1 => theme.heading,
            2 => theme.small,
            3 => theme.strong,
            _ => theme.font,
        };
        SendMessageW(
            window,
            WM_SETFONT,
            Some(WPARAM(selected.0 as usize)),
            Some(LPARAM(1)),
        );
    }
    windows::core::BOOL(1)
}
pub fn forget(window: HWND) {
    THEMES.with(|themes| {
        themes.borrow_mut().remove(&(window.0 as usize));
    });
}
pub fn style_button(window: HWND) {
    // SAFETY: This subclass only handles hover; native BUTTON handles focus, keyboard and accessibility.
    unsafe {
        let _ = SetWindowSubclass(window, Some(button_proc), 1, 0);
    }
}
pub fn style_slider(window: HWND) {
    // SAFETY: This subclass only widens repaints; input stays with the native slider.
    unsafe {
        let _ = SetWindowSubclass(window, Some(slider_proc), 3, 0);
    }
}
unsafe extern "system" fn slider_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    // SAFETY: Registered subclass of our own slider; every message reaches it.
    unsafe {
        if message == WM_NCDESTROY {
            let _ = RemoveWindowSubclass(window, Some(slider_proc), 3);
        }
        // CommCtrl.h defines TBM_GETPOS as WM_USER.
        let before = DefSubclassProc(window, WM_USER, WPARAM(0), LPARAM(0));
        let result = DefSubclassProc(window, message, wparam, lparam);
        // The native slider repaints only its own thumb, which is smaller than ours.
        if message != WM_USER
            && message != WM_NCDESTROY
            && DefSubclassProc(window, WM_USER, WPARAM(0), LPARAM(0)) != before
        {
            let _ = InvalidateRect(Some(window), None, false);
        }
        result
    }
}
pub fn style_combo(window: HWND) {
    // SAFETY: This subclass only paints the closed list; the native control keeps
    // its keyboard, mouse, drop-down and accessibility behavior.
    unsafe {
        let _ = SetWindowSubclass(window, Some(combo_proc), 2, 0);
    }
}
unsafe extern "system" fn combo_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    // SAFETY: Registered subclass of our own combo box. Paint calls are paired and
    // every other message reaches the native procedure.
    unsafe {
        match message {
            WM_ERASEBKGND => return LRESULT(1),
            WM_PRINTCLIENT => {
                draw_closed_combo(window, HDC(wparam.0 as *mut _));
                return LRESULT(0);
            }
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let dc = BeginPaint(window, &mut paint);
                draw_closed_combo(window, dc);
                let _ = EndPaint(window, &paint);
                return LRESULT(0);
            }
            WM_NCDESTROY => {
                let _ = RemoveWindowSubclass(window, Some(combo_proc), 2);
            }
            _ => {}
        }
        let result = DefSubclassProc(window, message, wparam, lparam);
        // The native control may draw its own frame directly on these.
        if matches!(
            message,
            WM_SETFOCUS
                | WM_KILLFOCUS
                | WM_ENABLE
                | WM_LBUTTONDOWN
                | WM_LBUTTONUP
                | WM_MOUSELEAVE
                | WM_CAPTURECHANGED
                | CB_SETCURSEL
                | CB_RESETCONTENT
                | CB_ADDSTRING
        ) {
            let _ = InvalidateRect(Some(window), None, false);
        }
        result
    }
}
fn draw_closed_combo(window: HWND, dc: HDC) {
    // SAFETY: Read-only queries of our own control and its top-level window.
    let (theme, bounds, focused, index) = unsafe {
        let mut bounds = RECT::default();
        let _ = GetClientRect(window, &mut bounds);
        (
            current(GetAncestor(window, GA_ROOT)),
            bounds,
            windows::Win32::UI::Input::KeyboardAndMouse::GetFocus() == window,
            SendMessageW(window, CB_GETCURSEL, None, None).0,
        )
    };
    let middle = (bounds.top + bounds.bottom) / 2;
    let mut marks = vec![theme.field(bounds)];
    marks.extend(shapes::chevron(
        bounds.right - theme.px(16),
        middle,
        (0, 1),
        theme.px(5),
        theme.px(2),
        theme.muted,
    ));
    shapes::draw(dc, bounds, theme.ground(window), &marks);
    let (mut text, color) = match combo_text(window, index) {
        Some(text) => (text, theme.text),
        None => (
            crate::i18n::tr("No iPhone detected")
                .encode_utf16()
                .collect(),
            theme.muted,
        ),
    };
    let mut rect = RECT {
        left: bounds.left + theme.px(10),
        right: bounds.right - theme.px(30),
        ..bounds
    };
    // SAFETY: Live paint DC and a font retained by the theme.
    unsafe {
        let old = SelectObject(dc, theme.font.into());
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, color);
        DrawTextW(
            dc,
            &mut text,
            &mut rect,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        SelectObject(dc, old);
    }
    if focused && crate::ui_input::keyboard_focus_visible() {
        theme.focus_outline(dc, &bounds, theme.text);
    }
}
/// The text of one list entry, or nothing when the list has no such entry.
fn combo_text(window: HWND, index: isize) -> Option<Vec<u16>> {
    let index = WPARAM(usize::try_from(index).ok()?);
    // SAFETY: The buffer holds the length the control reports plus its terminator;
    // both messages are synchronous on the control's own thread.
    unsafe {
        let length = SendMessageW(window, CB_GETLBTEXTLEN, Some(index), None).0;
        let mut text = vec![0u16; usize::try_from(length).ok()? + 1];
        let target = LPARAM(text.as_mut_ptr() as isize);
        let copied = SendMessageW(window, CB_GETLBTEXT, Some(index), Some(target)).0;
        text.truncate(usize::try_from(copied).ok()?);
        // DrawTextW must not receive an empty, unallocated buffer.
        (!text.is_empty()).then_some(text)
    }
}
pub fn set_active(window: HWND, active: bool) {
    // SAFETY: GWLP_USERDATA belongs to the buttons created by iMirrorReach.
    unsafe {
        let flags = GetWindowLongPtrW(window, GWLP_USERDATA);
        let updated = (flags & !1) | isize::from(active);
        if flags != updated {
            SetWindowLongPtrW(window, GWLP_USERDATA, updated);
            let _ = InvalidateRect(Some(window), None, false);
        }
    }
}
unsafe extern "system" fn button_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    // SAFETY: This is a registered subclass of our BUTTON control; call DefSubclassProc for native behavior.
    unsafe {
        // Owner-drawn buttons would report every second quick click as a double-click.
        let message = if message == WM_LBUTTONDBLCLK {
            WM_LBUTTONDOWN
        } else {
            message
        };
        match message {
            WM_MOUSEACTIVATE | WM_LBUTTONDOWN => {
                crate::ui_input::modality(false);
                crate::ui_input::record(window, message, lparam.0 as usize);
            }
            WM_LBUTTONUP | WM_CAPTURECHANGED | WM_SETFOCUS | WM_KILLFOCUS | BM_SETSTATE => {
                crate::ui_input::record(
                    window,
                    message,
                    if matches!(message, WM_LBUTTONUP | WM_CAPTURECHANGED) {
                        lparam.0 as usize
                    } else {
                        wparam.0
                    },
                );
            }
            WM_MOUSEMOVE => {
                if GetWindowLongPtrW(window, GWLP_USERDATA) & 2 == 0 {
                    SetWindowLongPtrW(
                        window,
                        GWLP_USERDATA,
                        GetWindowLongPtrW(window, GWLP_USERDATA) | 2,
                    );
                    let _ = InvalidateRect(Some(window), None, false);
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: window,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut track);
                }
            }
            WM_MOUSELEAVE => {
                SetWindowLongPtrW(
                    window,
                    GWLP_USERDATA,
                    GetWindowLongPtrW(window, GWLP_USERDATA) & !2,
                );
                let _ = InvalidateRect(Some(window), None, false);
            }
            WM_NCDESTROY => {
                let _ = RemoveWindowSubclass(window, Some(button_proc), 1);
            }
            _ => {}
        }
        DefSubclassProc(window, message, wparam, lparam)
    }
}
pub fn paint_message(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> Option<LRESULT> {
    if message == WM_MEASUREITEM {
        // SAFETY: Windows supplies a writable MEASUREITEMSTRUCT for its own combo control.
        unsafe {
            let item = &mut *(lparam.0 as *mut MEASUREITEMSTRUCT);
            if item.CtlType == ODT_COMBOBOX {
                item.itemHeight = (24 * dpi(window) + 48) / 96;
                return Some(LRESULT(1));
            }
        }
        return None;
    }
    if message == WM_NOTIFY {
        return custom_draw(window, lparam);
    }
    if !matches!(
        message,
        WM_DRAWITEM
            | WM_ERASEBKGND
            | WM_CTLCOLORSTATIC
            | WM_CTLCOLORBTN
            | WM_CTLCOLOREDIT
            | WM_CTLCOLORLISTBOX
    ) {
        return None;
    }
    let theme = current(window);
    // SAFETY: Windows supplies message-specific live HDC/structure pointers for these synchronous paint messages.
    unsafe {
        match message {
            WM_DRAWITEM => {
                let draw = &*(lparam.0 as *const DRAWITEMSTRUCT);
                if draw.CtlType == ODT_COMBOBOX {
                    theme.draw_combo(draw);
                    return Some(LRESULT(1));
                }
                let flags = GetWindowLongPtrW(draw.hwndItem, GWLP_USERDATA);
                theme.draw_button(draw, flags & 1 != 0, flags & 2 != 0);
                Some(LRESULT(1))
            }
            WM_ERASEBKGND => {
                let mut rect = RECT::default();
                let _ = GetClientRect(window, &mut rect);
                FillRect(HDC(wparam.0 as *mut _), &rect, theme.brush);
                Some(LRESULT(1))
            }
            _ => {
                let dc = HDC(wparam.0 as *mut _);
                let mut class = [0u16; 20];
                let child = HWND(lparam.0 as *mut _);
                let n = GetClassNameW(child, &mut class).max(0) as usize;
                let secondary = message == WM_CTLCOLORSTATIC
                    && String::from_utf16_lossy(&class[..n]).eq_ignore_ascii_case("Static")
                    && flags(child) & TEXT_ROLE == 2;
                let ground = if message == WM_CTLCOLORLISTBOX {
                    theme.surface
                } else {
                    theme.ground(child)
                };
                SetTextColor(dc, if secondary { theme.muted } else { theme.text });
                SetBkColor(dc, ground);
                SetBkMode(dc, TRANSPARENT);
                Some(LRESULT(theme.fill(ground).0 as isize))
            }
        }
    }
}
fn custom_draw(parent: HWND, lparam: LPARAM) -> Option<LRESULT> {
    // SAFETY: WM_NOTIFY carries a valid NMHDR. Only NM_CUSTOMDRAW is interpreted as NMCUSTOMDRAW.
    unsafe {
        let header = &*(lparam.0 as *const NMHDR);
        if header.code != NM_CUSTOMDRAW {
            return None;
        }
        let draw = &*(lparam.0 as *const NMCUSTOMDRAW);
        let window = header.hwndFrom;
        let mut class_name = [0u16; 32];
        let class_length = GetClassNameW(window, &mut class_name).max(0) as usize;
        let class = String::from_utf16_lossy(&class_name[..class_length]);
        if class.eq_ignore_ascii_case("msctls_trackbar32") {
            if draw.dwDrawStage != CDDS_PREPAINT {
                return None;
            }
            let appearance = current(parent);
            let mut client = RECT::default();
            let mut channel = RECT::default();
            let mut thumb = RECT::default();
            let _ = GetClientRect(window, &mut client);
            SendMessageW(
                window,
                TBM_GETCHANNELRECT,
                None,
                Some(LPARAM((&mut channel as *mut RECT) as isize)),
            );
            SendMessageW(
                window,
                TBM_GETTHUMBRECT,
                None,
                Some(LPARAM((&mut thumb as *mut RECT) as isize)),
            );
            let enabled =
                windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(window).as_bool();
            let accent = if enabled {
                appearance.accent
            } else {
                appearance.muted
            };
            let middle = (client.top + client.bottom) / 2;
            let center = (thumb.left + thumb.right) / 2;
            let half = appearance.px(2).max(1);
            let bar = |left, right, fill| Shape::Box {
                rect: RECT {
                    left,
                    top: middle - half,
                    right,
                    bottom: middle + half,
                },
                radius: half,
                fill,
                line: None,
            };
            shapes::draw(
                draw.hdc,
                client,
                appearance.ground(window),
                &[
                    bar(channel.left, channel.right, appearance.well),
                    bar(channel.left, center, accent),
                    Shape::Disc {
                        x: center,
                        y: middle,
                        radius: appearance.px(8),
                        fill: accent,
                        line: None,
                    },
                    Shape::Disc {
                        x: center,
                        y: middle,
                        radius: appearance.px(3),
                        fill: appearance.accent_text,
                        line: None,
                    },
                ],
            );
            if crate::ui_input::keyboard_focus_visible()
                && windows::Win32::UI::Input::KeyboardAndMouse::GetFocus() == window
            {
                appearance.focus_outline(draw.hdc, &client, appearance.text);
            }
            return Some(LRESULT(CDRF_SKIPDEFAULT as isize));
        }
        if draw.dwDrawStage != CDDS_PREPAINT || !class.eq_ignore_ascii_case("Button") {
            return None;
        }
        let style = GetWindowLongPtrW(window, GWL_STYLE) as u32 & 0xf;
        if style != BS_AUTOCHECKBOX as u32 && style != BS_AUTORADIOBUTTON as u32 {
            return None;
        }
        let appearance = current(parent);
        let mut rect = RECT::default();
        let _ = GetClientRect(window, &mut rect);
        let checked = SendMessageW(window, BM_GETCHECK, None, None).0 != 0;
        let disabled =
            !windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(window).as_bool();
        let foreground = if disabled {
            appearance.muted
        } else {
            appearance.text
        };
        let middle = (rect.top + rect.bottom) / 2;
        let px = |n| appearance.px(n);
        let mut marks = Vec::new();
        let mark_width = if style == BS_AUTORADIOBUTTON as u32 {
            // The chosen option is ticked, as in the iPhone's own Settings.
            if checked {
                let right = rect.right - px(2);
                let points = [(-15, 0), (-10, 5), (0, -6)].map(|(x, y)| POINT {
                    x: right + px(x),
                    y: middle + px(y),
                });
                let color = if disabled {
                    appearance.muted
                } else {
                    appearance.accent
                };
                marks.extend([(0, 1), (1, 2)].map(|(from, to)| Shape::Line {
                    from: points[from],
                    to: points[to],
                    width: px(2),
                    color,
                }));
            }
            px(24)
        } else {
            let (width, height) = (px(40), px(22));
            let left = rect.right - width;
            let top = middle - height / 2;
            let knob = height / 2;
            marks.push(Shape::Box {
                rect: RECT {
                    left,
                    top,
                    right: rect.right,
                    bottom: top + height,
                },
                radius: knob,
                fill: if checked {
                    appearance.accent
                } else {
                    appearance.surface
                },
                line: Some(if checked {
                    appearance.accent
                } else {
                    appearance.muted
                }),
            });
            marks.push(Shape::Disc {
                x: if checked {
                    rect.right - knob
                } else {
                    left + knob
                },
                y: top + knob,
                radius: knob - px(if checked { 4 } else { 5 }),
                fill: if checked {
                    appearance.accent_text
                } else {
                    appearance.muted
                },
                line: None,
            });
            width + px(8)
        };
        shapes::draw(draw.hdc, rect, appearance.ground(window), &marks);
        appearance.caption(
            draw.hdc,
            window,
            RECT {
                right: rect.right - mark_width,
                ..rect
            },
            foreground,
        );
        if crate::ui_input::keyboard_focus_visible()
            && windows::Win32::UI::Input::KeyboardAndMouse::GetFocus() == window
        {
            appearance.focus_outline(draw.hdc, &rect, foreground);
        }
        Some(LRESULT(CDRF_SKIPDEFAULT as isize))
    }
}
pub struct Theme {
    pub dark: bool,
    pub high_contrast: bool,
    pub background: COLORREF,
    pub surface: COLORREF,
    pub text: COLORREF,
    pub muted: COLORREF,
    pub border: COLORREF,
    pub hover: COLORREF,
    /// Recessed areas: tab strip, slider track and the inner pointer ring.
    pub well: COLORREF,
    pub accent: COLORREF,
    /// The iPhone can be controlled right now.
    pub ready: COLORREF,
    pub accent_text: COLORREF,
    pub brush: HBRUSH,
    pub font: HFONT,
    pub heading: HFONT,
    pub small: HFONT,
    pub strong: HFONT,
    pub soft_accent: COLORREF,
    brushes: Vec<(COLORREF, HBRUSH)>,
    pens: Vec<(COLORREF, i32, HPEN)>,
    pub dpi: u32,
}
fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF(u32::from(r) | (u32::from(g) << 8) | (u32::from(b) << 16))
}
impl Theme {
    pub fn new(dpi: u32) -> Self {
        let settings = UISettings::new().ok();
        let foreground = settings
            .as_ref()
            .and_then(|s| s.GetColorValue(UIColorType::Foreground).ok());
        let mut dark =
            foreground.is_some_and(|c| u16::from(c.R) + u16::from(c.G) + u16::from(c.B) > 384);
        if std::env::args().any(|a| a == "--ui-smoke-test") {
            if std::env::args().any(|a| a == "--ui-test-dark") {
                dark = true;
            }
            if std::env::args().any(|a| a == "--ui-test-light") {
                dark = false;
            }
        }
        let mut contrast = HIGHCONTRASTW {
            cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32,
            ..Default::default()
        };
        // SAFETY: Writable initialized structure of the required size; queries system appearance only.
        let high_contrast = unsafe {
            SystemParametersInfoW(
                SPI_GETHIGHCONTRAST,
                contrast.cbSize,
                Some((&mut contrast as *mut HIGHCONTRASTW).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS::default(),
            )
            .is_ok()
        } && contrast.dwFlags.0 & HCF_HIGHCONTRASTON.0 != 0;
        let accent = settings
            .and_then(|s| s.GetColorValue(UIColorType::Accent).ok())
            .map(|c| rgb(c.R, c.G, c.B))
            .unwrap_or(rgb(0, 95, 184));
        let (background, surface, text, muted, border, hover, accent, accent_text) =
            if high_contrast {
                // SAFETY: System color indexes are defined constants and return scalar colors.
                unsafe {
                    (
                        COLORREF(GetSysColor(COLOR_WINDOW)),
                        COLORREF(GetSysColor(COLOR_BTNFACE)),
                        COLORREF(GetSysColor(COLOR_WINDOWTEXT)),
                        COLORREF(GetSysColor(COLOR_GRAYTEXT)),
                        COLORREF(GetSysColor(COLOR_WINDOWTEXT)),
                        COLORREF(GetSysColor(COLOR_BTNFACE)),
                        COLORREF(GetSysColor(COLOR_HIGHLIGHT)),
                        COLORREF(GetSysColor(COLOR_HIGHLIGHTTEXT)),
                    )
                }
            } else {
                let brightness = (accent.0 & 255) * 299
                    + ((accent.0 >> 8) & 255) * 587
                    + ((accent.0 >> 16) & 255) * 114;
                let accent_text = if brightness > 150_000 {
                    rgb(0, 0, 0)
                } else {
                    rgb(255, 255, 255)
                };
                if dark {
                    (
                        rgb(28, 29, 32),
                        rgb(42, 43, 47),
                        rgb(244, 245, 247),
                        rgb(172, 175, 182),
                        rgb(62, 64, 70),
                        rgb(54, 56, 61),
                        accent,
                        accent_text,
                    )
                } else {
                    (
                        rgb(242, 243, 246),
                        rgb(255, 255, 255),
                        rgb(24, 26, 31),
                        rgb(91, 95, 104),
                        rgb(222, 224, 230),
                        rgb(234, 236, 241),
                        accent,
                        accent_text,
                    )
                }
            };
        // SAFETY: GDI objects are owned by this theme and deleted after controls receive replacement fonts.
        let mix = |shift: u32| {
            let b = (background.0 >> shift) & 255;
            let a = (accent.0 >> shift) & 255;
            (b * 85 + a * 15) / 100
        };
        let soft_accent = if high_contrast {
            accent
        } else {
            COLORREF(mix(0) | (mix(8) << 8) | (mix(16) << 16))
        };
        let well = if high_contrast {
            surface
        } else if dark {
            rgb(18, 19, 21)
        } else {
            rgb(227, 229, 235)
        };
        let ready = if high_contrast {
            accent
        } else if dark {
            rgb(84, 200, 130)
        } else {
            rgb(24, 138, 74)
        };
        let colors = [
            background,
            surface,
            text,
            muted,
            border,
            hover,
            accent,
            accent_text,
            soft_accent,
            well,
        ];
        let mut brushes = Vec::new();
        let mut pens = Vec::new();
        for color in colors {
            if brushes.iter().any(|(c, _)| *c == color) {
                continue;
            }
            // SAFETY: Cached GDI resources are owned by Theme and destroyed after all painting stops.
            unsafe {
                brushes.push((color, CreateSolidBrush(color)));
                for logical in [1, 2] {
                    let width = ((logical * dpi + 48) / 96).max(1) as i32;
                    pens.push((color, width, CreatePen(PS_SOLID, width, color)));
                }
            }
        }
        let brush = brushes[0].1;
        Self {
            dark,
            high_contrast,
            background,
            surface,
            text,
            muted,
            border,
            hover,
            well,
            ready,
            accent,
            accent_text,
            brush,
            font: font(dpi, 14, 400),
            heading: font(dpi, 18, 600),
            small: font(dpi, 12, 400),
            strong: font(dpi, 14, 600),
            soft_accent,
            brushes,
            pens,
            dpi,
        }
    }
    pub fn px(&self, n: i32) -> i32 {
        ((i64::from(n) * i64::from(self.dpi) + 48) / 96) as i32
    }
    fn fill(&self, color: COLORREF) -> HBRUSH {
        self.brushes
            .iter()
            .find(|(c, _)| *c == color)
            .map(|(_, b)| *b)
            .unwrap_or(self.brush)
    }
    /// The colour directly behind a control.
    pub fn ground(&self, control: HWND) -> COLORREF {
        if flags(control) & ON_CARD != 0 {
            self.surface
        } else {
            self.background
        }
    }
    pub fn card(&self, rect: RECT) -> Shape {
        Shape::Box {
            rect,
            radius: if self.high_contrast { 0 } else { self.px(10) },
            fill: self.surface,
            line: Some(self.border),
        }
    }
    /// The frame of a text field or list inside a card.
    pub fn field(&self, rect: RECT) -> Shape {
        Shape::Box {
            rect,
            radius: if self.high_contrast { 0 } else { self.px(7) },
            fill: self.background,
            line: Some(self.border),
        }
    }
    pub fn divider(&self, left: i32, right: i32, y: i32) -> Shape {
        Shape::Box {
            rect: RECT {
                left,
                top: y,
                right: right - 1,
                bottom: y + 1,
            },
            radius: 0,
            fill: self.border,
            line: None,
        }
    }
    /// Size of a control's text in its own font, wrapped at `width` if given.
    fn text_size(&self, control: HWND, width: Option<i32>) -> (i32, i32) {
        let mut buffer = [0u16; 512];
        // SAFETY: Fixed writable buffer. The DC is restored and released; the font
        // belongs to the retained theme.
        unsafe {
            let count = GetWindowTextW(control, &mut buffer).max(0) as usize;
            if count == 0 {
                return (0, 0);
            }
            let font = match flags(control) & TEXT_ROLE {
                2 => self.small,
                0 => self.font,
                _ => self.strong,
            };
            let dc = GetDC(Some(control));
            let old = SelectObject(dc, font.into());
            let mut rect = RECT {
                right: width.unwrap_or(0),
                ..Default::default()
            };
            let wrap = if width.is_some() {
                DT_WORDBREAK
            } else {
                DT_SINGLELINE
            };
            DrawTextW(
                dc,
                &mut buffer[..count],
                &mut rect,
                DT_CALCRECT | DT_NOPREFIX | wrap,
            );
            SelectObject(dc, old);
            ReleaseDC(Some(control), dc);
            (rect.right, rect.bottom)
        }
    }
    pub fn text_width(&self, control: HWND) -> i32 {
        self.text_size(control, None).0
    }
    pub fn text_height(&self, control: HWND, width: i32) -> i32 {
        self.text_size(control, Some(width)).1
    }
    /// A control's own text, with an optional muted second line after a line break.
    fn caption(&self, dc: HDC, control: HWND, rect: RECT, color: COLORREF) {
        let mut buffer = [0u16; 260];
        // SAFETY: Fixed writable buffer, live paint DC and fonts retained by Theme.
        unsafe {
            let count = GetWindowTextW(control, &mut buffer).max(0) as usize;
            let mut lines = buffer[..count].split_mut(|c| *c == 10);
            let (first, second) = (lines.next(), lines.next());
            SetBkMode(dc, TRANSPARENT);
            let middle = (rect.top + rect.bottom) / 2;
            let split = second.is_some();
            for (text, font, color, top, bottom) in [
                (
                    first,
                    self.font,
                    color,
                    if split {
                        middle - self.px(20)
                    } else {
                        rect.top
                    },
                    if split { middle } else { rect.bottom },
                ),
                (second, self.small, self.muted, middle, middle + self.px(18)),
            ] {
                let Some(text) = text.filter(|t| !t.is_empty()) else {
                    continue;
                };
                let old = SelectObject(dc, font.into());
                SetTextColor(dc, color);
                let mut line = RECT {
                    top,
                    bottom,
                    ..rect
                };
                DrawTextW(
                    dc,
                    text,
                    &mut line,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
                SelectObject(dc, old);
            }
        }
    }
    /// Pointer-pad buttons: the glyph shows direction, one chevron near and two far.
    fn draw_pad(&self, draw: &DRAWITEMSTRUCT, kind: isize, hover: bool) {
        let r = draw.rcItem;
        let (x, y) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
        let radius = (r.right - r.left) / 2 - 1;
        let disabled = draw.itemState.0 & ODS_DISABLED.0 != 0;
        let pressed = draw.itemState.0 & ODS_SELECTED.0 != 0;
        let focused =
            draw.itemState.0 & ODS_FOCUS.0 != 0 && crate::ui_input::keyboard_focus_visible();
        let far = (5..=8).contains(&kind);
        let ground = if far { self.surface } else { self.well };
        let click = kind == 9;
        let fill = match (disabled, click) {
            (true, true) => self.surface,
            (false, true) => self.accent,
            (false, false) if pressed => self.border,
            (false, false) if hover => self.hover,
            _ => ground,
        };
        let ink = match (disabled, click) {
            (true, _) => self.muted,
            (false, true) => self.accent_text,
            (false, false) => self.text,
        };
        let mut marks = vec![Shape::Disc {
            x,
            y,
            radius,
            fill,
            line: focused.then_some(self.text),
        }];
        if !click {
            let direction = [(-1, 0), (0, -1), (0, 1), (1, 0)][((kind - 1) % 4) as usize];
            let offsets: &[i32] = if far { &[-3, 4] } else { &[0] };
            for offset in offsets {
                marks.extend(shapes::chevron(
                    x + direction.0 * self.px(*offset),
                    y + direction.1 * self.px(*offset),
                    direction,
                    self.px(6),
                    self.px(2),
                    ink,
                ));
            }
        }
        shapes::draw(draw.hDC, r, ground, &marks);
        if click {
            let _ = crate::svg_icons::draw(
                crate::toolbar::Icon::Control,
                draw.hDC,
                r,
                self.px(24),
                ink,
                fill,
            );
        }
    }
    fn stroke(&self, color: COLORREF, width: i32) -> HPEN {
        self.pens
            .iter()
            .find(|(c, w, _)| *c == color && *w == width)
            .map(|(_, _, p)| *p)
            .unwrap_or(self.pens[0].2)
    }
    pub fn text_style(&self, window: HWND, style: isize) {
        // SAFETY: Caller owns this STATIC label; fonts are retained by Theme.
        unsafe {
            SetWindowLongPtrW(window, GWLP_USERDATA, style);
            let font = match style {
                1 => self.heading,
                2 => self.small,
                3 => self.strong,
                _ => self.font,
            };
            SendMessageW(
                window,
                WM_SETFONT,
                Some(WPARAM(font.0 as usize)),
                Some(LPARAM(1)),
            );
        }
    }
    pub fn apply_fonts(&self, window: HWND) {
        // SAFETY: Enumeration is synchronous; Theme stays live through every callback.
        unsafe {
            let _ = EnumChildWindows(
                Some(window),
                Some(font_child),
                LPARAM((self as *const Theme) as isize),
            );
        }
    }
    pub fn apply_window(&self, window: HWND) {
        if let Err(error) = crate::app_icon::apply(window) {
            tracing::warn!(%error, "Application icon could not be loaded");
        }
        let dark = i32::from(self.dark && !self.high_contrast);
        let corners = if self.high_contrast {
            DWMWCP_DONOTROUND
        } else {
            DWMWCP_ROUND
        };
        let backdrop = if self.high_contrast {
            DWMSBT_NONE
        } else {
            DWMSBT_MAINWINDOW
        };
        // SAFETY: DWM copies fixed-size attribute values. Unsupported APIs/attributes fall back to solid Win32 drawing.
        unsafe {
            let _ = DwmSetWindowAttribute(
                window,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&dark as *const i32).cast(),
                4,
            );
            let _ = DwmSetWindowAttribute(
                window,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&corners as *const DWM_WINDOW_CORNER_PREFERENCE).cast(),
                4,
            );
            let _ = DwmSetWindowAttribute(
                window,
                DWMWA_SYSTEMBACKDROP_TYPE,
                (&backdrop as *const DWM_SYSTEMBACKDROP_TYPE).cast(),
                4,
            );
        }
    }
    pub fn draw_button(&self, draw: &DRAWITEMSTRUCT, active: bool, hover: bool) {
        let bits = flags(draw.hwndItem);
        let pad = (bits >> PAD_SHIFT) & 15;
        if pad != 0 {
            self.draw_pad(draw, pad, hover);
            return;
        }
        let icon = crate::toolbar::icon(draw.hwndItem);
        let captured = bits & 4 != 0;
        // Bit 3 marks the native Settings tabs.
        let navigation = bits & 8 != 0;
        let row = bits & ROW != 0;
        let disabled = draw.itemState.0 & ODS_DISABLED.0 != 0;
        let pressed = draw.itemState.0 & ODS_SELECTED.0 != 0;
        let focused =
            draw.itemState.0 & ODS_FOCUS.0 != 0 && crate::ui_input::keyboard_focus_visible();
        let ground = if navigation {
            self.well
        } else {
            self.ground(draw.hwndItem)
        };
        let filled = active && ((!navigation && icon.is_none()) || captured);
        let fill = if navigation && active {
            self.surface
        } else if disabled {
            ground
        } else if filled {
            self.accent
        } else if pressed {
            self.border
        } else if active {
            self.soft_accent
        } else if hover {
            self.hover
        } else if icon.is_some() || navigation || row {
            ground
        } else if ground == self.surface {
            self.background
        } else {
            self.surface
        };
        let foreground = if disabled || (navigation && !active) {
            self.muted
        } else if filled {
            self.accent_text
        } else {
            self.text
        };
        // Plain buttons keep an outline; everything else is quiet until used.
        let line = if self.high_contrast {
            Some(self.border)
        } else if active && icon.is_some() {
            Some(self.accent)
        } else if icon.is_none() && !navigation && !row && !filled {
            Some(self.border)
        } else {
            None
        };
        let r = draw.rcItem;
        let mut marks = vec![Shape::Box {
            rect: r,
            radius: if self.high_contrast { 0 } else { self.px(7) },
            fill,
            line,
        }];
        if bits & OPENS != 0 {
            marks.extend(shapes::chevron(
                r.right - self.px(12),
                (r.top + r.bottom) / 2,
                (1, 0),
                self.px(5),
                self.px(2),
                self.muted,
            ));
        }
        shapes::draw(draw.hDC, r, ground, &marks);
        if row {
            self.caption(
                draw.hDC,
                draw.hwndItem,
                RECT {
                    left: r.left + self.px(8),
                    right: r.right - self.px(24),
                    ..r
                },
                foreground,
            );
            if focused {
                self.focus_outline(draw.hDC, &r, foreground);
            }
            return;
        }
        // SAFETY: DRAWITEMSTRUCT supplies a valid HDC for this synchronous paint. All temporary objects are restored/deleted.
        unsafe {
            if let Some(icon) = icon
                && crate::svg_icons::draw(icon, draw.hDC, r, self.px(20), foreground, fill).is_ok()
            {
                if focused {
                    self.focus_outline(draw.hDC, &r, foreground);
                }
                return;
            }
            // Keep the native button's accessible text available if Windows
            // cannot create the SVG target. No mixed-family substitute icon.
            let font = if navigation && active {
                self.strong
            } else {
                self.font
            };
            let old_font = SelectObject(draw.hDC, font.into());
            SetBkMode(draw.hDC, TRANSPARENT);
            SetTextColor(draw.hDC, foreground);
            let mut text = [0u16; 160];
            let count = GetWindowTextW(draw.hwndItem, &mut text).max(0) as usize;
            let mut text_rect = r;
            DrawTextW(
                draw.hDC,
                &mut text[..count],
                &mut text_rect,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
            SelectObject(draw.hDC, old_font);
            if focused {
                self.focus_outline(draw.hDC, &r, foreground);
            }
        }
    }
    fn draw_combo(&self, draw: &DRAWITEMSTRUCT) {
        // SAFETY: Windows supplies a live DC for this synchronous paint; the selected
        // font is restored before returning.
        unsafe {
            let selected = draw.itemState.0 & ODS_SELECTED.0 != 0;
            FillRect(
                draw.hDC,
                &draw.rcItem,
                self.fill(if selected { self.accent } else { self.surface }),
            );
            SetBkMode(draw.hDC, TRANSPARENT);
            SetTextColor(
                draw.hDC,
                if selected {
                    self.accent_text
                } else {
                    self.text
                },
            );
            let Some(mut text) = combo_text(draw.hwndItem, draw.itemID as i32 as isize) else {
                return;
            };
            let previous = SelectObject(draw.hDC, self.font.into());
            let mut rect = draw.rcItem;
            rect.left += self.px(8);
            rect.right -= self.px(4);
            DrawTextW(
                draw.hDC,
                &mut text,
                &mut rect,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            SelectObject(draw.hDC, previous);
            if crate::ui_input::keyboard_focus_visible() && draw.itemState.0 & ODS_FOCUS.0 != 0 {
                self.focus_outline(draw.hDC, &draw.rcItem, self.text);
            }
        }
    }
    fn focus_outline(&self, dc: HDC, rect: &RECT, color: COLORREF) {
        // SAFETY: The outline stays inside the existing control bounds. Restore
        // selected GDI objects before freeing the temporary solid pen.
        unsafe {
            let inset = self.px(3);
            let radius = self.px(6);
            let pen = self.stroke(color, self.px(2).max(1));
            let previous_pen = SelectObject(dc, pen.into());
            let previous_brush = SelectObject(dc, GetStockObject(NULL_BRUSH));
            let _ = RoundRect(
                dc,
                rect.left + inset,
                rect.top + inset,
                rect.right - inset,
                rect.bottom - inset,
                radius * 2,
                radius * 2,
            );
            SelectObject(dc, previous_brush);
            SelectObject(dc, previous_pen);
        }
    }
}
fn font(dpi: u32, pixels: i32, weight: i32) -> HFONT {
    let mut data = LOGFONTW {
        lfHeight: -((pixels as i64 * i64::from(dpi) + 48) / 96) as i32,
        lfWeight: weight,
        lfCharSet: DEFAULT_CHARSET,
        lfQuality: CLEARTYPE_QUALITY,
        ..Default::default()
    };
    // GDI silently substitutes an unrelated face for a missing font, so check what
    // it chose. Segoe UI Variable exists only on Windows 11.
    let mut face = |name: &str| {
        data.lfFaceName = [0; 32];
        for (to, unit) in data.lfFaceName.iter_mut().zip(name.encode_utf16()) {
            *to = unit;
        }
        // SAFETY: LOGFONTW is fully initialized. The screen DC is released and the
        // font deselected before use elsewhere.
        unsafe {
            let font = CreateFontIndirectW(&data);
            let dc = GetDC(None);
            let old = SelectObject(dc, font.into());
            let mut chosen = [0u16; 32];
            let count = GetTextFaceW(dc, Some(&mut chosen)).max(0) as usize;
            SelectObject(dc, old);
            ReleaseDC(None, dc);
            let chosen = String::from_utf16_lossy(&chosen[..count]);
            (
                font,
                chosen.trim_end_matches('\0').eq_ignore_ascii_case(name),
            )
        }
    };
    // On Windows 10 the semibold weight is a separate family.
    let names: &[&str] = if weight >= 600 {
        &["Segoe UI Variable Text", "Segoe UI Semibold"]
    } else {
        &["Segoe UI Variable Text"]
    };
    for name in names {
        let (font, available) = face(name);
        if available {
            return font;
        }
        // SAFETY: The rejected font is not selected into any DC.
        unsafe {
            let _ = DeleteObject(font.into());
        }
    }
    face("Segoe UI").0
}
impl Drop for Theme {
    fn drop(&mut self) {
        // SAFETY: Owned GDI handles are not selected in any app paint DC during destruction.
        unsafe {
            let _ = DeleteObject(self.font.into());
            let _ = DeleteObject(self.heading.into());
            let _ = DeleteObject(self.small.into());
            let _ = DeleteObject(self.strong.into());
            for (_, brush) in &self.brushes {
                let _ = DeleteObject((*brush).into());
            }
            for (_, _, pen) in &self.pens {
                let _ = DeleteObject((*pen).into());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use windows::core::w;
    thread_local! { static CLICKS: Cell<u32> = const { Cell::new(0) }; }
    unsafe extern "system" fn parent(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if message == WM_COMMAND && wparam.0 >> 16 == BN_CLICKED as usize {
            CLICKS.set(CLICKS.get() + 1);
        }
        // SAFETY: Unhandled messages of the test's own window.
        unsafe { DefWindowProcW(window, message, wparam, lparam) }
    }
    #[test]
    fn quick_clicks_on_a_drawn_button_all_count() -> windows::core::Result<()> {
        // SAFETY: Hidden windows of this test thread; messages go only to them.
        unsafe {
            let class = WNDCLASSW {
                lpfnWndProc: Some(parent),
                lpszClassName: w!("iMirrorReachButtonTest"),
                ..Default::default()
            };
            assert_ne!(RegisterClassW(&class), 0);
            let create = |class, style, owner| {
                CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    class,
                    w!(""),
                    style,
                    0,
                    0,
                    40,
                    40,
                    owner,
                    None,
                    None,
                    None,
                )
            };
            let window = create(w!("iMirrorReachButtonTest"), WS_OVERLAPPED, None)?;
            let style = WS_CHILD | WS_VISIBLE | WINDOW_STYLE(BS_OWNERDRAW as u32);
            let button = create(w!("BUTTON"), style, Some(window))?;
            style_button(button);
            // Windows reports the second and fourth press as double-clicks.
            for press in [
                WM_LBUTTONDOWN,
                WM_LBUTTONDBLCLK,
                WM_LBUTTONDOWN,
                WM_LBUTTONDBLCLK,
            ] {
                let inside = Some(LPARAM(10 | 10 << 16));
                SendMessageW(button, press, Some(WPARAM(1)), inside);
                SendMessageW(button, WM_LBUTTONUP, Some(WPARAM(0)), inside);
            }
            DestroyWindow(window)?;
        }
        assert_eq!(CLICKS.get(), 4);
        Ok(())
    }
}
