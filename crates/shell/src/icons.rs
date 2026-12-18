//! The tray icons and the Alethic mark, drawn from the design canvas's SVG
//! paths (viewBox 20x20 unless noted): 1.7 strokes with round caps, the
//! inactive parts at 32% ink.

use crate::gfx::{self, with_alpha};
use crate::svg;
use tiny_skia::{Color, Pixmap, Transform};

/// Opacity of the parts that are "off" (weak Wi-Fi arcs, quiet speaker wave).
const DIM: f32 = 0.32;

/// The transform that draws a `view`-unit box at (x, y) with side `size`.
fn at(x: f32, y: f32, size: f32, view: f32) -> (Transform, f32) {
    let k = size / view;
    (Transform::from_row(k, 0.0, 0.0, k, x, y), k)
}

fn stroke(pm: &mut Pixmap, d: &str, t: Transform, k: f32, width: f32, color: Color) {
    if let Some(p) = svg::path(d, t) {
        gfx::stroke(pm, &p, width * k, color);
    }
}

fn fill(pm: &mut Pixmap, d: &str, t: Transform, color: Color) {
    if let Some(p) = svg::path(d, t) {
        gfx::fill(pm, &p, color);
    }
}

fn dot(pm: &mut Pixmap, t: Transform, cx: f32, cy: f32, r: f32, color: Color) {
    let (sx, tx, ty) = (t.sx, t.tx, t.ty);
    gfx::circle(pm, tx + cx * sx, ty + cy * sx, r * sx, color);
}

/// Wi-Fi: three arcs and a dot. `level` 0..=3 arcs lit; `off` dims all.
pub fn wifi(pm: &mut Pixmap, x: f32, y: f32, size: f32, level: usize, off: bool, ink: Color) {
    let (t, k) = at(x, y, size, 20.0);
    let arcs = [
        "M6.89 12.69A4.4 4.4 0 0 1 13.11 12.69",
        "M4.34 10.14A8.0 8.0 0 0 1 15.66 10.14",
        "M1.80 7.60A11.6 11.6 0 0 1 18.20 7.60",
    ];
    for (i, d) in arcs.iter().enumerate() {
        let lit = !off && i < level;
        stroke(
            pm,
            d,
            t,
            k,
            2.0,
            if lit { ink } else { with_alpha(ink, DIM) },
        );
    }
    let c = if off { with_alpha(ink, DIM) } else { ink };
    dot(pm, t, 10.0, 15.8, 1.5, c);
}

/// Volume: speaker and two waves; `level` 0..=1, muted shows a cross.
pub fn volume(pm: &mut Pixmap, x: f32, y: f32, size: f32, level: f32, muted: bool, ink: Color) {
    let (t, k) = at(x, y, size, 20.0);
    stroke(
        pm,
        "M2.6 7.6h2.8l4-3.4c.4-.3.9 0 .9.4v10.8c0 .5-.5.7-.9.4l-4-3.4H2.6c-.4 0-.7-.3-.7-.7V8.3c0-.4.3-.7.7-.7z",
        t,
        k,
        1.7,
        ink,
    );
    if muted || level <= 0.0 {
        stroke(pm, "M13.8 8l4 4M17.8 8l-4 4", t, k, 1.7, ink);
        return;
    }
    stroke(pm, "M13.10 7.41A3.6 3.6 0 0 1 13.10 12.59", t, k, 1.7, ink);
    let outer = if level > 0.5 {
        ink
    } else {
        with_alpha(ink, DIM)
    };
    stroke(
        pm,
        "M15.18 5.25A6.6 6.6 0 0 1 15.18 14.75",
        t,
        k,
        1.7,
        outer,
    );
}

/// The speaker alone with one wave or two: the ends of the sound slider.
pub fn speaker(pm: &mut Pixmap, x: f32, y: f32, size: f32, loud: bool, ink: Color) {
    volume(pm, x, y, size, if loud { 1.0 } else { 0.0 }, !loud, ink);
}

/// Battery (viewBox 27x16, drawn 25x15 at `w` wide): shell, nub, level.
/// `sheet` is the colour under the bolt's outline.
#[allow(clippy::too_many_arguments)]
pub fn battery(
    pm: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    pct: f32,
    charging: bool,
    ink: Color,
    low: Color,
    sheet: Color,
) {
    let (t, k) = at(x, y, w, 27.0);
    let shell = with_alpha(ink, 0.55);
    stroke(
        pm,
        "M4.6 2.2h15.0a3.4 3.4 0 0 1 3.4 3.4v4.8a3.4 3.4 0 0 1 -3.4 3.4h-15.0a3.4 3.4 0 0 1 -3.4 -3.4v-4.8a3.4 3.4 0 0 1 3.4 -3.4z",
        t,
        k,
        1.3,
        shell,
    );
    stroke(pm, "M24.6 6.2v3.6", t, k, 1.6, shell);
    let p = pct.clamp(0.0, 1.0);
    let lw = 13.6 * p + 0.0;
    if lw > 0.2 {
        let c = if p <= 0.15 && !charging { low } else { ink };
        let (sx, tx, ty) = (t.sx, t.tx, t.ty);
        gfx::rounded(
            pm,
            tx + 3.7 * sx,
            ty + 4.7 * sx,
            lw * sx,
            6.6 * sx,
            1.7 * sx,
            with_alpha(c, 0.9),
        );
    }
    if charging {
        let bolt = "M13.4 1.6 8.6 8.4h3.4l-1.2 6 5-7h-3.5z";
        stroke(pm, bolt, t, k, 1.3, sheet);
        fill(pm, bolt, t, ink);
    }
}

