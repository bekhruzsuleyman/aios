//! Wayland side of the shell: layer surfaces, input, the event loop, and
//! the bridge to aiosd through the `client` crate.
//!
//! Surfaces (wlr layer shell):
//!
//! ```text
//!   Backdrop  Background layer, whole screen: paper and contour lines.
//!   Pill      Top layer, TOP|RIGHT corner: the AI status.
//!   Bar       Top layer, BOTTOM centre, 928 x 100, keeps 76 px of the
//!             screen's bottom free of windows (exclusive zone).
//!   Card      Overlay layer, takes the keyboard: the Ask sheet over the
//!             bar, or a tray menu over its icon, or the AI menu under
//!             the pill. Exists only while something is open.
//!   Catcher   Top layer, whole screen, invisible, while a card is open: a
//!             click on it (anywhere but the bar and pill) closes the card.
//! ```

use crate::desk;
use crate::gfx;
use crate::text::Text;
use crate::ui::{Area, Command, Hit, Key, Link, Panel, Ui};
use client::{Client, ClientEvent};
use protocol::Call;
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, FrameCallbackData, Region},
    delegate_registry,
    output::{OutputHandler, OutputState},
    reexports::calloop::{
        channel::{self, Channel},
        timer::{TimeoutAction, Timer},
        EventLoop, LoopHandle,
    },
    reexports::calloop_wayland_source::WaylandSource,
    reexports::client::{
        globals::registry_queue_init,
        protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface},
        Connection, QueueHandle,
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers},
        pointer::{PointerEvent, PointerEventKind, PointerHandler},
        Capability, SeatHandler, SeatState,
    },
    shell::{
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
        WaylandSurface,
    },
    shm::{slot::SlotPool, Shm, ShmHandler},
};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tiny_skia::Pixmap;
use tracer::Tracer;

/// Linux input code of the right mouse button (BTN_RIGHT).
const BTN_RIGHT: u32 = 0x111;

/// Messages into the event loop from other threads.
pub enum Msg {
    Client(ClientEvent),
    TogglePalette,
    /// Open Ask, or re-create the card (which takes keyboard focus back
    /// from an app window) if it is already open.
    ShowPalette,
    Wifi(crate::wifi::WifiState),
    /// Progress of an app download (Firefox on first use).
    Install(crate::launcher::InstallEvent),
    /// Sound and battery, from the sys thread.
    Sys(crate::sys::SysState),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Backdrop,
    Bar,
    Pill,
    Card,
    Catcher,
}

struct Surface {
    kind: Kind,
    layer: LayerSurface,
    width: u32,
    height: u32,
    configured: bool,
    dirty: bool,
    frame_pending: bool,
    areas: Vec<Area>,
    /// The pixels last committed to this surface; `None` until the first
    /// commit and after every configure. A redraw that would commit the
    /// same pixels again is skipped (see `draw`).
    shown: Option<Pixmap>,
}

pub struct Paths {
    pub agent: PathBuf,
    pub approve: PathBuf,
}

struct App {
    registry: RegistryState,
    seats: SeatState,
    outputs: OutputState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    shm: Shm,
    pool: SlotPool,
    surfaces: Vec<Surface>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<wl_pointer::WlPointer>,
    modifiers: Modifiers,
    ui: Ui,
    text: Text,
    client: Client,
    backdrop: Option<(u32, u32, bool, Pixmap)>,
    /// The card's background, kept between keystrokes.
    card_cache: desk::CardCache,
    /// The panel the current card surface was made for.
    card_for: Panel,
    /// Keypress waiting for its frame to be shown (keypress-to-frame trace).
    key_at: Option<Instant>,
    tracer: Tracer,
    last_minute: u64,
    start_req: Option<u64>,
    setup_req: Option<u64>,
    status_req: Option<u64>,
    recreate_card: bool,
    wifi: std::sync::mpsc::Sender<crate::wifi::WifiCmd>,
    sys: std::sync::mpsc::Sender<crate::sys::SysCmd>,
    launcher: crate::launcher::Launcher,
    home: PathBuf,
    /// The volume slider is held: pointer motion moves it.
    sliding: Option<Area>,
}

