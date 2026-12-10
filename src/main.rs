mod grid;
mod render;

use std::time::Duration;

use anyhow::{Context, Result, bail};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    delegate_registry,
    dispatch2::Dispatch2,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        Capability, SeatHandler, SeatState,
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers},
    },
    shell::{
        WaylandSurface,
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
    },
    shm::{Shm, ShmHandler, slot::SlotPool},
};
use wayland_client::{
    Connection, Proxy, QueueHandle,
    globals::registry_queue_init,
    protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface},
};
use wayland_protocols::wp::{
    fractional_scale::v1::client::{
        wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
        wp_fractional_scale_v1::{self, WpFractionalScaleV1},
    },
    viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
};
use wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1;

use grid::Grid;
use render::{Canvas, Text};

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const BTN_MIDDLE: u32 = 0x112;

// Colors (0xAARRGGBB).
const BACKDROP: u32 = 0x40_11111b;
const GRID_LINE: u32 = 0x30_cdd6f4;
const LABEL_BG: u32 = 0xee_f9e2af;
const LABEL_FG: u32 = 0xff_11111b;
const LABEL_TYPED: u32 = 0xff_8c7a4a;
const CROSS: u32 = 0xcc_f38ba8;
const HELP_BG: u32 = 0xdd_1e1e2e;
const HELP_FG: u32 = 0xff_cdd6f4;

const USAGE: &str = "\
vimforall - click anything with the keyboard

USAGE: vimforall [OPTIONS]

OPTIONS:
  --instant        click as soon as a label is typed (skip refine mode)
  --cell <PX>      target cell size in logical pixels (default 48)
  --alphabet <S>   label characters (default asdfghjklqwertyuiopzxcvbnm)
  -h, --help       show this help

KEYS (grid):    type a label to jump there, Backspace to undo, Esc to quit
KEYS (refine):  hjkl nudge, HJKL nudge more, Space/Enter/f left click,
                r right click, m middle click, d double click,
                Backspace back to grid, Esc quit";

struct Opts {
    instant: bool,
    cell: f64,
    alphabet: Vec<char>,
}

fn parse_args() -> Result<Opts> {
    let mut opts = Opts {
        instant: false,
        cell: 48.0,
        alphabet: grid::DEFAULT_ALPHABET.chars().collect(),
    };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--instant" => opts.instant = true,
            "--cell" => {
                opts.cell = args.next().context("--cell needs a value")?.parse()?;
            }
            "--alphabet" => {
                let s = args.next().context("--alphabet needs a value")?;
                let mut chars: Vec<char> = s.to_lowercase().chars().collect();
                chars.dedup();
                if chars.len() < 2 {
                    bail!("--alphabet needs at least 2 characters");
                }
                opts.alphabet = chars;
            }
            "-h" | "--help" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            other => bail!("unknown argument: {other}\n\n{USAGE}"),
        }
    }
    Ok(opts)
}

#[derive(Clone, Copy)]
enum Mode {
    Grid,
    Refine { x: f64, y: f64 },
}

#[derive(Clone, Copy)]
struct Click {
    x: f64,
    y: f64,
    button: u32,
    count: u32,
}