pub fn moon(pm: &mut Pixmap, x: f32, y: f32, size: f32, ink: Color) {
    let (t, k) = at(x, y, size, 20.0);
    stroke(
        pm,
        "M16.4 12.4A6.9 6.9 0 0 1 7.6 3.6a6.9 6.9 0 1 0 8.8 8.8z",
        t,
        k,
        1.7,
        ink,
    );
}

pub fn sun(pm: &mut Pixmap, x: f32, y: f32, size: f32, ink: Color) {
    let (t, k) = at(x, y, size, 20.0);
    stroke(
        pm,
        "M13.4 10a3.4 3.4 0 1 1 -6.8 0a3.4 3.4 0 1 1 6.8 0z",
        t,
        k,
        1.7,
        ink,
    );
    stroke(
        pm,
        "M16.10 10.00L17.90 10.00M14.31 14.31L15.59 15.59M10.00 16.10L10.00 17.90M5.69 14.31L4.41 15.59M3.90 10.00L2.10 10.00M5.69 5.69L4.41 4.41M10.00 3.90L10.00 2.10M14.31 5.69L15.59 4.41",
        t,
        k,
        1.7,
        ink,
    );
}

pub fn check(pm: &mut Pixmap, x: f32, y: f32, size: f32, ink: Color) {
    let (t, k) = at(x, y, size, 20.0);
    stroke(
        pm,
        "M4.4 10.4c1.4 1.4 2.6 2.8 4 4.2 2.4-3.2 4.8-6.4 7.4-9.6",
        t,
        k,
        1.6,
        ink,
    );
}

pub fn lock(pm: &mut Pixmap, x: f32, y: f32, size: f32, ink: Color) {
    let (t, k) = at(x, y, size, 20.0);
    stroke(
        pm,
        "M6.2 9.2c2.6-.1 5.2.1 7.8-.1.1 2.2-.1 4.6.1 6.8-2.6.1-5.3-.1-7.9.1-.1-2.3.1-4.6 0-6.8",
        t,
        k,
        1.6,
        ink,
    );
    stroke(
        pm,
        "M7.6 9.1c-.1-1.6 0-3.6 2.4-3.7 2.4 0 2.6 2 2.4 3.7",
        t,
        k,
        1.6,
        ink,
    );
}

/// A chevron for the calendar's month buttons; `left` points left.
pub fn chevron(pm: &mut Pixmap, x: f32, y: f32, size: f32, left: bool, ink: Color) {
    let (t, k) = at(x, y, size, 20.0);
    let d = if left {
        "M12 5l-5 5 5 5"
    } else {
        "M8 5l5 5-5 5"
    };
    stroke(pm, d, t, k, 1.7, ink);
}

/// The Alethic mark: the hand-drawn "a" and its signal dot, from the
/// canvas's 120-unit drawing, cropped to the ink (x 22..102, y 18..98) so
/// it fills `size`. The pen is 7.5% of `size` (2.25 px at 30 px), the
/// weight the mark has in the bar. `alpha` dims it (AI not connected).
pub fn mark(pm: &mut Pixmap, x: f32, y: f32, size: f32, ink: Color, signal: Color, alpha: f32) {
    let k = size / 80.0;
    let t = Transform::from_row(k, 0.0, 0.0, k, x - 22.0 * k, y - 18.0 * k);
    if let Some(p) = svg::path(
        "M80 40C68 26 36 28 32 54C28 82 58 92 72 70M76 36C74 58 76 82 88 92",
        t,
    ) {
        gfx::stroke(pm, &p, (size * 0.075).max(1.4), with_alpha(ink, alpha));
    }
    gfx::circle(
        pm,
        t.tx + 92.0 * k,
        t.ty + 30.0 * k,
        (size * 0.085).max(1.8),
        with_alpha(signal, alpha),
    );
}

/// Window-light glyphs are drawn by labwc from its theme SVGs, not here.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_draw_ink() {
        let mut pm = Pixmap::new(40, 40).unwrap();
        let ink = Color::from_rgba8(20, 20, 20, 255);
        wifi(&mut pm, 0.0, 0.0, 18.0, 3, false, ink);
        volume(&mut pm, 20.0, 0.0, 18.0, 0.6, false, ink);
        battery(&mut pm, 0.0, 20.0, 25.0, 0.82, true, ink, ink, Color::WHITE);
        mark(&mut pm, 20.0, 20.0, 18.0, ink, ink, 1.0);
        let inked = pm.pixels().iter().filter(|p| p.alpha() > 0).count();
        assert!(inked > 150, "inked {inked}");
    }
}
