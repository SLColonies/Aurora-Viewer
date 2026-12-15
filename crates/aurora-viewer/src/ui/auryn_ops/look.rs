//! The AURYN // OPS overlay's own look, as Samuel approved it in the mockup
//! (auryn/brain/overlay-mockup, v4): navy glass, cyan lines, magenta for
//! what needs him, violet for the agent chat, chamfered corners, a stacked
//! stroke glow and faint scan lines. Every colour and shape of the overlay
//! is here, so the rest of the module draws with these and nothing else.

use egui::{Color32, Pos2, Rect, Stroke, Vec2, pos2};

/// The panels' glass: the mockup's rgba(10,14,34,.78) is over a blur of
/// everything behind; the viewer blurs the world only, so over its windows
/// the glass is denser (.92) for no window's text to read through.
pub const NAVY: Color32 = Color32::from_rgba_unmultiplied_const(10, 14, 34, 235);
/// The badge's face, a little denser, rgba(10,14,34,.82).
pub const NAVY_BADGE: Color32 = Color32::from_rgba_unmultiplied_const(10, 14, 34, 209);
/// The plate under the "AURYN" tag, rgba(10,14,34,.85).
pub const NAVY_PLATE: Color32 = Color32::from_rgba_unmultiplied_const(10, 14, 34, 217);
/// #5af0ff.
pub const CYAN: Color32 = Color32::from_rgb(90, 240, 255);
/// #ff46c8.
pub const PINK: Color32 = Color32::from_rgb(255, 70, 200);
/// The pink of a need's reason line, #ffb3e6.
pub const PINK_SOFT: Color32 = Color32::from_rgb(255, 179, 230);
/// Text, #e9f1ff.
pub const TEXT: Color32 = Color32::from_rgb(233, 241, 255);
/// Secondary text, #8ea3c4.
pub const DIM: Color32 = Color32::from_rgb(142, 163, 196);
/// List text, #cfe0ff.
pub const LIST: Color32 = Color32::from_rgb(207, 224, 255);

/// The Desk's pills (the CRM concept, 11 Dec 2026): a stage, a quiet
/// player, a no-show, a support ticket.
pub const GREEN: Color32 = Color32::from_rgb(70, 214, 120);
pub const AMBER: Color32 = Color32::from_rgb(255, 176, 64);
pub const CRIMSON: Color32 = Color32::from_rgb(255, 72, 110);
pub const VIOLET: Color32 = Color32::from_rgb(178, 120, 255);

/// The chamfer of a panel's top-left and bottom-right corners.
pub const CHAMFER: f32 = 14.0;

