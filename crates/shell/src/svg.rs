//! A small SVG path-data reader: turns the `d="…"` strings from the design
//! canvas (the tray icons, the mark, the wallpaper contours) into tiny-skia
//! paths, so the shell draws exactly the shapes that were designed.
//!
//! Supported commands: M L H V C S Q T A Z, absolute and relative. Arcs are
//! turned into cubic Béziers (at most 90° per piece).

use tiny_skia::{Path, PathBuilder, Transform};

/// Parse `d` and map every point through `t` (scale and offset).
pub fn path(d: &str, t: Transform) -> Option<Path> {
    let mut pb = PathBuilder::new();
    let mut nums = Tokens::new(d);
    let (mut cx, mut cy) = (0.0f32, 0.0f32); // current point
    let (mut sx, mut sy) = (0.0f32, 0.0f32); // subpath start
    let mut last_ctrl: Option<(f32, f32, char)> = None; // for S and T
    let mut cmd = ' ';
    while let Some(tok) = nums.next_token() {
        let c = match tok {
            Token::Cmd(c) => {
                cmd = c;
                if c == 'Z' || c == 'z' {
                    pb.close();
                    cx = sx;
                    cy = sy;
                    last_ctrl = None;
                    continue;
                }
                c
            }
            Token::Num(n) => {
                nums.push_back(n);
                // Implicit repeat: after M comes L.
                match cmd {
                    'M' => 'L',
                    'm' => 'l',
                    ' ' => return None,
                    c => c,
                }
            }
        };
        let rel = c.is_ascii_lowercase();
        let (ox, oy) = if rel { (cx, cy) } else { (0.0, 0.0) };
        match c.to_ascii_uppercase() {
            'M' => {
                let (x, y) = (nums.num()? + ox, nums.num()? + oy);
                pb.move_to(x, y);
                (cx, cy, sx, sy) = (x, y, x, y);
                last_ctrl = None;
                cmd = if rel { 'l' } else { 'L' };
            }
            'L' => {
                let (x, y) = (nums.num()? + ox, nums.num()? + oy);
                pb.line_to(x, y);
                (cx, cy) = (x, y);
                last_ctrl = None;
            }
            'H' => {
                let x = nums.num()? + ox;
                pb.line_to(x, cy);
                cx = x;
                last_ctrl = None;
            }
            'V' => {
                let y = nums.num()? + oy;
                pb.line_to(cx, y);
                cy = y;
                last_ctrl = None;
            }
            'C' => {
                let (x1, y1) = (nums.num()? + ox, nums.num()? + oy);
                let (x2, y2) = (nums.num()? + ox, nums.num()? + oy);
                let (x, y) = (nums.num()? + ox, nums.num()? + oy);
                pb.cubic_to(x1, y1, x2, y2, x, y);
                last_ctrl = Some((x2, y2, 'C'));
                (cx, cy) = (x, y);
            }
            'S' => {
                let (x1, y1) = match last_ctrl {
                    Some((px, py, 'C')) => (2.0 * cx - px, 2.0 * cy - py),
                    _ => (cx, cy),
                };
                let (x2, y2) = (nums.num()? + ox, nums.num()? + oy);
                let (x, y) = (nums.num()? + ox, nums.num()? + oy);
                pb.cubic_to(x1, y1, x2, y2, x, y);
                last_ctrl = Some((x2, y2, 'C'));
                (cx, cy) = (x, y);
            }
            'Q' => {
                let (x1, y1) = (nums.num()? + ox, nums.num()? + oy);
                let (x, y) = (nums.num()? + ox, nums.num()? + oy);
                pb.quad_to(x1, y1, x, y);
                last_ctrl = Some((x1, y1, 'Q'));
                (cx, cy) = (x, y);
            }
            'T' => {
                let (x1, y1) = match last_ctrl {
                    Some((px, py, 'Q')) => (2.0 * cx - px, 2.0 * cy - py),
                    _ => (cx, cy),
                };
                let (x, y) = (nums.num()? + ox, nums.num()? + oy);
                pb.quad_to(x1, y1, x, y);
                last_ctrl = Some((x1, y1, 'Q'));
                (cx, cy) = (x, y);
            }
            'A' => {
                let (rx, ry, rot) = (nums.num()?, nums.num()?, nums.num()?);
                let (large, sweep) = (nums.flag()?, nums.flag()?);
                let (x, y) = (nums.num()? + ox, nums.num()? + oy);
                arc(&mut pb, (cx, cy), rx, ry, rot, large, sweep, (x, y));
                (cx, cy) = (x, y);
                last_ctrl = None;
            }
            _ => return None,
        }
    }
    pb.finish()?.transform(t)
}