pub fn run(
    paths: Paths,
    launcher: crate::launcher::Launcher,
    rx: Channel<Msg>,
    tx: channel::Sender<Msg>,
) -> Result<(), String> {
    let conn = Connection::connect_to_env().map_err(|e| format!("wayland: {e}"))?;
    let (globals, queue) = registry_queue_init(&conn).map_err(|e| format!("wayland: {e}"))?;
    let qh: QueueHandle<App> = queue.handle();
    let mut event_loop: EventLoop<App> =
        EventLoop::try_new().map_err(|e| format!("event loop: {e}"))?;
    let handle = event_loop.handle();
    WaylandSource::new(conn.clone(), queue)
        .insert(handle.clone())
        .map_err(|e| format!("wayland source: {e}"))?;

    let compositor =
        CompositorState::bind(&globals, &qh).map_err(|e| format!("wl_compositor: {e}"))?;
    let layer_shell = LayerShell::bind(&globals, &qh).map_err(|e| format!("layer shell: {e}"))?;
    let shm = Shm::bind(&globals, &qh).map_err(|e| format!("wl_shm: {e}"))?;
    let pool = SlotPool::new(4 * 1024 * 1024, &shm).map_err(|e| format!("shm pool: {e}"))?;

    let wifi = crate::wifi::spawn(tx.clone());
    let sys = crate::sys::spawn(tx.clone());
    let sink_tx = Mutex::new(tx);
    let client = Client::start(paths.agent, paths.approve, move |e| {
        if let Ok(tx) = sink_tx.lock() {
            let _ = tx.send(Msg::Client(e));
        }
    });
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"));
    let mut ui = Ui::new();
    ui.dark = crate::wm::load_dark(&home);

    let mut app = App {
        registry: RegistryState::new(&globals),
        seats: SeatState::new(&globals, &qh),
        outputs: OutputState::new(&globals, &qh),
        compositor,
        layer_shell,
        shm,
        pool,
        surfaces: Vec::new(),
        keyboard: None,
        pointer: None,
        modifiers: Modifiers::default(),
        ui,
        text: Text::new(),
        client,
        backdrop: None,
        card_cache: desk::CardCache::default(),
        card_for: Panel::Hidden,
        key_at: None,
        tracer: Tracer::new(),
        last_minute: 0,
        start_req: None,
        setup_req: None,
        status_req: None,
        recreate_card: false,
        wifi,
        sys,
        launcher,
        home,
        sliding: None,
    };
    app.create(Kind::Backdrop, &qh);
    app.create(Kind::Bar, &qh);
    app.create(Kind::Pill, &qh);

    handle
        .insert_source(rx, |event, _, app: &mut App| {
            if let channel::Event::Msg(msg) = event {
                app.message(msg);
            }
        })
        .map_err(|e| format!("channel source: {e}"))?;
    handle
        .insert_source(Timer::from_duration(Duration::from_secs(1)), |_, _, app| {
            let minute = unix_now() / 60;
            if minute != app.last_minute {
                app.last_minute = minute;
                app.mark(Kind::Bar);
                app.mark(Kind::Card);
            }
            TimeoutAction::ToDuration(Duration::from_secs(1))
        })
        .map_err(|e| format!("timer: {e}"))?;

    eprintln!("aios-shell: started");
    loop {
        event_loop
            .dispatch(Duration::from_millis(250), &mut app)
            .map_err(|e| format!("event loop: {e}"))?;
        app.flush(&qh, &handle);
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl App {
    /// The screen size, from the backdrop (which covers it).
    fn screen(&self) -> (u32, u32) {
        self.surfaces
            .iter()
            .find(|s| s.kind == Kind::Backdrop && s.configured)
            .map(|s| (s.width, s.height))
            .unwrap_or((1280, 800))
    }

    /// The pill's surface width (0 before it is drawn).
    fn pill_width(&self) -> u32 {
        self.surfaces
            .iter()
            .find(|s| s.kind == Kind::Pill)
            .map(|s| s.width)
            .unwrap_or(0)
    }

    fn create(&mut self, kind: Kind, qh: &QueueHandle<App>) {
        let surface = self.compositor.create_surface(qh);
        let (layer, ns) = match kind {
            Kind::Backdrop => (Layer::Background, "aios-backdrop"),
            Kind::Bar => (Layer::Top, "aios-bar"),
            Kind::Pill => (Layer::Top, "aios-ai-pill"),
            Kind::Card => (Layer::Overlay, "aios-card"),
            Kind::Catcher => (Layer::Top, "aios-catcher"),
        };
        let layer = self
            .layer_shell
            .create_layer_surface(qh, surface, layer, Some(ns), None);
        let (mut w, mut h) = (0, 0);
        match kind {
            Kind::Backdrop | Kind::Catcher => {
                layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
                layer.set_exclusive_zone(-1);
                layer.set_size(0, 0);
            }
            Kind::Bar => {
                (w, h) = desk::BAR_SURFACE;
                layer.set_anchor(Anchor::BOTTOM);
                layer.set_size(w, h);
                layer.set_exclusive_zone(desk::BAR_ZONE);
            }
            Kind::Pill => {
                (w, h) = (200, 72);
                layer.set_anchor(Anchor::TOP | Anchor::RIGHT);
                layer.set_size(w, h);
                layer.set_exclusive_zone(-1);
            }
            Kind::Card => {
                let panel = self.ui.panel;
                let cw = desk::card_width(panel);
                (w, h) = ((cw + 2.0 * desk::PAD_SIDE) as u32, 200);
                layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
                layer.set_exclusive_zone(-1);
                layer.set_size(w, h);
                if panel == Panel::Ai {
                    layer.set_anchor(Anchor::TOP | Anchor::RIGHT);
                    layer.set_margin(desk::AI_MENU_MARGIN_TOP, 0, 0, 0);
                } else if let Some(left) = self.menu_left(panel) {
                    layer.set_anchor(Anchor::BOTTOM | Anchor::LEFT);
                    layer.set_margin(0, 0, desk::CARD_MARGIN_BOTTOM, left);
                } else {
                    layer.set_anchor(Anchor::BOTTOM);
                    layer.set_margin(0, 0, desk::CARD_MARGIN_BOTTOM, 0);
                }
            }
        }
        layer.commit();
        self.surfaces.push(Surface {
            kind,
            layer,
            width: w,
            height: h,
            configured: false,
            dirty: true,
            frame_pending: false,
            areas: Vec::new(),
            shown: None,
        });
    }

    /// A tray menu's left margin: centred over its icon, at least `EDGE`
    /// from the screen's sides. `None` for the sheet and the AI menu.
    fn menu_left(&self, panel: Panel) -> Option<i32> {
        let hit = panel.tray_hit()?;
        let (sw, _) = self.screen();
        let bar = self.surfaces.iter().find(|s| s.kind == Kind::Bar)?;
        let centre = desk::tray_centre(&bar.areas, hit)?;
        let screen_centre = (sw as f32 - desk::BAR_SURFACE.0 as f32) / 2.0 + centre;
        let cw = desk::card_width(panel);
        let card_x = (screen_centre - cw / 2.0)
            .min(sw as f32 - desk::EDGE - cw)
            .max(desk::EDGE);
        Some((card_x - desk::PAD_SIDE).round() as i32)
    }

    fn mark(&mut self, kind: Kind) {
        for s in &mut self.surfaces {
            if s.kind == kind {
                s.dirty = true;
            }
        }
    }

    fn mark_all(&mut self) {
        for s in &mut self.surfaces {
            s.dirty = true;
        }
    }

    fn message(&mut self, msg: Msg) {
        match msg {
            Msg::TogglePalette => {
                self.key_at = Some(Instant::now());
                self.ui.toggle_palette();
            }
            Msg::Wifi(state) => self.ui.set_wifi(state),
            Msg::Install(e) => self.ui.install_event(e),
            Msg::Sys(s) => {
                if self.sliding.is_some() {
                    // The level the user is dragging wins over a poll.
                    self.ui.sys.battery = s.battery;
                } else {
                    self.ui.sys = s;
                }
            }
            Msg::ShowPalette => {
                if self.ui.panel == Panel::Hidden {
                    self.key_at = Some(Instant::now());
                    self.ui.toggle_palette();
                } else {
                    self.recreate_card = true;
                }
            }
            Msg::Client(ClientEvent::Connected) => {
                self.ui.set_link(Link::Online { ai: None });
                self.status_req = self.client.send(Call::StatusGet {}).ok();
            }
            Msg::Client(ClientEvent::Disconnected(reason)) => {
                eprintln!("aios-shell: aiosd unavailable: {reason}");
                self.ui.set_link(Link::Offline);
            }
            Msg::Client(ClientEvent::Event(e)) => self.ui.apply(&e),
            Msg::Client(ClientEvent::Response(r)) => {
                let id = r.id.as_u64();
                if id.is_some() && id == self.start_req {
                    self.start_req = None;
                    let result = match (r.result, r.error) {
                        (Some(v), _) => v
                            .get("task_id")
                            .and_then(|t| t.as_str())
                            .map(str::to_string)
                            .ok_or_else(|| "aiosd sent no task id".to_string()),
                        (None, Some(e)) => Err(e.message),
                        (None, None) => Err("empty response".into()),
                    };
                    self.ui.started(result);
                } else if id.is_some() && id == self.setup_req {
                    self.setup_req = None;
                    let message = match (r.result, r.error) {
                        (Some(v), _) => v
                            .get("message")
                            .and_then(|m| m.as_str())
                            .unwrap_or("Saved.")
                            .to_string(),
                        (None, Some(e)) => e.message,
                        (None, None) => "No answer.".into(),
                    };
                    self.ui.setup_result(message);
                    self.status_req = self.client.send(Call::StatusGet {}).ok();
                } else if id.is_some() && id == self.status_req {
                    self.status_req = None;
                    let v = r.result;
                    let ai = v
                        .as_ref()
                        .and_then(|v| v.get("ai_configured").and_then(|b| b.as_bool()));
                    self.ui.model = v
                        .as_ref()
                        .and_then(|v| v.get("model").and_then(|m| m.as_str()))
                        .map(str::to_string);
                    self.ui.set_link(Link::Online { ai });
                }
            }
        }
        self.mark_all();
    }

    fn commands(&mut self, cmds: Vec<Command>) {
        for cmd in cmds {
            match cmd {
                Command::Redraw => {}
                Command::Submit(text) => match self.client.send(Call::TaskStart { text }) {
                    Ok(id) => self.start_req = Some(id),
                    Err(e) => self.ui.started(Err(e.to_string())),
                },
                Command::Cancel(task_id) => {
                    let _ = self.client.send(Call::TaskCancel { task_id });
                }
                Command::Approve {
                    task_id,
                    approval_id,
                    allow,
                } => {
                    let _ = self.client.send(Call::ApprovalRespond {
                        task_id,
                        approval_id,
                        allow,
                    });
                }
                Command::Launch(app) => {
                    let req = actions::launch::LaunchRequest { app, url: None };
                    match self.launcher.launch(&req) {
                        Ok(actions::launch::Started::Pid(_)) => {}
                        Ok(actions::launch::Started::Installing) => {
                            self.ui
                                .install_event(crate::launcher::InstallEvent::Progress(
                                    "Getting Firefox: starting the download".into(),
                                ));
                        }
                        Err(e) => {
                            eprintln!("aios-shell: cannot open {}: {e}", app.id());
                            self.ui.launch_failed(e);
                        }
                    }
                }
                Command::WifiScan => {
                    let _ = self.wifi.send(crate::wifi::WifiCmd::Scan);
                }
                Command::WifiConnect {
                    path,
                    name,
                    passphrase,
                } => {
                    let _ = self.wifi.send(crate::wifi::WifiCmd::Connect {
                        path,
                        name,
                        passphrase,
                    });
                }
                Command::SetVolume(v) => {
                    let _ = self.sys.send(crate::sys::SysCmd::SetVolume(v));
                }
                Command::ToggleMute => {
                    let _ = self.sys.send(crate::sys::SysCmd::ToggleMute);
                }
                Command::SetDark(dark) => {
                    if let Err(e) = crate::wm::set_dark(&self.home, dark, true) {
                        eprintln!("aios-shell: window theme: {e}");
                    }
                }
                Command::TestSetup {
                    endpoint,
                    model,
                    key,
                } => self.send_setup(endpoint, model, key, true),
                Command::SaveSetup {
                    endpoint,
                    model,
                    key,
                } => self.send_setup(endpoint, model, key, false),
            }
        }
        self.mark_all();
    }

    fn send_setup(&mut self, endpoint: String, model: String, api_key: String, test_only: bool) {
        match self.client.send(Call::SettingsAiSet {
            endpoint,
            model,
            api_key,
            test_only,
        }) {
            Ok(id) => self.setup_req = Some(id),
            Err(e) => self
                .ui
                .setup_result(format!("Could not reach the Alethic service: {e}")),
        }
    }

    /// Create or destroy the card and the catcher to match the UI state,
    /// then redraw every dirty, configured surface not waiting for a frame.
    fn flush(&mut self, qh: &QueueHandle<App>, _handle: &LoopHandle<'static, App>) {
        let want = self.ui.panel;
        let have = self.surfaces.iter().any(|s| s.kind == Kind::Card);
        let remake = std::mem::take(&mut self.recreate_card) || (have && self.card_for != want);
        if have && (remake || want == Panel::Hidden) {
            // Dropping the LayerSurface destroys it.
            self.surfaces.retain(|s| s.kind != Kind::Card);
            if want == Panel::Hidden {
                self.surfaces.retain(|s| s.kind != Kind::Catcher);
                if let Some(t) = self.key_at.take() {
                    self.tracer
                        .record("key_to_frame", t.elapsed().as_nanos() as u64);
                    log_key_to_frame(&self.tracer);
                }
            }
        }
        if want != Panel::Hidden && !self.surfaces.iter().any(|s| s.kind == Kind::Card) {
            if !self.surfaces.iter().any(|s| s.kind == Kind::Catcher) {
                self.create(Kind::Catcher, qh);
            }
            self.card_for = want;
            self.create(Kind::Card, qh);
        }
        for i in 0..self.surfaces.len() {
            let s = &self.surfaces[i];
            if s.configured && s.dirty && !s.frame_pending {
                self.draw(i, qh);
            }
        }
    }

    /// Ask the compositor for a new size; draw again after the configure.
    fn resize(&mut self, i: usize, w: u32, h: u32) {
        let s = &mut self.surfaces[i];
        s.layer.set_size(w, h);
        s.layer.commit();
        s.configured = false;
        s.dirty = true;
    }

    fn draw(&mut self, i: usize, qh: &QueueHandle<App>) {
        let kind = self.surfaces[i].kind;
        let (w, h) = (self.surfaces[i].width, self.surfaces[i].height);
        let (pixmap, areas) = match kind {
            Kind::Backdrop => {
                let dark = self.ui.dark;
                let fresh = !matches!(&self.backdrop, Some((bw, bh, bd, _)) if *bw == w && *bh == h && *bd == dark);
                if fresh {
                    let _t = self.tracer.stage("backdrop_render");
                    self.backdrop = gfx::backdrop(w, h, dark).map(|p| (w, h, dark, p));
                } else if self.surfaces[i].shown.is_some() {
                    // Same size and theme as the committed wallpaper: the
                    // compositor still has it, so there is nothing to send.
                    self.surfaces[i].dirty = false;
                    return;
                }
                match &self.backdrop {
                    Some((_, _, _, p)) => (p.clone(), Vec::new()),
                    None => return,
                }
            }
            Kind::Catcher => {
                if self.surfaces[i].shown.is_some() {
                    // Invisible: only its input region changes.
                    self.set_input(i, &[]);
                    self.surfaces[i].layer.commit();
                    self.surfaces[i].dirty = false;
                    return;
                }
                match Pixmap::new(w.max(1), h.max(1)) {
                    Some(p) => (p, Vec::new()),
                    None => return,
                }
            }
            Kind::Bar => desk::draw_bar(&self.ui, &mut self.text, unix_now()),
            Kind::Pill => {
                let (p, areas) = desk::draw_pill(&self.ui, &mut self.text);
                if (p.width(), p.height()) != (w, h) {
                    self.resize(i, p.width(), p.height());
                    // The catcher leaves the pill's new place clickable.
                    self.mark(Kind::Catcher);
                    return;
                }
                (p, areas)
            }
            Kind::Card => {
                let (p, areas) =
                    desk::draw_card(&self.ui, &mut self.text, unix_now(), &mut self.card_cache);
                if (p.width(), p.height()) != (w, h) {
                    self.resize(i, p.width(), p.height());
                    return;
                }
                (p, areas)
            }
        };
        // Every UI change marks every surface dirty; most of them redraw to
        // the same pixels (the pill while typing in the bar). Those are not
        // converted, copied to shared memory or re-composited.
        let same = |old: &Pixmap| {
            old.width() == pixmap.width()
                && old.height() == pixmap.height()
                && old.data() == pixmap.data()
        };
        let s = &mut self.surfaces[i];
        if kind != Kind::Backdrop && s.shown.as_ref().is_some_and(same) && s.areas == areas {
            s.dirty = false;
            if kind == Kind::Card {
                // Nothing new to show for this keypress.
                self.key_at = None;
            }
            return;
        }
        let (pw, ph) = (pixmap.width(), pixmap.height());
        let stride = pw as i32 * 4;
        let Ok((buffer, canvas)) =
            self.pool
                .create_buffer(pw as i32, ph as i32, stride, wl_shm::Format::Argb8888)
        else {
            eprintln!("aios-shell: no shm buffer");
            return;
        };
        gfx::to_argb(&pixmap, canvas);
        self.set_input(i, &areas);
        let s = &mut self.surfaces[i];
        let surface = s.layer.wl_surface();
        surface.damage_buffer(0, 0, pw as i32, ph as i32);
        surface.frame(qh, FrameCallbackData(surface.clone()));
        if buffer.attach_to(surface).is_err() {
            return;
        }
        s.layer.commit();
        s.areas = areas;
        s.dirty = false;
        s.frame_pending = true;
        // The wallpaper is kept in `self.backdrop` and the catcher is
        // empty; a 1x1 marker is enough for them.
        s.shown = if matches!(kind, Kind::Backdrop | Kind::Catcher) {
            Pixmap::new(1, 1)
        } else {
            Some(pixmap)
        };
    }

    /// Where a surface takes clicks: the bar, the pill and the card only
    /// where they are drawn (their shadows pass clicks through); the
    /// catcher everywhere except over the bar and the pill.
    fn set_input(&self, i: usize, areas: &[Area]) {
        let s = &self.surfaces[i];
        let Ok(r) = Region::new(&self.compositor) else {
            return;
        };
        match s.kind {
            Kind::Backdrop => return,
            Kind::Bar => r.add(
                desk::BAR_X as i32,
                desk::BAR_Y as i32,
                desk::BAR_W as i32,
                desk::BAR_H as i32,
            ),
            Kind::Pill => {
                for a in areas {
                    r.add(a.x as i32, a.y as i32, a.w.ceil() as i32, a.h.ceil() as i32);
                }
            }
            Kind::Card => r.add(
                desk::PAD_SIDE as i32,
                desk::PAD_TOP as i32,
                s.width as i32 - 2 * desk::PAD_SIDE as i32,
                s.height as i32 - (desk::PAD_TOP + desk::PAD_BOTTOM) as i32,
            ),
            Kind::Catcher => {
                let (sw, sh) = (s.width as i32, s.height as i32);
                r.add(0, 0, sw, sh);
                r.subtract(
                    (sw - desk::BAR_W as i32) / 2,
                    sh - desk::BAR_ZONE,
                    desk::BAR_W as i32,
                    desk::BAR_H as i32,
                );
                let pw = self.pill_width() as i32;
                let (l, t, rp, _) = desk::PILL_PAD;
                r.subtract(
                    sw - pw + l as i32,
                    t as i32,
                    pw - (l + rp) as i32,
                    desk::PILL_H as i32,
                );
            }
        }
        s.layer.wl_surface().set_input_region(Some(r.wl_region()));
    }

    fn index_of(&self, surface: &wl_surface::WlSurface) -> Option<usize> {
        self.surfaces
            .iter()
            .position(|s| s.layer.wl_surface() == surface)
    }

    fn press(&mut self, surface: &wl_surface::WlSurface, x: f64, y: f64, button: u32) {
        let Some(i) = self.index_of(surface) else {
            return;
        };
        if self.surfaces[i].kind == Kind::Catcher {
            let cmds = self.ui.close();
            self.commands(cmds);
            return;
        }
        let (fx, fy) = (x as f32, y as f32);
        let Some(area) = crate::ui::area_at(&self.surfaces[i].areas, fx, fy) else {
            return;
        };
        self.key_at = Some(Instant::now());
        let cmds = match (area.hit, button) {
            (Hit::Theme, BTN_RIGHT) => self.ui.toggle_menu(Panel::Theme),
            (Hit::SoundSlider, _) => {
                self.sliding = Some(area);
                self.ui.slide((fx - area.x) / area.w)
            }
            (hit, _) => self.ui.click(hit),
        };
        self.commands(cmds);
    }
}

fn log_key_to_frame(tracer: &Tracer) {
    if let Some((_, ns)) = tracer
        .stages()
        .iter()
        .rev()
        .find(|(n, _)| n == "key_to_frame")
    {
        eprintln!("aios-shell: trace key_to_frame {:.2} ms", *ns as f64 / 1e6);
    }
}

impl CompositorHandler for App {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: i32,
    ) {
    }
    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }
    fn frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        _: u32,
    ) {
        if let Some(i) = self.index_of(surface) {
            self.surfaces[i].frame_pending = false;
            if self.surfaces[i].kind == Kind::Card {
                if let Some(t) = self.key_at.take() {
                    self.tracer
                        .record("key_to_frame", t.elapsed().as_nanos() as u64);
                    log_key_to_frame(&self.tracer);
                }
            }
        }
    }
    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for App {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        self.surfaces.retain(|s| &s.layer != layer);
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        if let Some(s) = self.surfaces.iter_mut().find(|s| &s.layer == layer) {
            let (w, h) = configure.new_size;
            s.width = if w == 0 { 1280 } else { w };
            s.height = if h == 0 { 800 } else { h };
            s.configured = true;
            s.dirty = true;
            s.frame_pending = false;
            s.shown = None;
        }
    }
}

