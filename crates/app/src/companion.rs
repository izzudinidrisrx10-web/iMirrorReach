//! Keeps Settings and Diagnostics beside the mirror. Geometry only: no phone input.
use crate::window_layout::{self, Extent};
use std::cell::RefCell;
use windows::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
    UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::*},
};

/// First size of both panels at 100% scale. A docked panel takes the mirror's height.
pub const WIDTH: i32 = 436;
pub const HEIGHT: i32 = 640;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}
impl Side {
    fn other(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
        }
    }
}

#[derive(Clone, Copy)]
struct Panel {
    window: HWND,
    owner: HWND,
    side: Side,
    docked: bool,
    size: Extent,
}

thread_local! {
    // Copied out before every Win32 call, because moving a window re-enters this module.
    static PANELS: RefCell<Vec<Panel>> = const { RefCell::new(Vec::new()) };
}

/// Left edges for the mirror and its panels, in visible pixels.
#[derive(Debug, PartialEq, Eq)]
struct Row {
    owner: i32,
    left: Option<i32>,
    right: Option<i32>,
}

/// Put one panel on each side. With `shift`, the mirror moves just enough to make
/// room; otherwise a panel without room stays on screen and overlaps it.
fn arrange(owner: RECT, left: Option<i32>, right: Option<i32>, work: RECT, shift: bool) -> Row {
    let width = owner.right - owner.left;
    let fits_left = |panel: i32| owner.left - panel >= work.left;
    let fits_right = |panel: i32| owner.right + panel <= work.right;
    // A single panel uses the opposite side before the mirror has to move.
    let (left, right) = match (left, right) {
        (Some(panel), None) if !fits_left(panel) && fits_right(panel) => (None, Some(panel)),
        (None, Some(panel)) if !fits_right(panel) && fits_left(panel) => (Some(panel), None),
        sides => sides,
    };
    let lowest = work.left + left.unwrap_or(0);
    let highest = work.right - right.unwrap_or(0) - width;
    let start = if shift && (left.is_some() || right.is_some()) && lowest <= highest {
        owner.left.clamp(lowest, highest)
    } else {
        owner.left
    };
    let inside = |x: i32, panel: i32| x.clamp(work.left, (work.right - panel).max(work.left));
    Row {
        owner: start,
        left: left.map(|panel| inside(start - panel, panel)),
        right: right.map(|panel| inside(start + width, panel)),
    }
}

fn rect(window: HWND) -> Option<RECT> {
    let mut rect = RECT::default();
    // SAFETY: Read-only query with a writable, correctly sized rectangle.
    unsafe { GetWindowRect(window, &mut rect) }.ok()?;
    Some(rect)
}

fn visible(window: HWND) -> Option<RECT> {
    let mut frame = RECT::default();
    // SAFETY: DWM writes one RECT for this live app window.
    let known = unsafe {
        DwmGetWindowAttribute(
            window,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut frame as *mut RECT).cast(),
            size_of::<RECT>() as u32,
        )
    };
    if known.is_ok() && frame.right > frame.left {
        Some(frame)
    } else {
        rect(window)
    }
}

/// The first-size height for this window's screen scale.
fn first_height(window: HWND) -> i32 {
    // SAFETY: Read-only DPI of a live app window.
    HEIGHT * unsafe { GetDpiForWindow(window) }.max(96) as i32 / 96
}

/// The mirror's height, but never too short to use or taller than the screen.
fn panel_height(mirror: i32, work: RECT, least: i32) -> i32 {
    mirror.max(least).min(work.bottom - work.top)
}

/// Normal, on-screen state. Minimized and maximized windows are left alone.
fn normal(window: HWND) -> bool {
    // SAFETY: Read-only state of a live app window.
    unsafe { !IsIconic(window).as_bool() && !IsZoomed(window).as_bool() }
}

fn change(window: HWND, edit: impl Fn(&mut Panel)) {
    PANELS.with_borrow_mut(|panels| {
        if let Some(panel) = panels.iter_mut().find(|p| p.window == window) {
            edit(panel);
        }
    });
}

