//! Drawing helpers on tiny-skia: theme colours, rounded panels with a soft
//! shadow, the static pastel backdrop, and conversion to wl_shm pixels.

use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Transform};

/// The design's colour tokens (direction B, "warm paper"), day and night.
/// The older names (`panel`, `text`, `accent`…) stay as aliases so every
/// drawing function reads the same tokens.
#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub dark: bool,
    // Design tokens.
    pub paper: Color,
    pub hover: Color,
    pub ink: Color,
    pub ink2: Color,
    pub ink3: Color,
    pub signal: Color,
    pub on_signal: Color,
    pub kw: Color,
    pub str_: Color,
    pub raised: Color,
    pub wall: Color,
    // Aliases used across the shell.
    /// The raised colour (text on dark buttons).
    pub panel_solid: Color,
    pub chip: Color,
    pub text: Color,
    pub text_dim: Color,
    pub accent: Color,
    pub ok: Color,
    pub warn: Color,
    pub bad: Color,
    pub shadow: Color,
    pub field: Color,
}

fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
    Color::from_rgba8(r, g, b, a)
}

/// `0xRRGGBB` as an opaque colour.
pub fn hex(v: u32) -> Color {
    rgba((v >> 16) as u8, (v >> 8) as u8, v as u8, 255)
}

impl Theme {
    #[allow(clippy::too_many_arguments)]
    fn from_tokens(
        dark: bool,
        [paper, _side, _sheet, hover, ink, ink2, ink3, signal, kw, str_, raised, field, wall, _rule]: [u32; 14],
        shadow: Color,
    ) -> Theme {
        Theme {
            dark,
            paper: hex(paper),
            hover: hex(hover),
            ink: hex(ink),
            ink2: hex(ink2),
            ink3: hex(ink3),
            signal: hex(signal),
            on_signal: hex(0xFFFFFF),
            kw: hex(kw),
            str_: hex(str_),
            raised: hex(raised),
            wall: hex(wall),
            panel_solid: hex(raised),
            chip: hex(hover),
            text: hex(ink),
            text_dim: hex(ink2),
            accent: hex(signal),
            ok: hex(str_),
            warn: hex(kw),
            bad: hex(signal),
            shadow,
            field: hex(field),
        }
    }

    pub fn light() -> Theme {
        Theme::from_tokens(
            false,
            [
                0xF4F1EA, 0xECE8DE, 0xFBFAF6, 0xE4DFD3, 0x1C1B18, 0x55524B, 0x625E55, 0xD9480F,
                0x8A3A12, 0x3F6212, 0xFBFAF6, 0xE4DFD3, 0xE2DCCF, 0xDDD8CC,
            ],
            rgba(28, 27, 24, 255),
        )
    }

    pub fn dark() -> Theme {
        Theme::from_tokens(
            true,
            [
                0x181715, 0x1F1E1B, 0x22211E, 0x2C2A26, 0xECE8DE, 0xBDB8AC, 0xA29D91, 0xF26A2E,
                0xE8A274, 0xA8C878, 0x2A2925, 0x34322D, 0x24221F, 0x34322D,
            ],
            rgba(0, 0, 0, 255),
        )
    }
}

pub fn paint(color: Color) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(color);
    p.anti_alias = true;
    p
}

pub fn with_alpha(c: Color, a: f32) -> Color {
    let mut c = c;
    c.set_alpha((c.alpha() * a).clamp(0.0, 1.0));
    c
}