/// Endpoint arc → centre form (SVG spec F.6.5), then cubic pieces.
#[allow(clippy::too_many_arguments)]
fn arc(
    pb: &mut PathBuilder,
    (x1, y1): (f32, f32),
    rx: f32,
    ry: f32,
    rot_deg: f32,
    large: bool,
    sweep: bool,
    (x2, y2): (f32, f32),
) {
    if (x1 - x2).abs() < 1e-6 && (y1 - y2).abs() < 1e-6 {
        return;
    }
    let (mut rx, mut ry) = (rx.abs() as f64, ry.abs() as f64);
    if rx < 1e-9 || ry < 1e-9 {
        pb.line_to(x2, y2);
        return;
    }
    let phi = (rot_deg as f64).to_radians();
    let (sin, cos) = phi.sin_cos();
    let (x1, y1, x2, y2) = (x1 as f64, y1 as f64, x2 as f64, y2 as f64);
    let dx = (x1 - x2) / 2.0;
    let dy = (y1 - y2) / 2.0;
    let x1p = cos * dx + sin * dy;
    let y1p = -sin * dx + cos * dy;
    // Radii too small for the endpoints: scale them up (F.6.6).
    let lambda = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
    if lambda > 1.0 {
        rx *= lambda.sqrt();
        ry *= lambda.sqrt();
    }
    let num = rx * rx * ry * ry - rx * rx * y1p * y1p - ry * ry * x1p * x1p;
    let den = rx * rx * y1p * y1p + ry * ry * x1p * x1p;
    let mut k = (num / den).max(0.0).sqrt();
    if large == sweep {
        k = -k;
    }
    let cxp = k * rx * y1p / ry;
    let cyp = -k * ry * x1p / rx;
    let cx = cos * cxp - sin * cyp + (x1 + x2) / 2.0;
    let cy = sin * cxp + cos * cyp + (y1 + y2) / 2.0;
    let angle = |ux: f64, uy: f64, vx: f64, vy: f64| (ux * vy - uy * vx).atan2(ux * vx + uy * vy);
    let ux = (x1p - cxp) / rx;
    let uy = (y1p - cyp) / ry;
    let vx = (-x1p - cxp) / rx;
    let vy = (-y1p - cyp) / ry;
    let theta1 = angle(1.0, 0.0, ux, uy);
    let mut dtheta = angle(ux, uy, vx, vy);
    if !sweep && dtheta > 0.0 {
        dtheta -= std::f64::consts::TAU;
    } else if sweep && dtheta < 0.0 {
        dtheta += std::f64::consts::TAU;
    }
    let pieces = (dtheta.abs() / std::f64::consts::FRAC_PI_2).ceil().max(1.0) as usize;
    let step = dtheta / pieces as f64;
    let alpha = 4.0 / 3.0 * (step / 4.0).tan();
    let point = |t: f64| {
        let (s, c) = t.sin_cos();
        (
            cx + rx * c * cos - ry * s * sin,
            cy + rx * c * sin + ry * s * cos,
        )
    };
    let deriv = |t: f64| {
        let (s, c) = t.sin_cos();
        (-rx * s * cos - ry * c * sin, -rx * s * sin + ry * c * cos)
    };
    let mut t = theta1;
    for _ in 0..pieces {
        let t2 = t + step;
        let (p1, d1) = (point(t), deriv(t));
        let (p2, d2) = (point(t2), deriv(t2));
        pb.cubic_to(
            (p1.0 + alpha * d1.0) as f32,
            (p1.1 + alpha * d1.1) as f32,
            (p2.0 - alpha * d2.0) as f32,
            (p2.1 - alpha * d2.1) as f32,
            p2.0 as f32,
            p2.1 as f32,
        );
        t = t2;
    }
}