fn apply(owner: HWND, opening: Option<HWND>, shift: bool) {
    let panels: Vec<Panel> = PANELS.with_borrow(|panels| {
        panels
            .iter()
            .filter(|p| p.owner == owner && p.docked)
            .copied()
            .collect()
    });
    if panels.is_empty() {
        return;
    }
    // SAFETY: Read-only state of live app windows.
    if unsafe { IsIconic(owner).as_bool() } {
        return;
    }
    let shown = |side| {
        panels.iter().find(|p| {
            p.side == side
                && normal(p.window)
                // SAFETY: Read-only state of a live app window.
                && (opening == Some(p.window) || unsafe { IsWindowVisible(p.window).as_bool() })
        })
    };
    let (left, right) = (shown(Side::Left), shown(Side::Right));
    let (Some(outer), Some(frame), Ok(monitor)) = (
        rect(owner),
        visible(owner),
        window_layout::monitor(owner, None),
    ) else {
        return;
    };
    if left.is_none() && right.is_none() {
        return;
    }
    let work = monitor.rcWork;
    // SAFETY: Read-only style of a live app window; fullscreen has no caption.
    let framed = unsafe { GetWindowLongW(owner, GWL_STYLE) as u32 } & WS_CAPTION.0 == WS_CAPTION.0;
    let movable = normal(owner) && framed;
    // Windows 10 and 11 add invisible resize borders at the left, right and bottom.
    let border = if movable {
        (frame.left - outer.left).max(0)
    } else {
        0
    };
    let width = |panel: Option<&Panel>| {
        panel
            .and_then(|p| rect(p.window))
            .map(|r| r.right - r.left - 2 * border)
    };
    let row = arrange(frame, width(left), width(right), work, shift && movable);
    if row.owner != frame.left {
        // SAFETY: Position only; the size, focus and video session are unchanged.
        unsafe {
            let _ = SetWindowPos(
                owner,
                None,
                outer.left + row.owner - frame.left,
                outer.top,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
    // A lone panel may have been given the other side, so pair by what exists.
    let mut slots = [row.left, row.right].into_iter().flatten();
    for panel in [left, right].into_iter().flatten() {
        let (Some(x), Some(bounds)) = (slots.next(), rect(panel.window)) else {
            continue;
        };
        // Same height as the mirror, so the windows read as one. The bottom resize
        // border is invisible, like the side ones.
        let height = if movable {
            panel_height(frame.bottom - frame.top, work, first_height(panel.window)) + border
        } else {
            bounds.bottom - bounds.top
        };
        let size = Extent {
            width: bounds.right - bounds.left,
            height,
        };
        let top = frame
            .top
            .min(work.bottom - size.height + border)
            .max(work.top);
        change(panel.window, |p| p.size = size);
        if (bounds.left, bounds.top, bounds.bottom - bounds.top) != (x - border, top, height) {
            // SAFETY: Position and height only, for a window owned by this UI thread.
            unsafe {
                let _ = SetWindowPos(
                    panel.window,
                    None,
                    x - border,
                    top,
                    size.width,
                    size.height,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
    }
}

/// Call right before showing a panel. One that is already open stays where it is.
pub fn open(owner: HWND, window: HWND, side: Side) {
    // SAFETY: Read-only state of a live app window.
    if unsafe { IsWindowVisible(window).as_bool() } {
        return;
    }
    PANELS.with_borrow_mut(|panels| {
        panels.retain(|p| p.window != window);
        // The other panel may have been moved to this side by the user.
        let taken = panels
            .iter()
            .any(|p| p.owner == owner && p.docked && p.side == side);
        panels.push(Panel {
            window,
            owner,
            side: if taken { side.other() } else { side },
            docked: true,
            size: Extent {
                width: 0,
                height: 0,
            },
        });
    });
    apply(owner, Some(window), true);
}

/// The mirror moved or changed size.
pub fn follow(owner: HWND) {
    apply(owner, None, false);
}

/// The mirror came to rest, so it may move to make room for its panels.
pub fn settle(owner: HWND) {
    apply(owner, None, true);
}

/// The user finished moving or resizing a panel. Near the mirror it snaps to that
/// side; farther away it stays free until it is opened again.
pub fn dropped(window: HWND) {
    let Some(panel) =
        PANELS.with_borrow(|panels| panels.iter().find(|p| p.window == window).copied())
    else {
        return;
    };
    let (Some(bounds), Some(frame), Some(owner)) =
        (rect(window), visible(window), visible(panel.owner))
    else {
        return;
    };
    let resized = (bounds.right - bounds.left, bounds.bottom - bounds.top)
        != (panel.size.width, panel.size.height);
    if !resized || !panel.docked {
        // SAFETY: Read-only DPI of a live app window.
        let reach = 32 * unsafe { GetDpiForWindow(window) }.max(96) as i32 / 96;
        let side = near(frame, owner, reach);
        PANELS.with_borrow_mut(|panels| {
            for p in panels.iter_mut().filter(|p| p.owner == panel.owner) {
                if p.window == window {
                    p.docked = side.is_some();
                    p.side = side.unwrap_or(p.side);
                } else if side == Some(p.side) {
                    p.side = p.side.other();
                }
            }
        });
    }
    settle(panel.owner);
}

fn near(panel: RECT, owner: RECT, reach: i32) -> Option<Side> {
    if (panel.top - owner.top).abs() > reach {
        None
    } else if (panel.left - owner.right).abs() <= reach {
        Some(Side::Right)
    } else if (panel.right - owner.left).abs() <= reach {
        Some(Side::Left)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const WORK: RECT = RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1040,
    };
    fn phone(left: i32) -> RECT {
        RECT {
            left,
            top: 60,
            right: left + 387,
            bottom: 968,
        }
    }
    fn row(owner: i32, left: Option<i32>, right: Option<i32>) -> Row {
        Row { owner, left, right }
    }

    #[test]
    fn panels_sit_beside_the_mirror_without_covering_it() {
        // Room on the preferred side: the mirror does not move.
        assert_eq!(
            arrange(phone(100), None, Some(826), WORK, true),
            row(100, None, Some(487))
        );
        // Preferred side is full: use the other one.
        assert_eq!(
            arrange(phone(1500), None, Some(826), WORK, true),
            row(1500, Some(674), None)
        );
        assert_eq!(
            arrange(phone(100), Some(546), None, WORK, true),
            row(100, None, Some(487))
        );
        // Centred on a 1920-pixel screen: move the mirror only as far as needed.
        assert_eq!(
            arrange(phone(766), None, Some(826), WORK, true),
            row(707, None, Some(1094))
        );
        // Both panels are fully visible at any starting position.
        for start in [0, 300, 766, 1200, 1533] {
            let r = arrange(phone(start), Some(546), Some(826), WORK, true);
            assert!(r.owner >= 546 && r.owner + 387 + 826 <= 1920);
            assert_eq!(
                (r.left, r.right),
                (Some(r.owner - 546), Some(r.owner + 387))
            );
        }
    }

    #[test]
    fn panels_stay_on_screen_while_dragging_and_on_small_or_negative_monitors() {
        // During a drag the mirror stays under the user's pointer.
        assert_eq!(
            arrange(phone(766), None, Some(826), WORK, false),
            row(766, None, Some(1094))
        );
        // Too narrow for both: overlap, never leave the screen or move the mirror.
        let small = RECT {
            left: -1100,
            top: 0,
            right: 0,
            bottom: 700,
        };
        let r = arrange(phone(-700), None, Some(826), small, true);
        assert_eq!(r, row(-700, None, Some(-826)));
        // A panel wider than the monitor keeps its left edge visible.
        assert_eq!(
            arrange(phone(-700), None, Some(1300), small, true).right,
            Some(-1100)
        );
    }

    #[test]
    fn panels_take_the_mirrors_height_within_limits() {
        assert_eq!(panel_height(908, WORK, HEIGHT), 908);
        assert_eq!(panel_height(420, WORK, HEIGHT), HEIGHT);
        assert_eq!(panel_height(1500, WORK, HEIGHT), 1040);
    }

    #[test]
    fn dropping_a_panel_snaps_near_the_mirror_and_detaches_far_away() {
        let owner = phone(700);
        let at = |left: i32, top: i32| RECT {
            left,
            top,
            right: left + 546,
            bottom: top + 480,
        };
        assert_eq!(near(at(1100, 70), owner, 32), Some(Side::Right));
        assert_eq!(near(at(140, 50), owner, 32), Some(Side::Left));
        assert_eq!(near(at(1200, 60), owner, 32), None);
        assert_eq!(near(at(1087, 400), owner, 32), None);
    }
}
