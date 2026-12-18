//! Direction B: the bottom bar with its tray, the AI pill in the top-right
//! corner, and the cards that open from them (the Ask sheet and the tray
//! menus). Pure drawing, like `ui`: every function returns a pixmap and the
//! clickable areas, in the coordinates of the surface it is drawn for.
//!
//! ```text
//!   bar surface 928 x 100            the bar 880 x 56 sits at (24, 24):
//!   ┌──────────────────────────┐     24 px of room for its shadow on the
//!   │  ┌────────────────────┐  │     sides and top, 20 below it, which is
//!   │  │ mark  Ask… │ tray  │  │     the bar's gap to the screen edge.
//!   │  └────────────────────┘  │
//!   └──────────────────────────┘
//! ```

use crate::gfx::{self, Theme};
use crate::icons;
use crate::text::{Text, TextStyle};
use crate::ui::{self, Area, Hit, Link, Panel, Ui};
use tiny_skia::{Color, FillRule, Mask, PathBuilder, Pixmap, PixmapPaint, Transform};

/// The bar's surface and where the bar sits in it.
pub const BAR_SURFACE: (u32, u32) = (928, 100);
pub const BAR_X: f32 = 24.0;
pub const BAR_Y: f32 = 24.0;
pub const BAR_W: f32 = 880.0;
pub const BAR_H: f32 = 56.0;
/// Screen space the bar keeps free of windows: 56 + 20.
pub const BAR_ZONE: i32 = 76;

/// A card's surface is the card plus room for its shadow: 20 on the sides
/// and top, 34 below (the shadow falls 14 down).
pub const PAD_SIDE: f32 = 20.0;
pub const PAD_TOP: f32 = 20.0;
pub const PAD_BOTTOM: f32 = 34.0;
/// Distance from the screen's bottom edge to a card surface: the card's
/// bottom is 12 above the bar (76 + 12 = 88 = 54 + 34).
pub const CARD_MARGIN_BOTTOM: i32 = 54;
/// The AI menu hangs 8 below the pill: card top 64 = 44 + 20.
pub const AI_MENU_MARGIN_TOP: i32 = 44;
/// A tray menu stays this far from the screen's sides.
pub const EDGE: f32 = 20.0;

pub const SHEET_W: f32 = 880.0;
pub const SHEET_MAX_H: f32 = 520.0;

/// The pill's surface pads: left 12 (shadow), top 16 (the pill's margin),
/// right 20 (its margin), bottom 16 (shadow).
pub const PILL_PAD: (f32, f32, f32, f32) = (12.0, 16.0, 20.0, 16.0);
pub const PILL_H: f32 = 40.0;

const GLYPH: f32 = 18.0;
const ITEM: f32 = 32.0;

/// Width of the card a panel opens (the sheet or a menu).
pub fn card_width(panel: Panel) -> f32 {
    match panel {
        Panel::Ask | Panel::Setup => SHEET_W,
        Panel::Wifi => 360.0,
        Panel::Sound | Panel::Calendar => 320.0,
        Panel::Battery | Panel::Theme => 300.0,
        Panel::Ai => 340.0,
        Panel::Hidden => 0.0,
    }
}

fn line_h(style: TextStyle) -> f32 {
    (style.size * 1.3).ceil()
}

/// Draw `s` centred vertically on `cy`.
#[allow(clippy::too_many_arguments)]
fn text_mid(
    text: &mut Text,
    pm: &mut Pixmap,
    s: &str,
    x: f32,
    cy: f32,
    style: TextStyle,
    color: Color,
) {
    text.draw(pm, s, x, cy - line_h(style) / 2.0, style, color, None);
}

/// Draw `s` right-aligned to `right`, centred on `cy`. Returns its width.
#[allow(clippy::too_many_arguments)]
fn text_right(
    text: &mut Text,
    pm: &mut Pixmap,
    s: &str,
    right: f32,
    cy: f32,
    style: TextStyle,
    color: Color,
) -> f32 {
    let w = text.measure(s, style, None).0;
    text_mid(text, pm, s, right - w, cy, style, color);
    w
}

/// A key hint: "alt space" in mono 11 on a `field` chip.
fn kbd(text: &mut Text, pm: &mut Pixmap, s: &str, right: f32, cy: f32, th: &Theme) -> f32 {
    let st = TextStyle::mono(11.0);
    let w = text.measure(s, st, None).0 + 12.0;
    gfx::rounded(pm, right - w, cy - 10.0, w, 20.0, 6.0, th.field);
    text_mid(text, pm, s, right - w + 6.0, cy, st, th.ink2);
    w
}

// ---------------------------------------------------------------------------
// Clock and calendar arithmetic (UTC: the OS clock has no time zone yet)
// ---------------------------------------------------------------------------