enum Token {
    Cmd(char),
    Num(f32),
}

struct Tokens<'a> {
    s: &'a [u8],
    i: usize,
    back: Option<f32>,
}

impl<'a> Tokens<'a> {
    fn new(d: &'a str) -> Self {
        Tokens {
            s: d.as_bytes(),
            i: 0,
            back: None,
        }
    }

    fn push_back(&mut self, n: f32) {
        self.back = Some(n);
    }

    fn skip_sep(&mut self) {
        while self.i < self.s.len() && matches!(self.s[self.i], b' ' | b',' | b'\n' | b'\t' | b'\r')
        {
            self.i += 1;
        }
    }

    fn next_token(&mut self) -> Option<Token> {
        if let Some(n) = self.back.take() {
            return Some(Token::Num(n));
        }
        self.skip_sep();
        let b = *self.s.get(self.i)?;
        if b.is_ascii_alphabetic() && b != b'e' && b != b'E' {
            self.i += 1;
            return Some(Token::Cmd(b as char));
        }
        self.read_num().map(Token::Num)
    }

    fn num(&mut self) -> Option<f32> {
        if let Some(n) = self.back.take() {
            return Some(n);
        }
        self.skip_sep();
        self.read_num()
    }

    /// Arc flags may be written with no separator ("a1 1 0 01 5 5").
    fn flag(&mut self) -> Option<bool> {
        self.skip_sep();
        let b = *self.s.get(self.i)?;
        self.i += 1;
        match b {
            b'0' => Some(false),
            b'1' => Some(true),
            _ => None,
        }
    }

    fn read_num(&mut self) -> Option<f32> {
        let start = self.i;
        let s = self.s;
        let mut i = self.i;
        if i < s.len() && (s[i] == b'-' || s[i] == b'+') {
            i += 1;
        }
        let mut dot = false;
        while i < s.len() && (s[i].is_ascii_digit() || (s[i] == b'.' && !dot)) {
            if s[i] == b'.' {
                dot = true;
            }
            i += 1;
        }
        if i < s.len() && (s[i] == b'e' || s[i] == b'E') {
            i += 1;
            if i < s.len() && (s[i] == b'-' || s[i] == b'+') {
                i += 1;
            }
            while i < s.len() && s[i].is_ascii_digit() {
                i += 1;
            }
        }
        if i == start {
            return None;
        }
        self.i = i;
        std::str::from_utf8(&s[start..i]).ok()?.parse().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_compact_numbers_and_relative_commands() {
        // "c.4-.3.9 0 .9.4": numbers glued by signs and dots.
        let p = path(
            "M2.6 7.6h2.8l4-3.4c.4-.3.9 0 .9.4v10.8z",
            Transform::identity(),
        )
        .unwrap();
        let b = p.bounds();
        // h2.8 -> x 5.4, l4-3.4 -> (9.4, 4.2), c ... .9.4 -> (10.3, 4.6),
        // v10.8 -> y 15.4.
        assert!((b.left() - 2.6).abs() < 0.01);
        assert!((b.right() - 10.3).abs() < 0.05);
        assert!((b.bottom() - 15.4).abs() < 0.05);
    }

    #[test]
    fn arc_reaches_its_end_point() {
        // The outer Wi-Fi arc: from (1.8, 7.6) to (18.2, 7.6), radius 11.6.
        let p = path(
            "M1.80 7.60A11.6 11.6 0 0 1 18.20 7.60",
            Transform::identity(),
        )
        .unwrap();
        // Tight bounds: the curve itself, not its control points (those sit
        // outside the circle).
        let b = p.compute_tight_bounds().unwrap();
        assert!((b.left() - 1.8).abs() < 0.01 && (b.right() - 18.2).abs() < 0.01);
        // It bulges up to the circle's top: centre y 15.8, so 15.8 - 11.6 = 4.2.
        assert!((b.top() - 4.2).abs() < 0.1, "top {}", b.top());
    }

    #[test]
    fn scales_with_the_transform() {
        let p = path("M0 0L10 10", Transform::from_scale(2.0, 2.0)).unwrap();
        assert_eq!(p.bounds().right(), 20.0);
    }
}