impl SeatHandler for App {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seats
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        cap: Capability,
    ) {
        if cap == Capability::Keyboard && self.keyboard.is_none() {
            self.keyboard = self.seats.get_keyboard(qh, &seat, None).ok();
        }
        if cap == Capability::Pointer && self.pointer.is_none() {
            self.pointer = self.seats.get_pointer(qh, &seat).ok();
        }
    }
    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: wl_seat::WlSeat,
        cap: Capability,
    ) {
        if cap == Capability::Keyboard {
            if let Some(k) = self.keyboard.take() {
                k.release();
            }
        }
        if cap == Capability::Pointer {
            if let Some(p) = self.pointer.take() {
                p.release();
            }
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

fn to_key(event: &KeyEvent, mods: &Modifiers) -> Option<Key> {
    match event.keysym {
        Keysym::Return | Keysym::KP_Enter => Some(Key::Enter),
        Keysym::Escape => Some(Key::Escape),
        Keysym::BackSpace => Some(Key::Backspace),
        Keysym::Tab => Some(Key::Tab),
        Keysym::Up => Some(Key::Up),
        Keysym::Down => Some(Key::Down),
        Keysym::Left => Some(Key::Left),
        Keysym::Right => Some(Key::Right),
        _ => {
            let s = event.utf8.as_deref().unwrap_or("");
            if mods.alt {
                s.chars().next().map(|c| Key::Alt(c.to_ascii_lowercase()))
            } else if mods.ctrl || mods.logo || s.is_empty() || s.chars().any(char::is_control) {
                None
            } else {
                Some(Key::Text(s.to_string()))
            }
        }
    }
}

impl KeyboardHandler for App {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
        _: &[u32],
        _: &[Keysym],
    ) {
    }
    fn leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
    ) {
    }
    fn press_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        event: KeyEvent,
    ) {
        if let Some(key) = to_key(&event, &self.modifiers) {
            self.key_at = Some(Instant::now());
            let cmds = self.ui.key(key);
            self.commands(cmds);
        }
    }
    fn repeat_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        _: KeyEvent,
    ) {
    }
    fn release_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        _: KeyEvent,
    ) {
    }
    fn update_modifiers(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        modifiers: Modifiers,
        _: RawModifiers,
        _: u32,
    ) {
        self.modifiers = modifiers;
    }
}

impl PointerHandler for App {
    fn pointer_frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        for event in events {
            match event.kind {
                PointerEventKind::Press { button, .. } => {
                    self.press(&event.surface, event.position.0, event.position.1, button);
                }
                PointerEventKind::Release { .. } => self.sliding = None,
                PointerEventKind::Motion { .. } => {
                    if let Some(a) = self.sliding {
                        let same = self
                            .index_of(&event.surface)
                            .is_some_and(|i| self.surfaces[i].kind == Kind::Card);
                        if same {
                            let cmds = self.ui.slide((event.position.0 as f32 - a.x) / a.w);
                            self.commands(cmds);
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

delegate_registry!(App);

impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

smithay_client_toolkit::delegate_dispatch2!(App);
