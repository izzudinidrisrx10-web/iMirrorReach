//! Smooth app-chrome shapes, with plain GDI drawing if Direct2D is unavailable.
use windows::Win32::{
    Foundation::{COLORREF, POINT, RECT},
    Graphics::Gdi::*,
};

/// Coordinates are in the same space as the device context.
#[derive(Clone, Copy, Debug)]
pub enum Shape {
    Box {
        rect: RECT,
        radius: i32,
        fill: COLORREF,
        line: Option<COLORREF>,
    },
    Disc {
        x: i32,
        y: i32,
        radius: i32,
        fill: COLORREF,
        line: Option<COLORREF>,
    },
    Line {
        from: POINT,
        to: POINT,
        width: i32,
        color: COLORREF,
    },
}

/// Fill `bounds` with `ground`, then draw the shapes in order.
pub fn draw(dc: HDC, bounds: RECT, ground: COLORREF, shapes: &[Shape]) {
    if bounds.right <= bounds.left || bounds.bottom <= bounds.top {
        return;
    }
    if crate::svg_icons::shapes(dc, bounds, ground, shapes).is_ok() {
        return;
    }
    // SAFETY: The caller supplies a live paint DC. Every temporary object is
    // deselected and deleted before returning.
    unsafe {
        let brush = CreateSolidBrush(ground);
        FillRect(dc, &bounds, brush);
        let _ = DeleteObject(brush.into());
        for shape in shapes {
            let (fill, line, width) = match *shape {
                Shape::Box { fill, line, .. } | Shape::Disc { fill, line, .. } => {
                    (fill, line.unwrap_or(fill), 1)
                }
                Shape::Line { color, width, .. } => (color, color, width),
            };
            let brush = CreateSolidBrush(fill);
            let pen = CreatePen(PS_SOLID, width, line);
            let old_brush = SelectObject(dc, brush.into());
            let old_pen = SelectObject(dc, pen.into());
            match *shape {
                Shape::Box { rect, radius, .. } => {
                    let _ = RoundRect(
                        dc,
                        rect.left,
                        rect.top,
                        rect.right,
                        rect.bottom,
                        radius * 2,
                        radius * 2,
                    );
                }
                Shape::Disc { x, y, radius, .. } => {
                    let _ = Ellipse(dc, x - radius, y - radius, x + radius, y + radius);
                }
                Shape::Line { from, to, .. } => {
                    let _ = Polyline(dc, &[from, to]);
                }
            }
            SelectObject(dc, old_brush);
            SelectObject(dc, old_pen);
            let _ = DeleteObject(brush.into());
            let _ = DeleteObject(pen.into());
        }
    }
}

/// A chevron centred on a point. `(dx, dy)` is the unit direction it points to.
pub fn chevron(
    x: i32,
    y: i32,
    (dx, dy): (i32, i32),
    size: i32,
    width: i32,
    color: COLORREF,
) -> [Shape; 2] {
    let half = size / 2;
    let tip = POINT {
        x: x + dx * half,
        y: y + dy * half,
    };
    let arm = |side: i32| POINT {
        x: x - dx * half + dy * side * size,
        y: y - dy * half + dx * side * size,
    };
    [-1, 1].map(|side| Shape::Line {
        from: arm(side),
        to: tip,
        width,
        color,
    })
}