/// `c` at `alpha` (0..1) of its own opacity.
pub fn alpha(c: Color32, alpha: f32) -> Color32 {
    let a = (f32::from(c.a()) * alpha.clamp(0.0, 1.0)).round() as u8;
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

/// The panel's outline: top-left and bottom-right corners cut by `cut`.
pub fn chamfer(r: Rect, cut: f32) -> Vec<Pos2> {
    let c = cut.min(r.width() / 2.0).min(r.height() / 2.0);
    vec![
        pos2(r.left() + c, r.top()),
        pos2(r.right(), r.top()),
        pos2(r.right(), r.bottom() - c),
        pos2(r.right() - c, r.bottom()),
        pos2(r.left(), r.bottom()),
        pos2(r.left(), r.top() + c),
    ]
}

/// The hexagon of the badge, pointy top, inscribed in `r`, as the mockup's
/// `42,4 78,25 78,67 42,88 6,67 6,25` in its 84 × 92 box.
pub fn hexagon(r: Rect) -> Vec<Pos2> {
    let at = |x: f32, y: f32| pos2(r.left() + r.width() * x / 84.0, r.top() + r.height() * y / 92.0);
    vec![
        at(42.0, 4.0),
        at(78.0, 25.0),
        at(78.0, 67.0),
        at(42.0, 88.0),
        at(6.0, 67.0),
        at(6.0, 25.0),
    ]
}

/// The glass as shapes, for a panel laid out first and painted behind its
/// content after (`Painter::set` on a placeholder): fill, scan lines and
/// glow.
pub fn glass_shapes(r: Rect, opacity: f32) -> Vec<egui::Shape> {
    let pts = chamfer(r, CHAMFER);
    // The world blurred behind, as the mockup's backdrop-filter and the
    // theme's windows (`widgets::overlay`); then the navy over it.
    let mut out = vec![
        aurora_render::glass_region(r.shrink(1.0), 0.0, opacity, 0.65),
        egui::Shape::convex_polygon(pts.clone(), alpha(NAVY, opacity), Stroke::NONE),
    ];
    let line = Stroke::new(1.0, alpha(CYAN, 0.035 * opacity));
    let c = CHAMFER.min(r.width() / 2.0).min(r.height() / 2.0);
    let mut y = r.top() + 0.5;
    while y < r.bottom() {
        // Inside the chamfered outline: the cut corners shorten the line.
        let left = r.left() + (c - (y - r.top())).max(0.0);
        let right = r.right() - (y - (r.bottom() - c)).max(0.0);
        if right > left {
            out.push(egui::Shape::hline(left..=right, y, line));
        }
        y += 4.0;
    }
    for (w, a) in [(9.0, 0.07), (4.0, 0.14), (1.0, 0.55)] {
        out.push(egui::Shape::closed_line(
            pts.clone(),
            Stroke::new(w, alpha(alpha(CYAN, a), opacity)),
        ));
    }
    out
}

/// A divider across a panel, as the sections' bottom borders.
pub fn rule(painter: &egui::Painter, left: f32, right: f32, y: f32, strong: bool) {
    let c = alpha(CYAN, if strong { 0.25 } else { 0.14 });
    painter.hline(left..=right, y, Stroke::new(1.0, c));
}

/// A step of the focus bar: a slanted segment (the mockup's 3 px skew).
pub fn step_shape(r: Rect) -> Vec<Pos2> {
    let s = 3.0_f32.min(r.width() / 3.0);
    vec![
        pos2(r.left() + s, r.top()),
        pos2(r.right(), r.top()),
        pos2(r.right() - s, r.bottom()),
        pos2(r.left(), r.bottom()),
    ]
}

/// A 0..1 wave with the given period, for the pulses (`ease-in-out`).
pub fn pulse(t: f64, period: f64) -> f32 {
    let phase = (t / period).fract() as f32;
    0.5 - 0.5 * (phase * std::f32::consts::TAU).cos()
}

/// Size of the badge (the mockup's 84 × 96 plus its tag plate).
pub const BADGE: Vec2 = Vec2::new(84.0, 110.0);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chamfer_cuts_two_corners() {
        let r = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(100.0, 50.0));
        let pts = chamfer(r, 14.0);
        assert_eq!(pts.len(), 6);
        assert_eq!(pts[0], pos2(14.0, 0.0));
        assert_eq!(pts[3], pos2(86.0, 50.0));
        // A tiny panel never folds over itself.
        let small = chamfer(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(10.0, 10.0)), 14.0);
        assert_eq!(small[0], pos2(5.0, 0.0));
    }

    #[test]
    fn hexagon_spans_its_box() {
        let r = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(84.0, 92.0));
        let h = hexagon(r);
        assert_eq!(h[0], pos2(42.0, 4.0));
        assert_eq!(h[3], pos2(42.0, 88.0));
    }

    #[test]
    fn pulse_runs_zero_to_one() {
        assert!(pulse(0.0, 1.6) < 0.01);
        assert!((pulse(0.8, 1.6) - 1.0).abs() < 0.01);
    }

    #[test]
    fn alpha_scales() {
        assert_eq!(alpha(CYAN, 0.5).a(), 128);
        assert_eq!(alpha(CYAN, 2.0).a(), 255);
    }
}