/// Fill a rounded rectangle.
pub fn rounded(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: f32, color: Color) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let r = r.min(w / 2.0).min(h / 2.0);
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.quad_to(x + w, y, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.quad_to(x + w, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.quad_to(x, y + h, x, y + h - r);
    pb.line_to(x, y + r);
    pb.quad_to(x, y, x + r, y);
    pb.close();
    if let Some(path) = pb.finish() {
        pixmap.fill_path(
            &path,
            &paint(color),
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

/// A soft drop shadow under a rounded rectangle, like CSS
/// `box-shadow: 0 dy blur rgba(.., alpha)`: `layers` copies of the rect,
/// grown from -blur/2 to +blur/2, each with alpha/layers, so the edge
/// fades linearly over `blur` pixels (a box-blur of the rect).
#[allow(clippy::too_many_arguments)]
pub fn shadow(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    color: Color,
    dy: f32,
    blur: f32,
    alpha: f32,
) {
    let layers = 10;
    // Composite alpha of n layers of a: 1-(1-a)^n = alpha.
    let a = 1.0 - (1.0 - alpha).powf(1.0 / layers as f32);
    for k in 0..layers {
        let d = blur * ((k as f32 + 0.5) / layers as f32 - 0.5);
        rounded(
            pixmap,
            x - d,
            y + dy - d,
            w + 2.0 * d,
            h + 2.0 * d,
            (r + d).max(0.0),
            with_alpha(color, a),
        );
    }
}

/// The design's `lift`: the shadow of raised surfaces (bar, sheet, menus).
pub fn lift(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: f32, theme: &Theme) {
    if theme.dark {
        shadow(pixmap, x, y, w, h, r, theme.shadow, 14.0, 36.0, 0.45);
    } else {
        shadow(pixmap, x, y, w, h, r, theme.shadow, 1.0, 2.0, 0.06);
        shadow(pixmap, x, y, w, h, r, theme.shadow, 14.0, 36.0, 0.12);
    }
}

/// The smaller `lift-s` (the AI pill).
pub fn lift_s(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: f32, theme: &Theme) {
    let a = if theme.dark { 0.35 } else { 0.08 };
    shadow(pixmap, x, y, w, h, r, theme.shadow, 6.0, 16.0, a);
}

/// Stroke a path with round caps and joins.
pub fn stroke(pixmap: &mut Pixmap, path: &tiny_skia::Path, width: f32, color: Color) {
    let s = tiny_skia::Stroke {
        width,
        line_cap: tiny_skia::LineCap::Round,
        line_join: tiny_skia::LineJoin::Round,
        ..Default::default()
    };
    pixmap.stroke_path(path, &paint(color), &s, Transform::identity(), None);
}

pub fn fill(pixmap: &mut Pixmap, path: &tiny_skia::Path, color: Color) {
    pixmap.fill_path(
        path,
        &paint(color),
        FillRule::Winding,
        Transform::identity(),
        None,
    );
}

pub fn circle(pixmap: &mut Pixmap, cx: f32, cy: f32, r: f32, color: Color) {
    if let Some(path) = PathBuilder::from_circle(cx, cy, r) {
        pixmap.fill_path(
            &path,
            &paint(color),
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

/// A thin check mark (finished plan step), centred on (cx, cy).
pub fn tick(pixmap: &mut Pixmap, cx: f32, cy: f32, color: Color) {
    let mut pb = PathBuilder::new();
    pb.move_to(cx - 4.5, cy + 0.5);
    pb.line_to(cx - 1.5, cy + 3.5);
    pb.line_to(cx + 4.5, cy - 3.5);
    if let Some(path) = pb.finish() {
        let stroke = tiny_skia::Stroke {
            width: 1.4,
            line_cap: tiny_skia::LineCap::Round,
            line_join: tiny_skia::LineJoin::Round,
            ..Default::default()
        };
        pixmap.stroke_path(&path, &paint(color), &stroke, Transform::identity(), None);
    }
}

/// The desktop backdrop: warm paper with faint contour lines (the design's
/// wallpaper, drawn from its 1280x800 SVG and stretched to the screen).
/// Computed once per size and theme.
pub fn backdrop(width: u32, height: u32, dark: bool) -> Option<Pixmap> {
    let th = if dark { Theme::dark() } else { Theme::light() };
    let mut pixmap = Pixmap::new(width.max(1), height.max(1))?;
    pixmap.fill(th.paper);
    let t = Transform::from_scale(width as f32 / 1280.0, height as f32 / 800.0);
    // Stroke width scales with the shorter side, like the SVG.
    let sw = 1.8 * (width as f32 / 1280.0).min(height as f32 / 800.0);
    for d in include_str!("wall.txt").lines() {
        if let Some(path) = crate::svg::path(d, t) {
            stroke(&mut pixmap, &path, sw, th.wall);
        }
    }
    Some(pixmap)
}

/// Copy a premultiplied RGBA pixmap into an ARGB8888 (little-endian BGRA)
/// wl_shm buffer.
pub fn to_argb(pixmap: &Pixmap, out: &mut [u8]) {
    for (src, dst) in pixmap.data().chunks_exact(4).zip(out.chunks_exact_mut(4)) {
        dst[0] = src[2];
        dst[1] = src[1];
        dst[2] = src[0];
        dst[3] = src[3];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backdrop_is_not_flat() {
        // Paper with the contour lines drawn over it.
        let p = backdrop(320, 200, false).unwrap();
        let first = p.pixels()[0];
        assert!(p.pixels().iter().any(|px| *px != first));
        assert!(p.pixels().iter().all(|px| px.alpha() == 255));
    }

    #[test]
    fn argb_conversion_swaps_red_and_blue() {
        let mut p = Pixmap::new(1, 1).unwrap();
        p.fill(Color::from_rgba8(10, 20, 30, 255));
        let mut out = [0u8; 4];
        to_argb(&p, &mut out);
        assert_eq!(out, [30, 20, 10, 255]);
    }

    #[test]
    fn raised_surface_draws() {
        let mut p = Pixmap::new(100, 100).unwrap();
        let th = Theme::light();
        lift(&mut p, 10.0, 10.0, 80.0, 60.0, 16.0, &th);
        rounded(&mut p, 10.0, 10.0, 80.0, 60.0, 16.0, th.raised);
        assert!(p.pixel(50, 40).unwrap().alpha() > 200);
    }
}