fn main() {
    if let Err(e) = run() {
        eprintln!("vimforall: {e:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let opts = parse_args()?;
    let conn = Connection::connect_to_env().context("not running under Wayland?")?;
    let (globals, mut queue) = registry_queue_init(&conn)?;
    let qh = queue.handle();

    let compositor = CompositorState::bind(&globals, &qh).context("wl_compositor missing")?;
    let layer_shell = LayerShell::bind(&globals, &qh).context("compositor lacks wlr-layer-shell")?;
    let shm = Shm::bind(&globals, &qh).context("wl_shm missing")?;
    let vptr_mgr: ZwlrVirtualPointerManagerV1 = globals
        .bind(&qh, 1..=2, Noop)
        .context("compositor lacks wlr-virtual-pointer, cannot click")?;
    let viewporter: Option<WpViewporter> = globals.bind(&qh, 1..=1, Noop).ok();
    let frac_mgr: Option<WpFractionalScaleManagerV1> = globals.bind(&qh, 1..=1, Noop).ok();

    let surface = compositor.create_surface(&qh);
    let viewport = viewporter.as_ref().map(|v| v.get_viewport(&surface, &qh, Noop));
    let fscale = match (&frac_mgr, &viewport) {
        (Some(m), Some(_)) => Some(m.get_fractional_scale(&surface, &qh, ScaleData)),
        _ => None,
    };

    let layer = layer_shell.create_layer_surface(&qh, surface, Layer::Overlay, Some("vimforall"), None);
    layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
    layer.set_exclusive_zone(-1);
    layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
    layer.set_size(0, 0);
    layer.commit();

    let mut app = App {
        registry_state: RegistryState::new(&globals),
        seat_state: SeatState::new(&globals, &qh),
        output_state: OutputState::new(&globals, &qh),
        pool: SlotPool::new(1920 * 1080 * 4, &shm)?,
        shm,
        layer: Some(layer),
        viewport,
        fscale,
        keyboard: None,
        output: None,
        width: 0,
        height: 0,
        scale120: 120,
        configured: false,
        text: Text::load()?,
        grid: Grid { cells: vec![] },
        mode: Mode::Grid,
        typed: String::new(),
        last_time: 0,
        result: None,
        exit: false,
        opts,
    };

    while !app.exit {
        queue.blocking_dispatch(&mut app)?;
    }

    let Some(click) = app.result else { return Ok(()) };

    // Unmap the overlay first so the click lands on the window underneath.
    if let Some(fs) = app.fscale.take() {
        fs.destroy();
    }
    if let Some(vp) = app.viewport.take() {
        vp.destroy();
    }
    drop(app.layer.take());
    queue.roundtrip(&mut app)?;
    std::thread::sleep(Duration::from_millis(30));

    let vptr = if vptr_mgr.version() >= 2 {
        vptr_mgr.create_virtual_pointer_with_output(None, app.output.as_ref(), &qh, Noop)
    } else {
        vptr_mgr.create_virtual_pointer(None, &qh, Noop)
    };
    let t = app.last_time;
    let (w, h) = (app.width.max(1), app.height.max(1));
    let x = (click.x.round() as u32).min(w - 1);
    let y = (click.y.round() as u32).min(h - 1);
    vptr.motion_absolute(t, x, y, w, h);
    vptr.frame();
    queue.roundtrip(&mut app)?;
    std::thread::sleep(Duration::from_millis(10));
    for _ in 0..click.count {
        vptr.button(t, click.button, wl_pointer::ButtonState::Pressed);
        vptr.frame();
        vptr.button(t, click.button, wl_pointer::ButtonState::Released);
        vptr.frame();
        queue.roundtrip(&mut app)?;
    }
    vptr.destroy();
    queue.roundtrip(&mut app)?;
    Ok(())
}

struct App {
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    shm: Shm,
    pool: SlotPool,
    layer: Option<LayerSurface>,
    viewport: Option<WpViewport>,
    fscale: Option<WpFractionalScaleV1>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    output: Option<wl_output::WlOutput>,
    /// Logical size of the overlay.
    width: u32,
    height: u32,
    /// Preferred scale in 120ths (fractional-scale-v1).
    scale120: u32,
    configured: bool,
    text: Text,
    grid: Grid,
    mode: Mode,
    typed: String,
    last_time: u32,
    result: Option<Click>,
    exit: bool,
    opts: Opts,
}

impl App {
    fn cell_size(&self) -> f64 {
        self.grid.cells.first().map_or(self.opts.cell, |c| c.w.min(c.h))
    }

    fn on_key(&mut self, ev: &KeyEvent) {
        self.last_time = ev.time;
        if ev.keysym == Keysym::Escape {
            self.exit = true;
            return;
        }
        let ch = ev.utf8.as_deref().and_then(|s| s.chars().next());
        match self.mode {
            Mode::Grid => {
                if ev.keysym == Keysym::BackSpace {
                    self.typed.pop();
                } else if let Some(c) = ch.filter(|c| self.opts.alphabet.contains(&c.to_ascii_lowercase())) {
                    self.typed.push(c.to_ascii_lowercase());
                    if !self.grid.has_prefix(&self.typed) {
                        self.typed.pop();
                    } else if let Some((x, y)) = self.grid.find(&self.typed).map(|c| c.center()) {
                        if self.opts.instant || c.is_ascii_uppercase() {
                            self.click(x, y, BTN_LEFT, 1);
                            return;
                        }
                        self.mode = Mode::Refine { x, y };
                    }
                }
            }
            Mode::Refine { x, y } => {
                let big = (self.cell_size() / 4.0).max(4.0);
                let small = 2.0;
                let mv = |dx: f64, dy: f64| Mode::Refine { x: x + dx, y: y + dy };
                match (ev.keysym, ch) {
                    (Keysym::BackSpace, _) => {
                        self.mode = Mode::Grid;
                        self.typed.clear();
                    }
                    (Keysym::Return | Keysym::KP_Enter | Keysym::space, _) | (_, Some('f')) => {
                        self.click(x, y, BTN_LEFT, 1)
                    }
                    (_, Some('r')) => self.click(x, y, BTN_RIGHT, 1),
                    (_, Some('m')) => self.click(x, y, BTN_MIDDLE, 1),
                    (_, Some('d')) => self.click(x, y, BTN_LEFT, 2),
                    (_, Some('h')) => self.mode = mv(-big, 0.0),
                    (_, Some('l')) => self.mode = mv(big, 0.0),
                    (_, Some('k')) => self.mode = mv(0.0, -big),
                    (_, Some('j')) => self.mode = mv(0.0, big),
                    (_, Some('H')) => self.mode = mv(-small, 0.0),
                    (_, Some('L')) => self.mode = mv(small, 0.0),
                    (_, Some('K')) => self.mode = mv(0.0, -small),
                    (_, Some('J')) => self.mode = mv(0.0, small),
                    _ => {}
                }
                if let Mode::Refine { x, y } = &mut self.mode {
                    *x = x.clamp(0.0, self.width as f64 - 1.0);
                    *y = y.clamp(0.0, self.height as f64 - 1.0);
                }
            }
        }
        self.draw();
    }

    fn click(&mut self, x: f64, y: f64, button: u32, count: u32) {
        self.result = Some(Click { x, y, button, count });
        self.exit = true;
    }

    fn draw(&mut self) {
        let Some(layer) = self.layer.clone() else { return };
        if !self.configured || self.width == 0 || self.height == 0 {
            return;
        }
        let s = if self.viewport.is_some() { self.scale120 as f64 / 120.0 } else { 1.0 };
        let bw = (self.width as f64 * s).round() as i32;
        let bh = (self.height as f64 * s).round() as i32;
        let Ok((buffer, buf)) = self.pool.create_buffer(bw, bh, bw * 4, wl_shm::Format::Argb8888) else {
            eprintln!("vimforall: failed to allocate buffer");
            self.exit = true;
            return;
        };

        let mut cv = Canvas { buf, w: bw, h: bh };
        cv.clear(BACKDROP);
        let text = &mut self.text;
        let font_px = (14.0 * s) as f32;

        match self.mode {
            Mode::Grid => {
                for cell in &self.grid.cells {
                    cv.rect(cell.x * s, cell.y * s, cell.w * s, 1.0, GRID_LINE);
                    cv.rect(cell.x * s, cell.y * s, 1.0, cell.h * s, GRID_LINE);
                    if !cell.label.starts_with(&self.typed) {
                        continue;
                    }
                    let tw = text.width(&cell.label, font_px) as f64;
                    let th = (text.ascent(font_px) + text.descent(font_px)) as f64;
                    let pad = 3.0 * s;
                    let (cx, cy) = cell.center();
                    let bx = cx * s - tw / 2.0 - pad;
                    let by = cy * s - th / 2.0 - pad / 2.0;
                    cv.rect(bx, by, tw + pad * 2.0, th + pad, LABEL_BG);
                    let n = self.typed.len();
                    let adv = cv.text(text, &cell.label[..n], font_px, bx + pad, by + pad / 2.0, LABEL_TYPED);
                    cv.text(text, &cell.label[n..], font_px, bx + pad + adv, by + pad / 2.0, LABEL_FG);
                }
            }
            Mode::Refine { x, y } => {
                let (px, py) = (x * s, y * s);
                cv.rect(0.0, py.floor(), bw as f64, 1.0 * s, CROSS & 0x55ffffff);
                cv.rect(px.floor(), 0.0, 1.0 * s, bh as f64, CROSS & 0x55ffffff);
                let r = 6.0 * s;
                cv.rect(px - r, py - r, r * 2.0, r * 2.0, CROSS);
                let help = "hjkl move  HJKL fine  space click  r right  m middle  d double  bksp back  esc quit";
                let tw = text.width(help, font_px) as f64;
                let th = (text.ascent(font_px) + text.descent(font_px)) as f64;
                let pad = 8.0 * s;
                let bx = (bw as f64 - tw) / 2.0 - pad;
                let by = bh as f64 - th - pad * 4.0;
                cv.rect(bx, by, tw + pad * 2.0, th + pad * 2.0, HELP_BG);
                cv.text(text, help, font_px, bx + pad, by + pad, HELP_FG);
            }
        }

        let surface = layer.wl_surface();
        surface.damage_buffer(0, 0, bw, bh);
        if let Some(vp) = &self.viewport {
            vp.set_destination(self.width as i32, self.height as i32);
        }
        if buffer.attach_to(surface).is_err() {
            self.exit = true;
            return;
        }
        layer.commit();
    }
}

/// User data for objects whose events we ignore.
struct Noop;
impl<I: Proxy> Dispatch2<I, App> for Noop {
    fn event(&self, _: &mut App, _: &I, _: I::Event, _: &Connection, _: &QueueHandle<App>) {}
}

struct ScaleData;
impl Dispatch2<WpFractionalScaleV1, App> for ScaleData {
    fn event(
        &self,
        app: &mut App,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            if scale != app.scale120 {
                app.scale120 = scale;
                app.draw();
            }
        }
    }
}

impl CompositorHandler for App {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, factor: i32) {
        // Fallback when fractional-scale is unavailable but the viewporter is.
        if self.fscale.is_none() && self.viewport.is_some() {
            self.scale120 = factor.max(1) as u32 * 120;
            self.draw();
        }
    }
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, output: &wl_output::WlOutput) {
        self.output = Some(output.clone());
    }
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for App {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        self.exit = true;
    }

    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface, cfg: LayerSurfaceConfigure, _: u32) {
        let (w, h) = cfg.new_size;
        if w == 0 || h == 0 {
            return;
        }
        if (w, h) != (self.width, self.height) {
            self.width = w;
            self.height = h;
            self.grid = Grid::new(w as f64, h as f64, self.opts.cell, &self.opts.alphabet);
            self.typed.clear();
        }
        self.configured = true;
        self.draw();
    }
}

impl SeatHandler for App {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
    fn new_capability(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat, cap: Capability) {
        if cap == Capability::Keyboard && self.keyboard.is_none() {
            self.keyboard = self.seat_state.get_keyboard(qh, &seat, None).ok();
        }
    }
    fn remove_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat, cap: Capability) {
        if cap == Capability::Keyboard {
            if let Some(k) = self.keyboard.take() {
                k.release();
            }
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl KeyboardHandler for App {
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32, _: &[u32], _: &[Keysym]) {}
    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32) {}
    fn press_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, event: KeyEvent) {
        self.on_key(&event);
    }
    fn repeat_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, event: KeyEvent) {
        if matches!(self.mode, Mode::Refine { .. }) {
            self.on_key(&event);
        }
    }
    fn release_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: KeyEvent) {}
    fn update_modifiers(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: Modifiers, _: RawModifiers, _: u32) {}
}

impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

delegate_registry!(App);

impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

smithay_client_toolkit::delegate_dispatch2!(App);