/// Days since 1970-01-01 to (year, month 1..=12, day 1..=31).
pub fn civil(days: i64) -> (i64, u32, u32) {
    // Howard Hinnant's algorithm, as in ui::clock_strings.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

/// (year, month, day) to days since 1970-01-01.
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Monday = 0 … Sunday = 6. 1970-01-01 was a Thursday.
pub fn weekday(days: i64) -> usize {
    (days + 3).rem_euclid(7) as usize
}

const WEEKDAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// The tray clock: "Fri 18 Dec  09:41" (two spaces before the time).
pub fn clock_label(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let secs = unix_secs % 86_400;
    let (_, m, d) = civil(days);
    format!(
        "{} {} {}  {:02}:{:02}",
        &WEEKDAYS[weekday(days)][..3],
        d,
        &MONTHS[(m - 1) as usize][..3],
        secs / 3600,
        (secs % 3600) / 60
    )
}

/// The calendar's heading: "Friday, 18 December".
pub fn long_date(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let (_, m, d) = civil(days);
    format!(
        "{}, {} {}",
        WEEKDAYS[weekday(days)],
        d,
        MONTHS[(m - 1) as usize]
    )
}

/// The month `offset` months from today's: (year, month).
pub fn month_at(unix_secs: u64, offset: i32) -> (i64, u32) {
    let (y, m, _) = civil((unix_secs / 86_400) as i64);
    let n = y * 12 + i64::from(m) - 1 + i64::from(offset);
    (n.div_euclid(12), (n.rem_euclid(12) + 1) as u32)
}

/// The calendar grid: 6 weeks from the Monday on or before the 1st, as
/// (day of month, in this month, is today).
pub fn month_grid(year: i64, month: u32, today: i64) -> Vec<(u32, bool, bool)> {
    let first = days_from_civil(year, month, 1);
    let start = first - weekday(first) as i64;
    let weeks = {
        let (ny, nm) = if month == 12 {
            (year + 1, 1)
        } else {
            (year, month + 1)
        };
        let len = days_from_civil(ny, nm, 1) - first;
        ((weekday(first) as i64 + len + 6) / 7) as usize
    };
    (0..weeks * 7)
        .map(|i| {
            let d = start + i as i64;
            let (_, m, day) = civil(d);
            (day, m == month, d == today)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// The bar
// ---------------------------------------------------------------------------

/// The tray items from right to left: (hit, x, width) in bar-surface
/// coordinates.
fn tray_layout(ui: &Ui, text: &mut Text, unix_secs: u64) -> Vec<(Hit, f32, f32)> {
    let mut right = BAR_X + BAR_W - 12.0;
    let mut items = Vec::new();
    let mut push = |hit: Hit, w: f32, right: &mut f32| {
        *right -= w;
        items.push((hit, *right, w));
        *right -= 2.0;
    };
    let clock = text
        .measure(&clock_label(unix_secs), TextStyle::sans(13.5), None)
        .0
        + 20.0;
    push(Hit::Clock, clock, &mut right);
    push(Hit::Theme, ITEM, &mut right);
    if let Some(b) = ui.sys.battery {
        let pct = format!("{}%", (b.level * 100.0).round() as u32);
        let w = 8.0 + 25.0 + 6.0 + text.measure(&pct, TextStyle::sans(13.5), None).0 + 8.0;
        push(Hit::Battery, w, &mut right);
    }
    // Like the battery, Wi-Fi only shows when the machine has an adapter.
    if ui.wifi.state.adapter {
        push(Hit::Wifi, ITEM, &mut right);
    }
    push(Hit::Volume, ITEM, &mut right);
    items
}

/// The bottom bar: the mark, the Ask field (or the running task), and the
/// tray. Returns the pixmap and its areas.
pub fn draw_bar(ui: &Ui, text: &mut Text, unix_secs: u64) -> (Pixmap, Vec<Area>) {
    let th = ui.theme();
    let Some(mut pm) = Pixmap::new(BAR_SURFACE.0, BAR_SURFACE.1) else {
        return (ui::unreachable_pixmap(), Vec::new());
    };
    let mut areas = Vec::new();
    let (x, y, w, h) = (BAR_X, BAR_Y, BAR_W, BAR_H);
    let cy = y + h / 2.0;
    gfx::lift(&mut pm, x, y, w, h, h / 2.0, &th);
    gfx::rounded(&mut pm, x, y, w, h, h / 2.0, th.raised);

    // Tray first: the Ask field takes what is left.
    let tray = tray_layout(ui, text, unix_secs);
    let open = ui.panel.tray_hit();
    let body = TextStyle::sans(13.5);
    for &(hit, ix, iw) in &tray {
        let iy = cy - ITEM / 2.0;
        if open == Some(hit) {
            gfx::rounded(&mut pm, ix, iy, iw, ITEM, 8.0, th.hover);
        }
        let gx = ix + (iw - GLYPH) / 2.0;
        let gy = cy - GLYPH / 2.0;
        match hit {
            Hit::Clock => {
                text_mid(
                    text,
                    &mut pm,
                    &clock_label(unix_secs),
                    ix + 10.0,
                    cy,
                    body,
                    th.ink,
                );
            }
            Hit::Theme => {
                if ui.dark {
                    icons::sun(&mut pm, gx, gy, GLYPH, th.ink);
                } else {
                    icons::moon(&mut pm, gx, gy, GLYPH, th.ink);
                }
            }
            Hit::Battery => {
                if let Some(b) = ui.sys.battery {
                    icons::battery(
                        &mut pm,
                        ix + 8.0,
                        cy - 7.5,
                        25.0,
                        b.level,
                        b.charging,
                        th.ink,
                        th.signal,
                        th.raised,
                    );
                    let pct = format!("{}%", (b.level * 100.0).round() as u32);
                    text_mid(text, &mut pm, &pct, ix + 8.0 + 25.0 + 6.0, cy, body, th.ink);
                }
            }
            Hit::Wifi => {
                let st = &ui.wifi.state;
                let level = st.connected().map(|n| n.bars().clamp(1, 3)).unwrap_or(0);
                icons::wifi(&mut pm, gx, gy, GLYPH, level, !st.adapter, th.ink);
            }
            Hit::Volume => match ui.sys.sound {
                Some(s) => icons::volume(&mut pm, gx, gy, GLYPH, s.level, s.muted, th.ink),
                None => icons::volume(
                    &mut pm,
                    gx,
                    gy,
                    GLYPH,
                    0.0,
                    true,
                    gfx::with_alpha(th.ink, 0.32),
                ),
            },
            _ => {}
        }
        areas.push(Area {
            x: ix,
            y: iy,
            w: iw,
            h: ITEM,
            hit,
        });
    }
    let tray_left = tray.last().map(|t| t.1).unwrap_or(x + w);
    // The divider between the Ask field and the tray.
    gfx::rounded(
        &mut pm,
        tray_left - 9.0,
        cy - 12.0,
        1.0,
        24.0,
        0.5,
        th.field,
    );

    // The mark, then the Ask field.
    let alpha = match ui.link {
        Link::Online { ai: Some(true) } => 1.0,
        _ => 0.45,
    };
    icons::mark(&mut pm, x + 14.0, cy - 15.0, 30.0, th.ink, th.signal, alpha);
    let ax = x + 14.0 + 30.0 + 12.0;
    let ar = tray_left - 22.0;
    areas.insert(
        0,
        Area {
            x,
            y,
            w: ar - x,
            h,
            hit: Hit::Ask,
        },
    );
    let field = TextStyle::sans(15.0);
    let typing = ui.panel == Panel::Ask && !ui.working();
    if typing {
        let k = kbd(text, &mut pm, "enter", ar, cy, &th);
        let room = ar - k - 16.0 - ax;
        let shown = clip_to(text, &ui.input, field, room);
        let tw = if shown.is_empty() {
            text_mid(
                text,
                &mut pm,
                "Ask anything, or open an app",
                ax,
                cy,
                field,
                th.ink3,
            );
            0.0
        } else {
            text_mid(text, &mut pm, &shown, ax, cy, field, th.ink);
            text.measure(&shown, field, None).0
        };
        gfx::rounded(
            &mut pm,
            ax + tw + 1.0,
            cy - 10.0,
            1.5,
            20.0,
            0.75,
            th.signal,
        );
    } else if ui.working() {
        if ui.panel == Panel::Ask {
            // The sheet shows the work; the bar keeps the request and Stop.
            let st = TextStyle::sans(13.0);
            let label = "Stop";
            let k = "alt c";
            let kw = text.measure(k, TextStyle::mono(11.0), None).0 + 12.0;
            let lw = text.measure(label, st, None).0;
            let bw = 12.0 + lw + 8.0 + kw + 6.0;
            let bx = ar - bw;
            gfx::rounded(&mut pm, bx, cy - 16.0, bw, 32.0, 16.0, th.hover);
            text_mid(text, &mut pm, label, bx + 12.0, cy, st, th.ink);
            kbd(text, &mut pm, k, ar - 6.0, cy, &th);
            areas.push(Area {
                x: bx,
                y: cy - 16.0,
                w: bw,
                h: 32.0,
                hit: Hit::Stop,
            });
            let shown = clip_to(text, &ui.request, field, bx - 16.0 - ax);
            text_mid(text, &mut pm, &shown, ax, cy, field, th.ink);
        } else {
            // Working in the background: what it does now and how far.
            let pw = 180.0;
            let px = ar - pw;
            gfx::rounded(&mut pm, px, cy - 1.5, pw, 3.0, 1.5, th.hover);
            let frac = ui.progress().unwrap_or(0.0).clamp(0.0, 1.0);
            if frac > 0.0 {
                gfx::rounded(&mut pm, px, cy - 1.5, pw * frac, 3.0, 1.5, th.ink);
            }
            gfx::circle(&mut pm, ax + 4.0, cy, 4.0, th.signal);
            let act = ui.activity().unwrap_or_default();
            let st = TextStyle::sans(14.0);
            let shown = clip_to(text, &act, st, px - 16.0 - ax - 14.0);
            text_mid(text, &mut pm, &shown, ax + 14.0, cy, st, th.ink2);
        }
    } else if let Some(p) = &ui.install {
        gfx::circle(&mut pm, ax + 4.0, cy, 4.0, th.signal);
        text_mid(
            text,
            &mut pm,
            &ui::install_chip(p),
            ax + 14.0,
            cy,
            TextStyle::sans(14.0),
            th.ink,
        );
    } else {
        kbd(text, &mut pm, "alt space", ar, cy, &th);
        text_mid(
            text,
            &mut pm,
            "Ask anything, or open an app",
            ax,
            cy,
            field,
            th.ink3,
        );
    }
    (pm, areas)
}

/// The end of `s` that fits in `room` px (typing scrolls left), or the
/// start of it with an ellipsis for other text.
fn clip_to(text: &mut Text, s: &str, style: TextStyle, room: f32) -> String {
    if room <= 0.0 {
        return String::new();
    }
    if text.measure(s, style, None).0 <= room {
        return s.to_string();
    }
    let chars: Vec<char> = s.chars().collect();
    let (mut lo, mut hi) = (0, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let t: String = chars[..mid].iter().collect::<String>() + "…";
        if text.measure(&t, style, None).0 <= room {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    chars[..lo].iter().collect::<String>() + "…"
}

/// The tray item's centre, in bar-surface x, for placing its menu.
pub fn tray_centre(areas: &[Area], hit: Hit) -> Option<f32> {
    areas.iter().find(|a| a.hit == hit).map(|a| a.x + a.w / 2.0)
}

// ---------------------------------------------------------------------------
// The AI pill
// ---------------------------------------------------------------------------

/// What the pill says: (name, state word, colour of the name).
fn pill_words(ui: &Ui, th: &Theme) -> (String, String, Color) {
    match ui.link {
        Link::Offline => ("Alethic AI".into(), "starting".into(), th.ink),
        Link::Online { ai: Some(false) } => ("AI not connected".into(), String::new(), th.kw),
        Link::Online { .. } => (
            ui.model_label(),
            if ui.working() { "working" } else { "ready" }.into(),
            th.ink,
        ),
    }
}

/// The AI pill and its surface: (pixmap, areas). The surface is the pill
/// plus `PILL_PAD`.
pub fn draw_pill(ui: &Ui, text: &mut Text) -> (Pixmap, Vec<Area>) {
    let th = ui.theme();
    let st = TextStyle::sans(13.5);
    let (name, state, name_c) = pill_words(ui, &th);
    let nw = text.measure(&name, st, None).0;
    let sw = if state.is_empty() {
        0.0
    } else {
        5.0 + text.measure(&state, st, None).0
    };
    let dot = ui.working() && !state.is_empty();
    let w = (8.0 + 24.0 + 8.0 + nw + sw + if dot { 14.0 } else { 0.0 } + 14.0).ceil();
    let (l, t, r, b) = PILL_PAD;
    let Some(mut pm) = Pixmap::new((l + w + r) as u32, (t + PILL_H + b) as u32) else {
        return (ui::unreachable_pixmap(), Vec::new());
    };
    let cy = t + PILL_H / 2.0;
    gfx::lift_s(&mut pm, l, t, w, PILL_H, PILL_H / 2.0, &th);
    let fill = if ui.panel == Panel::Ai {
        th.hover
    } else {
        th.raised
    };
    gfx::rounded(&mut pm, l, t, w, PILL_H, PILL_H / 2.0, fill);
    let alpha = if name_c == th.kw { 0.45 } else { 1.0 };
    icons::mark(&mut pm, l + 8.0, cy - 12.0, 24.0, th.ink, th.signal, alpha);
    let tx = l + 8.0 + 24.0 + 8.0;
    text_mid(text, &mut pm, &name, tx, cy, st, name_c);
    if !state.is_empty() {
        text_mid(text, &mut pm, &state, tx + nw + 5.0, cy, st, th.ink2);
    }
    if dot {
        gfx::circle(&mut pm, tx + nw + sw + 10.0, cy, 4.0, th.signal);
    }
    let areas = vec![Area {
        x: l,
        y: t,
        w,
        h: PILL_H,
        hit: Hit::AiStatus,
    }];
    (pm, areas)
}

// ---------------------------------------------------------------------------
// Cards: the sheet and the menus
// ---------------------------------------------------------------------------

/// The card's shadow and fill, and the mask that clips content to it, kept
/// while the size and theme stay the same (typing only changes content).
#[derive(Default)]
pub struct CardCache {
    key: Option<(u32, u32, bool)>,
    bg: Option<Pixmap>,
    mask: Option<Mask>,
    scratch: Option<Pixmap>,
}

/// Draw the open panel's card: (surface pixmap, areas in surface
/// coordinates). The surface is the card plus the pads.
pub fn draw_card(
    ui: &Ui,
    text: &mut Text,
    unix_secs: u64,
    cache: &mut CardCache,
) -> (Pixmap, Vec<Area>) {
    let th = ui.theme();
    let cw = card_width(ui.panel).max(1.0);
    // Content goes on an opaque scratch card first; its height sets the
    // card's.
    let max_h = SHEET_MAX_H as u32;
    let scratch_ok = cache
        .scratch
        .as_ref()
        .is_some_and(|s| s.width() == cw as u32 && s.height() == max_h);
    if !scratch_ok {
        cache.scratch = Pixmap::new(cw as u32, max_h);
    }
    let Some(scratch) = cache.scratch.as_mut() else {
        return (ui::unreachable_pixmap(), Vec::new());
    };
    scratch.fill(th.raised);
    let mut areas = Vec::new();
    let h = match ui.panel {
        Panel::Ask => {
            ui::draw_ask(ui, text, scratch, &mut areas, 24.0, 22.0, cw - 48.0, &th) + 18.0
        }
        Panel::Setup => {
            ui::draw_setup(ui, text, scratch, &mut areas, 24.0, 22.0, cw - 48.0, &th) + 4.0
        }
        Panel::Wifi => menu_wifi(ui, text, scratch, &mut areas, cw, &th),
        Panel::Sound => menu_sound(ui, text, scratch, &mut areas, cw, &th),
        Panel::Battery => menu_battery(ui, text, scratch, &mut areas, cw, &th),
        Panel::Ai => menu_ai(ui, text, scratch, &mut areas, cw, &th),
        Panel::Theme => menu_theme(ui, text, scratch, &mut areas, cw, &th),
        Panel::Calendar => menu_calendar(ui, text, scratch, &mut areas, cw, unix_secs, &th),
        Panel::Hidden => 1.0,
    };
    let ch = h.ceil().clamp(1.0, SHEET_MAX_H);
    let radius = if ui.panel.is_sheet() { 20.0 } else { 16.0 };
    let sw = (cw + 2.0 * PAD_SIDE) as u32;
    let sh = (ch + PAD_TOP + PAD_BOTTOM) as u32;
    let key = (sw, sh, th.dark);
    if cache.key != Some(key) || cache.bg.is_none() || cache.mask.is_none() {
        let Some(mut bg) = Pixmap::new(sw, sh) else {
            return (ui::unreachable_pixmap(), Vec::new());
        };
        gfx::lift(&mut bg, PAD_SIDE, PAD_TOP, cw, ch, radius, &th);
        gfx::rounded(&mut bg, PAD_SIDE, PAD_TOP, cw, ch, radius, th.raised);
        let mut mask = Mask::new(sw, sh);
        if let (Some(m), Some(path)) = (
            mask.as_mut(),
            tiny_skia::Rect::from_xywh(PAD_SIDE, PAD_TOP, cw, ch)
                .and_then(|r| rounded_path(r, radius)),
        ) {
            m.fill_path(&path, FillRule::Winding, true, Transform::identity());
        }
        cache.key = Some(key);
        cache.bg = Some(bg);
        cache.mask = mask;
    }
    let (Some(bg), Some(scratch)) = (cache.bg.as_ref(), cache.scratch.as_ref()) else {
        return (ui::unreachable_pixmap(), Vec::new());
    };
    let mut pm = bg.clone();
    pm.draw_pixmap(
        PAD_SIDE as i32,
        PAD_TOP as i32,
        scratch.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        cache.mask.as_ref(),
    );
    for a in &mut areas {
        a.x += PAD_SIDE;
        a.y += PAD_TOP;
    }
    // Nothing below the card takes clicks.
    areas.retain(|a| a.y < PAD_TOP + ch);
    (pm, areas)
}

fn rounded_path(r: tiny_skia::Rect, radius: f32) -> Option<tiny_skia::Path> {
    let (x, y, w, h) = (r.x(), r.y(), r.width(), r.height());
    let r = radius.min(w / 2.0).min(h / 2.0);
    let k = 0.552_284_8 * r;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

// Menu building blocks. A menu card has padding 10; rows are 36 tall with
// their text 10 in from the row (20 from the card edge).

const ROW_H: f32 = 36.0;
const ROW: TextStyle = TextStyle::sans(14.0);

fn header(
    text: &mut Text,
    pm: &mut Pixmap,
    title: &str,
    value: &str,
    y: f32,
    w: f32,
    th: &Theme,
) -> f32 {
    let cy = y + 20.0;
    text_mid(
        text,
        pm,
        title,
        20.0,
        cy,
        TextStyle::sans(15.0).bold(),
        th.ink,
    );
    if !value.is_empty() {
        text_right(
            text,
            pm,
            value,
            w - 20.0,
            cy,
            TextStyle::sans(15.0),
            th.ink2,
        );
    }
    y + 40.0
}

fn section(text: &mut Text, pm: &mut Pixmap, label: &str, y: f32, th: &Theme) -> f32 {
    text.draw(
        pm,
        label,
        20.0,
        y + 6.0,
        TextStyle::mono(11.0),
        th.ink2,
        None,
    );
    y + 24.0
}

fn divider(pm: &mut Pixmap, y: f32, w: f32, th: &Theme) -> f32 {
    gfx::rounded(pm, 10.0, y + 6.0, w - 20.0, 1.0, 0.5, th.field);
    y + 13.0
}

/// A row's background (the current row is filled) and its area.
fn row_bg(
    pm: &mut Pixmap,
    areas: &mut Vec<Area>,
    y: f32,
    w: f32,
    current: bool,
    hit: Option<Hit>,
    th: &Theme,
) {
    if current {
        gfx::rounded(pm, 10.0, y, w - 20.0, ROW_H, 8.0, th.hover);
    }
    if let Some(hit) = hit {
        areas.push(Area {
            x: 10.0,
            y,
            w: w - 20.0,
            h: ROW_H,
            hit,
        });
    }
}

/// A footer row: what it opens, in ink-2, and its shortcut.
#[allow(clippy::too_many_arguments)]
fn footer(
    text: &mut Text,
    pm: &mut Pixmap,
    areas: &mut Vec<Area>,
    label: &str,
    key: &str,
    hit: Hit,
    y: f32,
    w: f32,
    th: &Theme,
) -> f32 {
    row_bg(pm, areas, y, w, false, Some(hit), th);
    let cy = y + ROW_H / 2.0;
    text_mid(text, pm, label, 20.0, cy, ROW, th.ink2);
    if !key.is_empty() {
        text_right(text, pm, key, w - 20.0, cy, TextStyle::mono(11.0), th.ink2);
    }
    y + ROW_H
}

fn menu_wifi(
    ui: &Ui,
    text: &mut Text,
    pm: &mut Pixmap,
    areas: &mut Vec<Area>,
    w: f32,
    th: &Theme,
) -> f32 {
    let v = &ui.wifi;
    let mut y = 10.0;
    let value = if !v.state.adapter {
        "No adapter"
    } else if v.state.connected().is_none() {
        "Not connected"
    } else {
        ""
    };
    y = header(text, pm, "Wi-Fi", value, y, w, th);
    let level = |n: &crate::wifi::Network| n.bars().clamp(1, 3);
    if let Some((i, n)) = v
        .state
        .networks
        .iter()
        .enumerate()
        .find(|(_, n)| n.connected)
    {
        row_bg(pm, areas, y, w, false, Some(Hit::WifiRow(i)), th);
        let cy = y + ROW_H / 2.0;
        icons::wifi(pm, 20.0, cy - 9.0, GLYPH, level(n), false, th.ink);
        text_mid(
            text,
            pm,
            &ui::clip_chars(&n.name, 22),
            48.0,
            cy,
            ROW,
            th.ink,
        );
        icons::check(pm, w - 20.0 - 16.0, cy - 8.0, 16.0, th.ink);
        let cw = text.measure("connected", TextStyle::sans(13.0), None).0;
        text_mid(
            text,
            pm,
            "connected",
            w - 44.0 - cw,
            cy,
            TextStyle::sans(13.0),
            th.ink2,
        );
        y += ROW_H;
    }
    let others: Vec<(usize, &crate::wifi::Network)> = v
        .state
        .networks
        .iter()
        .enumerate()
        .filter(|(_, n)| !n.connected)
        .take(6)
        .collect();
    if !others.is_empty() {
        y = divider(pm, y, w, th);
        y = section(text, pm, "NEARBY", y, th);
    }
    for (i, n) in others {
        let current = i == v.selected;
        row_bg(pm, areas, y, w, current, Some(Hit::WifiRow(i)), th);
        let cy = y + ROW_H / 2.0;
        icons::wifi(pm, 20.0, cy - 9.0, GLYPH, n.bars().min(3), false, th.ink);
        text_mid(
            text,
            pm,
            &ui::clip_chars(&n.name, 26),
            48.0,
            cy,
            ROW,
            th.ink,
        );
        if n.security == "psk" {
            icons::lock(pm, w - 20.0 - 16.0, cy - 8.0, 16.0, th.ink2);
        }
        y += ROW_H;
        if current && v.asking {
            // The password, with the signal focus ring, then Cancel / Join.
            gfx::rounded(pm, 18.0, y + 4.0, w - 36.0, 36.0, 10.0, th.signal);
            gfx::rounded(pm, 20.0, y + 6.0, w - 40.0, 32.0, 8.0, th.field);
            let dots: String = "•".repeat(v.password.chars().count().min(28));
            let (shown, c) = if dots.is_empty() {
                ("Password".to_string(), th.ink3)
            } else {
                (dots, th.ink)
            };
            text_mid(text, pm, &shown, 32.0, y + 22.0, ROW, c);
            y += 48.0;
            let bw = 76.0;
            let jx = w - 20.0 - bw;
            let cx = jx - 8.0 - bw;
            gfx::rounded(pm, cx, y, bw, 32.0, 8.0, th.hover);
            gfx::rounded(pm, jx, y, bw, 32.0, 8.0, th.ink);
            let st = TextStyle::sans(13.5).medium();
            let tw = text.measure("Cancel", st, None).0;
            text_mid(
                text,
                pm,
                "Cancel",
                cx + (bw - tw) / 2.0,
                y + 16.0,
                st,
                th.ink,
            );
            let tw = text.measure("Join", st, None).0;
            text_mid(
                text,
                pm,
                "Join",
                jx + (bw - tw) / 2.0,
                y + 16.0,
                st,
                th.raised,
            );
            areas.push(Area {
                x: cx,
                y,
                w: bw,
                h: 32.0,
                hit: Hit::WifiCancel,
            });
            areas.push(Area {
                x: jx,
                y,
                w: bw,
                h: 32.0,
                hit: Hit::WifiConnect,
            });
            y += 40.0;
        }
    }
    if !v.state.message.is_empty() {
        y += 4.0;
        y += text.draw(
            pm,
            &v.state.message,
            20.0,
            y,
            TextStyle::sans(13.0),
            th.ink2,
            Some(w - 40.0),
        );
        y += 4.0;
    }
    y = divider(pm, y, w, th);
    y = footer(
        text,
        pm,
        areas,
        "Scan again",
        "alt r",
        Hit::WifiScan,
        y,
        w,
        th,
    );
    y + 10.0
}

fn menu_sound(
    ui: &Ui,
    text: &mut Text,
    pm: &mut Pixmap,
    areas: &mut Vec<Area>,
    w: f32,
    th: &Theme,
) -> f32 {
    let mut y = 10.0;
    let Some(s) = ui.sys.sound else {
        y = header(text, pm, "Sound", "", y, w, th);
        y += text.draw(
            pm,
            "No sound device found.",
            20.0,
            y + 8.0,
            ROW,
            th.ink2,
            Some(w - 40.0),
        );
        return y + 26.0;
    };
    let value = if s.muted {
        "Muted".to_string()
    } else {
        format!("{}%", (s.level * 100.0).round() as u32)
    };
    y = header(text, pm, "Sound", &value, y, w, th);
    // The slider between the quiet and loud speakers.
    let cy = y + 20.0;
    icons::speaker(pm, 18.0, cy - 9.0, GLYPH, false, th.ink2);
    icons::speaker(pm, w - 18.0 - GLYPH, cy - 9.0, GLYPH, true, th.ink2);
    let tx = 18.0 + GLYPH + 12.0;
    let tw = w - 2.0 * tx;
    let level = if s.muted {
        0.0
    } else {
        s.level.clamp(0.0, 1.0)
    };
    gfx::rounded(pm, tx, cy - 2.0, tw, 4.0, 2.0, th.hover);
    gfx::rounded(pm, tx, cy - 2.0, tw * level, 4.0, 2.0, th.ink);
    gfx::circle(pm, tx + tw * level, cy, 8.0, th.ink);
    areas.push(Area {
        x: tx,
        y: cy - 14.0,
        w: tw,
        h: 28.0,
        hit: Hit::SoundSlider,
    });
    y += 40.0;
    y = divider(pm, y, w, th);
    row_bg(pm, areas, y, w, false, Some(Hit::SoundMute), th);
    let rc = y + ROW_H / 2.0;
    text_mid(text, pm, "Mute", 20.0, rc, ROW, th.ink);
    if s.muted {
        icons::check(pm, w - 36.0, rc - 8.0, 16.0, th.ink);
    } else {
        text_right(
            text,
            pm,
            "enter",
            w - 20.0,
            rc,
            TextStyle::mono(11.0),
            th.ink2,
        );
    }
    y + ROW_H + 10.0
}

fn menu_battery(
    ui: &Ui,
    text: &mut Text,
    pm: &mut Pixmap,
    _areas: &mut Vec<Area>,
    w: f32,
    th: &Theme,
) -> f32 {
    let mut y = 10.0;
    let Some(b) = ui.sys.battery else {
        y = header(text, pm, "Battery", "", y, w, th);
        y += text.draw(
            pm,
            "This computer has no battery.",
            20.0,
            y + 8.0,
            ROW,
            th.ink2,
            Some(w - 40.0),
        );
        return y + 26.0;
    };
    let pct = format!("{}%", (b.level * 100.0).round() as u32);
    y = header(text, pm, "Battery", &pct, y, w, th);
    let low = b.level < 0.2 && !b.charging;
    icons::battery(
        pm,
        20.0,
        y + 12.0,
        26.0,
        b.level,
        b.charging,
        th.ink,
        th.signal,
        th.raised,
    );
    let (top, under) = if b.charging {
        ("Charging".to_string(), "Plugged in".to_string())
    } else {
        (
            "On battery".to_string(),
            match b.minutes_left {
                Some(m) => format!("{} left", crate::sys::duration_words(m)),
                None => "Time left unknown".into(),
            },
        )
    };
    text.draw(
        pm,
        &top,
        58.0,
        y + 2.0,
        ROW,
        if low { th.signal } else { th.ink },
        None,
    );
    text.draw(
        pm,
        &under,
        58.0,
        y + 22.0,
        TextStyle::sans(13.0),
        th.ink2,
        None,
    );
    y + 46.0 + 10.0
}

fn menu_ai(
    ui: &Ui,
    text: &mut Text,
    pm: &mut Pixmap,
    areas: &mut Vec<Area>,
    w: f32,
    th: &Theme,
) -> f32 {
    let mut y = 10.0;
    let cy = y + 20.0;
    let ready = matches!(
        ui.link,
        Link::Online { ai: Some(true) } | Link::Online { ai: None }
    );
    icons::mark(
        pm,
        18.0,
        cy - 11.0,
        22.0,
        th.ink,
        th.signal,
        if ready { 1.0 } else { 0.45 },
    );
    text_mid(
        text,
        pm,
        "Alethic AI",
        48.0,
        cy,
        TextStyle::sans(15.0).bold(),
        th.ink,
    );
    let (word, c) = match ui.link {
        Link::Offline => ("starting", th.kw),
        Link::Online { ai: Some(false) } => ("not connected", th.kw),
        _ if ui.working() => ("working", th.signal),
        _ => ("ready", th.str_),
    };
    let ww = text_right(text, pm, word, w - 20.0, cy, TextStyle::sans(13.0), th.ink2);
    gfx::circle(pm, w - 20.0 - ww - 10.0, cy, 4.0, c);
    y += 40.0;
    let runs_on = match ui.model.as_deref() {
        Some(ui::BUILTIN_MODEL) => "this computer",
        Some(m) if !m.is_empty() => "a server",
        _ => "not set",
    };
    let last = ui
        .last_task
        .as_deref()
        .map(|t| ui::clip_chars(t, 26))
        .unwrap_or_else(|| "none yet".into());
    for (label, value) in [
        ("Model", ui.model_label()),
        ("Runs on", runs_on.to_string()),
        ("Last task", last),
    ] {
        let rc = y + ROW_H / 2.0;
        text_mid(text, pm, label, 20.0, rc, ROW, th.ink);
        text_right(text, pm, &value, w - 20.0, rc, ROW, th.ink2);
        y += ROW_H;
    }
    y = divider(pm, y, w, th);
    y = footer(
        text,
        pm,
        areas,
        "Connect AI…",
        "alt s",
        Hit::AiConnect,
        y,
        w,
        th,
    );
    y + 10.0
}

fn menu_theme(
    ui: &Ui,
    text: &mut Text,
    pm: &mut Pixmap,
    areas: &mut Vec<Area>,
    w: f32,
    th: &Theme,
) -> f32 {
    let mut y = 10.0;
    y = header(text, pm, "Appearance", "", y, w, th);
    for (night, label, hit) in [
        (false, "Day", Hit::ThemeDay),
        (true, "Night", Hit::ThemeNight),
    ] {
        let current = ui.dark == night;
        row_bg(pm, areas, y, w, current, Some(hit), th);
        let rc = y + ROW_H / 2.0;
        if night {
            icons::moon(pm, 20.0, rc - 9.0, GLYPH, th.ink);
        } else {
            icons::sun(pm, 20.0, rc - 9.0, GLYPH, th.ink);
        }
        text_mid(text, pm, label, 48.0, rc, ROW, th.ink);
        if current {
            icons::check(pm, w - 36.0, rc - 8.0, 16.0, th.ink);
        }
        y += ROW_H;
    }
    y += 4.0;
    y += text.draw(
        pm,
        "Window frames follow. A click on the tray icon switches; a right-click opens this menu.",
        20.0,
        y,
        TextStyle::sans(12.5),
        th.ink2,
        Some(w - 40.0),
    );
    y + 14.0
}

#[allow(clippy::too_many_arguments)]
fn menu_calendar(
    ui: &Ui,
    text: &mut Text,
    pm: &mut Pixmap,
    areas: &mut Vec<Area>,
    w: f32,
    unix_secs: u64,
    th: &Theme,
) -> f32 {
    let mut y = 16.0;
    y += text.draw(
        pm,
        &long_date(unix_secs),
        20.0,
        y,
        TextStyle::serif(20.0),
        th.ink,
        None,
    );
    let (hm, _) = ui::clock_strings(unix_secs);
    y += text.draw(
        pm,
        &format!("{hm} UTC"),
        20.0,
        y,
        TextStyle::sans(13.0),
        th.ink2,
        None,
    );
    y += 10.0;
    let (year, month) = month_at(unix_secs, ui.cal_offset);
    let cy = y + 16.0;
    text_mid(
        text,
        pm,
        &format!("{} {}", MONTHS[(month - 1) as usize], year),
        20.0,
        cy,
        TextStyle::sans(14.0).medium(),
        th.ink,
    );
    for (i, (left, hit)) in [(true, Hit::CalPrev), (false, Hit::CalNext)]
        .into_iter()
        .enumerate()
    {
        let bx = w - 20.0 - 28.0 * (2 - i) as f32 - 4.0 * (1 - i) as f32;
        icons::chevron(pm, bx + 6.0, cy - 8.0, 16.0, left, th.ink2);
        areas.push(Area {
            x: bx,
            y: cy - 14.0,
            w: 28.0,
            h: 28.0,
            hit,
        });
    }
    y += 36.0;
    let cell = 34.0;
    let gx = (w - 7.0 * cell) / 2.0;
    let st = TextStyle::mono(11.0);
    for (i, d) in ["M", "T", "W", "T", "F", "S", "S"].iter().enumerate() {
        let tw = text.measure(d, st, None).0;
        text_mid(
            text,
            pm,
            d,
            gx + i as f32 * cell + (cell - tw) / 2.0,
            y + 10.0,
            st,
            th.ink2,
        );
    }
    y += 22.0;
    let today = (unix_secs / 86_400) as i64;
    let num = TextStyle::sans(13.0);
    for (i, (day, this, is_today)) in month_grid(year, month, today).into_iter().enumerate() {
        let cx = gx + (i % 7) as f32 * cell + cell / 2.0;
        let cyy = y + (i / 7) as f32 * cell + cell / 2.0;
        let s = day.to_string();
        let tw = text.measure(&s, num, None).0;
        let c = if is_today && this {
            gfx::circle(pm, cx, cyy, 15.0, th.signal);
            th.on_signal
        } else if this {
            th.ink
        } else {
            th.ink3
        };
        text_mid(text, pm, &s, cx - tw / 2.0, cyy, num, c);
    }
    let rows = month_grid(year, month, today).len() / 7;
    y + rows as f32 * cell + 12.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        // 2026-12-18 09:41 UTC.
        let t = days_from_civil(2026, 12, 18) as u64 * 86_400 + 9 * 3600 + 41 * 60;
        assert_eq!(civil(days_from_civil(2026, 12, 18)), (2026, 12, 18));
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(clock_label(t), "Fri 18 Dec  09:41");
        assert_eq!(long_date(t), "Friday, 18 December");
        assert_eq!(month_at(t, 1), (2027, 1));
        assert_eq!(month_at(t, -12), (2025, 12));
        // December 2026 starts on a Tuesday: the grid starts Mon 30 Nov.
        let g = month_grid(2026, 12, days_from_civil(2026, 12, 18));
        assert_eq!(g.len(), 35);
        assert_eq!(g[0], (30, false, false));
        assert_eq!(g[1], (1, true, false));
        assert!(g[18].2 && g[18].0 == 18);
        // February 2027 starts on a Monday and fills exactly 4 weeks.
        assert_eq!(month_grid(2027, 2, 0).len(), 28);
    }

    #[test]
    fn bar_pill_and_cards_draw() {
        let mut text = Text::new();
        let mut ui = Ui::new();
        ui.link = Link::Online { ai: Some(true) };
        ui.model = Some(ui::BUILTIN_MODEL.into());
        ui.wifi.state.adapter = true;
        ui.sys.sound = Some(crate::sys::Sound {
            level: 0.6,
            muted: false,
        });
        let t = days_from_civil(2026, 12, 18) as u64 * 86_400 + 35_000;
        let (bar, areas) = draw_bar(&ui, &mut text, t);
        assert_eq!((bar.width(), bar.height()), BAR_SURFACE);
        for hit in [Hit::Ask, Hit::Volume, Hit::Wifi, Hit::Theme, Hit::Clock] {
            assert!(areas.iter().any(|a| a.hit == hit), "{hit:?}");
        }
        // No battery in this machine: no battery item.
        assert!(!areas.iter().any(|a| a.hit == Hit::Battery));
        // Volume sits left of Wi-Fi, which sits left of the clock.
        let c = |h| tray_centre(&areas, h).unwrap_or(0.0);
        assert!(c(Hit::Volume) < c(Hit::Wifi) && c(Hit::Wifi) < c(Hit::Clock));

        let (pill, pa) = draw_pill(&ui, &mut text);
        assert_eq!(pill.height(), 72);
        assert_eq!(pa[0].hit, Hit::AiStatus);

        let mut cache = CardCache::default();
        for p in [
            Panel::Ask,
            Panel::Setup,
            Panel::Wifi,
            Panel::Sound,
            Panel::Battery,
            Panel::Ai,
            Panel::Theme,
            Panel::Calendar,
        ] {
            ui.panel = p;
            let (pm, areas) = draw_card(&ui, &mut text, t, &mut cache);
            assert_eq!(pm.width() as f32, card_width(p) + 40.0, "{p:?}");
            assert!(pm.height() > 80, "{p:?}");
            for a in &areas {
                assert!(
                    a.x >= PAD_SIDE && a.x + a.w <= PAD_SIDE + card_width(p) + 0.5,
                    "{p:?} {a:?}"
                );
            }
        }
        ui.panel = Panel::Sound;
        let (_, areas) = draw_card(&ui, &mut text, t, &mut cache);
        assert!(areas.iter().any(|a| a.hit == Hit::SoundSlider));
    }
}
