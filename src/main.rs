mod capture;
mod detect;
mod render;
mod targets;

use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, Region},
    delegate_registry,
    dispatch2::Dispatch2,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        Capability, SeatHandler, SeatState,
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers},
        pointer::{PointerEvent, PointerEventKind, PointerHandler},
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
    Connection, EventQueue, Proxy, QueueHandle,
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
use wayland_protocols_wlr::{
    screencopy::v1::client::zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
    virtual_pointer::v1::client::{
        zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1,
        zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
    },
};

use capture::{CaptureState, FrameData};
use render::{Canvas, Text};
use targets::Target;

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const BTN_MIDDLE: u32 = 0x112;

// Colors (0xAARRGGBB).
const GRID_BACKDROP: u32 = 0x22_11111b;
const GRID_LINE: u32 = 0x18_cdd6f4;
const LABEL_SHADOW: u32 = 0x90_11111b;
const LABEL_BG: u32 = 0xf2_f9e2af;
const LABEL_FG: u32 = 0xff_11111b;
const LABEL_TYPED: u32 = 0xff_a08c50;
const CROSS: u32 = 0xdd_f38ba8;
const HELP_BG: u32 = 0xe6_1e1e2e;
const HELP_FG: u32 = 0xff_cdd6f4;
const SCROLL_DOT: u32 = 0xdd_89b4fa;

// Key repeat for nudging/scrolling (the compositor only reports key down/up).
const REPEAT_DELAY: Duration = Duration::from_millis(220);
const REPEAT_INTERVAL: Duration = Duration::from_millis(35);

const USAGE: &str = "\
vimforall - click anything with the keyboard

USAGE: vimforall [OPTIONS]

OPTIONS:
  --grid           start in grid mode instead of hint mode
  --scroll         scroll the main area (screen center) with the keyboard
  --scroll-pick    like --scroll, but pick the spot to scroll first
  --instant        always click as soon as a label is typed
  --cell <PX>      grid cell size in logical pixels (default 48)
  --alphabet <S>   label characters (default asdfghjklqwertyuiopzxcvbnm)
  --dump <FILE>    save a PNG of the screen with detected targets and exit
  -h, --help       show this help

KEYS (hints):   type a label to click it, last letter UPPERCASE to refine first,
                Space uses the current pointer position,
                Tab switches to grid, Backspace undo, Esc quit
KEYS (grid):    type a label to jump there and refine, UPPERCASE last letter clicks
KEYS (refine):  hjkl nudge, HJKL nudge 2px, Space/Enter/f left click,
                r right click, m middle click, d double click,
                s scroll here, Backspace back, Esc quit
KEYS (scroll):  j/k down/up, h/l left/right, d/u half page, gg/G top/bottom,
                p (or Backspace) pick a different spot, Esc/q quit";

struct Opts {
    grid: bool,
    scroll: bool,
    /// With `scroll`: choose the spot first instead of using the screen center.
    scroll_pick: bool,
    instant: bool,
    cell: f64,
    alphabet: Vec<char>,
    dump: Option<String>,
}

fn parse_args() -> Result<Opts> {
    let mut opts = Opts {
        grid: false,
        scroll: false,
        scroll_pick: false,
        instant: false,
        cell: 48.0,
        alphabet: targets::DEFAULT_ALPHABET.chars().collect(),
        dump: None,
    };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--grid" => opts.grid = true,
            "--scroll" => opts.scroll = true,
            "--scroll-pick" => {
                opts.scroll = true;
                opts.scroll_pick = true;
            }
            "--instant" => opts.instant = true,
            "--cell" => opts.cell = args.next().context("--cell needs a value")?.parse()?,
            "--dump" => opts.dump = Some(args.next().context("--dump needs a file")?),
            "--alphabet" => {
                let s = args.next().context("--alphabet needs a value")?;
                let mut chars: Vec<char> = s.to_lowercase().chars().collect();
                chars.sort();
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

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Hints,
    Grid,
}

#[derive(Clone, Copy)]
enum Mode {
    Select,
    Refine { x: f64, y: f64 },
    /// Wheel events go to (x, y); the overlay lets the pointer through.
    Scroll { x: f64, y: f64, pending_g: bool },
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

/// Name of niri's focused output, if niri is running.
fn niri_focused_output() -> Option<String> {
    let out = std::process::Command::new("niri")
        .args(["msg", "--json", "focused-output"])
        .output()
        .ok()?;
    let s = String::from_utf8(out.stdout).ok()?;
    let rest = &s[s.find("\"name\":\"")? + 8..];
    Some(rest[..rest.find('"')?].to_string())
}

fn run() -> Result<()> {
    let opts = parse_args()?;
    let conn = Connection::connect_to_env().context("not running under Wayland?")?;
    let (globals, mut queue) = registry_queue_init(&conn)?;
    let qh = queue.handle();

    let compositor = CompositorState::bind(&globals, &qh).context("wl_compositor missing")?;
    let layer_shell = LayerShell::bind(&globals, &qh).context("compositor lacks wlr-layer-shell")?;
    let shm = Shm::bind(&globals, &qh).context("wl_shm missing")?;
    let vptr_mgr: Option<ZwlrVirtualPointerManagerV1> = globals.bind(&qh, 1..=2, Noop).ok();
    let copy_mgr: Option<ZwlrScreencopyManagerV1> = globals.bind(&qh, 1..=3, Noop).ok();
    let viewporter: Option<WpViewporter> = globals.bind(&qh, 1..=1, Noop).ok();
    let frac_mgr: Option<WpFractionalScaleManagerV1> = globals.bind(&qh, 1..=1, Noop).ok();
    if vptr_mgr.is_none() && opts.dump.is_none() {
        bail!("compositor lacks wlr-virtual-pointer, cannot click");
    }

    let mut app = App {
        registry_state: RegistryState::new(&globals),
        seat_state: SeatState::new(&globals, &qh),
        output_state: OutputState::new(&globals, &qh),
        pool: SlotPool::new(1920 * 1080 * 4, &shm)?,
        shm,
        cap: CaptureState::new(opts.dump.is_some()),
        layer: None,
        viewport: None,
        fscale: None,
        keyboard: None,
        pointer: None,
        pointer_pos: None,
        vptr: None,
        empty_region: Region::new(&compositor).ok(),
        held: None,
        time_base: (0, Instant::now()),
        output: None,
        width: 0,
        height: 0,
        scale120: 120,
        configured: false,
        text: Text::load()?,
        kind: if opts.grid { Kind::Grid } else { Kind::Hints },
        hints: vec![],
        targets: vec![],
        mode: Mode::Select,
        typed: String::new(),
        result: None,
        exit: false,
        opts,
    };
    queue.roundtrip(&mut app)?;
    queue.roundtrip(&mut app)?;

    // The output to work on: niri's focused one, else the first.
    let focused = niri_focused_output();
    let outputs: Vec<_> = app.output_state.outputs().collect();
    let output = outputs
        .iter()
        .find(|o| focused.is_some() && app.output_state.info(o).and_then(|i| i.name) == focused)
        .or(outputs.first())
        .cloned()
        .context("no outputs")?;
    let (lw, lh) = app
        .output_state
        .info(&output)
        .and_then(|i| i.logical_size)
        .context("output has no logical size")?;
    app.output = Some(output.clone());

    if app.kind == Kind::Hints || app.opts.dump.is_some() {
        match &copy_mgr {
            Some(mgr) => detect_targets(&mut app, &mut queue, mgr, &output, lw, lh)?,
            None => eprintln!("vimforall: no wlr-screencopy, falling back to grid"),
        }
        if app.hints.is_empty() {
            app.kind = Kind::Grid;
        }
    }
    if app.opts.dump.is_some() {
        return Ok(());
    }

    let vptr_mgr = vptr_mgr.expect("checked above");
    app.vptr = Some(if vptr_mgr.version() >= 2 {
        vptr_mgr.create_virtual_pointer_with_output(None, Some(&output), &qh, Noop)
    } else {
        vptr_mgr.create_virtual_pointer(None, &qh, Noop)
    });

    let surface = compositor.create_surface(&qh);
    app.viewport = viewporter.as_ref().map(|v| v.get_viewport(&surface, &qh, Noop));
    if let (Some(m), Some(_)) = (&frac_mgr, &app.viewport) {
        app.fscale = Some(m.get_fractional_scale(&surface, &qh, ScaleData));
    }
    let layer = layer_shell.create_layer_surface(&qh, surface, Layer::Overlay, Some("vimforall"), Some(&output));
    layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
    layer.set_exclusive_zone(-1);
    layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
    layer.set_size(0, 0);
    layer.commit();
    app.layer = Some(layer);

    while !app.exit {
        let timeout = app.held.as_ref().map(|(_, at)| at.saturating_duration_since(Instant::now()));
        dispatch_timeout(&mut queue, &mut app, timeout)?;
        if let Some((ev, at)) = app.held.clone() {
            if Instant::now() >= at && !app.exit {
                app.held = Some((ev.clone(), at + REPEAT_INTERVAL));
                app.on_key(&ev);
            }
        }
        queue.flush()?;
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

    let vptr = app.vptr.take().expect("created above");
    let t = app.now_ms();
    let (w, h) = (app.width.max(1), app.height.max(1));
    let x = (click.x.round().max(0.0) as u32).min(w - 1);
    let y = (click.y.round().max(0.0) as u32).min(h - 1);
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

/// Like `blocking_dispatch`, but gives up waiting after `timeout`.
fn dispatch_timeout(queue: &mut EventQueue<App>, app: &mut App, timeout: Option<Duration>) -> Result<()> {
    queue.flush()?;
    queue.dispatch_pending(app)?;
    if let Some(guard) = queue.prepare_read() {
        let mut pfd = libc::pollfd {
            fd: guard.connection_fd().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let ms = timeout.map_or(-1, |d| d.as_millis().clamp(0, i32::MAX as u128) as i32);
        // SAFETY: one valid pollfd, count 1.
        if unsafe { libc::poll(&mut pfd, 1, ms) } > 0 {
            match guard.read() {
                Ok(_) => {}
                Err(wayland_client::backend::WaylandError::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
    queue.dispatch_pending(app)?;
    Ok(())
}

/// Screenshots `output`, finds clickable-looking things and stores them as hint targets.
fn detect_targets(
    app: &mut App,
    queue: &mut EventQueue<App>,
    mgr: &ZwlrScreencopyManagerV1,
    output: &wl_output::WlOutput,
    lw: i32,
    lh: i32,
) -> Result<()> {
    let qh = queue.handle();
    let t0 = std::time::Instant::now();
    let debug = std::env::var_os("VIMFORALL_DEBUG").is_some();
    mgr.capture_output(0, output, &qh, FrameData);
    while !app.cap.done {
        queue.blocking_dispatch(app)?;
    }
    let Some(shot) = app.cap.shot.take() else {
        eprintln!("vimforall: screen capture failed, falling back to grid");
        return Ok(());
    };
    let scale = shot.w as f64 / lw.max(1) as f64;
    let rects = detect::detect(&detect::Gray { data: &shot.gray, w: shot.w, h: shot.h }, scale);
    let logical: Vec<_> = rects
        .iter()
        .map(|r| (r.x as f64 / scale, r.y as f64 / scale, r.w as f64 / scale, r.h as f64 / scale))
        .filter(|&(x, y, _, _)| x < lw as f64 && y < lh as f64)
        .collect();
    app.hints = targets::from_rects(&logical, &app.opts.alphabet);
    if debug {
        eprintln!("capture+detect: {:?}, {} targets", t0.elapsed(), app.hints.len());
    }

    if let (Some(path), Some(mut rgb)) = (&app.opts.dump, shot.rgb) {
        for r in &rects {
            outline_rgb(&mut rgb, shot.w, shot.h, r);
        }
        let file = std::fs::File::create(path).with_context(|| format!("cannot create {path}"))?;
        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), shot.w as u32, shot.h as u32);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header()?.write_image_data(&rgb)?;
        println!("{} targets -> {path}", rects.len());
    }
    Ok(())
}

fn outline_rgb(rgb: &mut [u8], w: usize, h: usize, r: &detect::Rect) {
    let mut put = |x: i32, y: i32| {
        if x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h {
            let i = (y as usize * w + x as usize) * 3;
            rgb[i..i + 3].copy_from_slice(&[255, 40, 80]);
        }
    };
    for x in r.x - 1..=r.x + r.w {
        put(x, r.y - 1);
        put(x, r.y + r.h);
    }
    for y in r.y - 1..=r.y + r.h {
        put(r.x - 1, y);
        put(r.x + r.w, y);
    }
}

struct App {
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    shm: Shm,
    pool: SlotPool,
    cap: CaptureState,
    layer: Option<LayerSurface>,
    viewport: Option<WpViewport>,
    fscale: Option<WpFractionalScaleV1>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<wl_pointer::WlPointer>,
    /// Pointer position over the overlay, in logical coordinates.
    pointer_pos: Option<(f64, f64)>,
    vptr: Option<ZwlrVirtualPointerV1>,
    /// Lets pointer events through the overlay in scroll mode.
    empty_region: Option<Region>,
    /// Key being held for auto-repeat, and when it fires next.
    held: Option<(KeyEvent, Instant)>,
    /// Last real key event time (compositor ms) and when we got it.
    time_base: (u32, Instant),
    output: Option<wl_output::WlOutput>,
    /// Logical size of the overlay.
    width: u32,
    height: u32,
    /// Preferred scale in 120ths (fractional-scale-v1).
    scale120: u32,
    configured: bool,
    text: Text,
    kind: Kind,
    /// Detected targets (empty if detection failed or found nothing).
    hints: Vec<Target>,
    /// What is currently shown: `hints` or a grid.
    targets: Vec<Target>,
    mode: Mode,
    typed: String,
    result: Option<Click>,
    exit: bool,
    opts: Opts,
}

impl App {
    fn rebuild_targets(&mut self) {
        self.typed.clear();
        self.targets = match self.kind {
            Kind::Hints => self.hints.clone(),
            Kind::Grid => targets::grid(self.width as f64, self.height as f64, self.opts.cell, &self.opts.alphabet),
        };
    }

    /// Compositor-style millisecond timestamp for synthesized pointer events.
    fn now_ms(&self) -> u32 {
        let (base, at) = self.time_base;
        base.wrapping_add(at.elapsed().as_millis() as u32)
    }

    /// Keys that auto-repeat while held in the current mode.
    fn repeats(&self, ev: &KeyEvent) -> bool {
        let ch = ev.utf8.as_deref().and_then(|s| s.chars().next());
        match self.mode {
            Mode::Select => false,
            Mode::Refine { .. } => matches!(ch, Some('h' | 'j' | 'k' | 'l' | 'H' | 'J' | 'K' | 'L')),
            Mode::Scroll { .. } => matches!(ch, Some('h' | 'j' | 'k' | 'l' | 'd' | 'u' | 'J' | 'K')),
        }
    }

    fn enter_scroll(&mut self, x: f64, y: f64) {
        self.mode = Mode::Scroll { x, y, pending_g: false };
        // Commit the pass-through input region before moving the pointer,
        // so the compositor gives pointer focus to the window underneath.
        self.draw();
        let t = self.now_ms();
        let (w, h) = (self.width.max(1), self.height.max(1));
        if let Some(v) = &self.vptr {
            v.motion_absolute(t, (x.max(0.0) as u32).min(w - 1), (y.max(0.0) as u32).min(h - 1), w, h);
            v.frame();
        }
    }

    /// Sends `notches` wheel clicks (positive = down/right).
    fn scroll(&mut self, axis: wl_pointer::Axis, notches: i32) {
        let t = self.now_ms();
        let Some(v) = &self.vptr else { return };
        let mut left = notches;
        while left != 0 {
            // Small chunks: some apps cap how far a single event can scroll.
            let n = left.clamp(-5, 5);
            v.axis_source(wl_pointer::AxisSource::Wheel);
            v.axis_discrete(t, axis, 15.0 * n as f64, n);
            v.frame();
            left -= n;
        }
    }

    fn on_key(&mut self, ev: &KeyEvent) {
        if ev.keysym == Keysym::Escape {
            self.exit = true;
            return;
        }
        let ch = ev.utf8.as_deref().and_then(|s| s.chars().next());
        match self.mode {
            Mode::Select => {
                if ev.keysym == Keysym::Tab || ev.keysym == Keysym::ISO_Left_Tab {
                    if !self.hints.is_empty() {
                        self.kind = if self.kind == Kind::Hints { Kind::Grid } else { Kind::Hints };
                        self.rebuild_targets();
                    }
                } else if ev.keysym == Keysym::BackSpace {
                    self.typed.pop();
                } else if ev.keysym == Keysym::space {
                    let (x, y) = self
                        .pointer_pos
                        .unwrap_or((self.width as f64 / 2.0, self.height as f64 / 2.0));
                    if self.opts.scroll {
                        self.enter_scroll(x, y);
                    } else {
                        self.mode = Mode::Refine { x, y };
                    }
                } else if let Some(c) = ch.filter(|c| self.opts.alphabet.contains(&c.to_ascii_lowercase())) {
                    self.typed.push(c.to_ascii_lowercase());
                    if !targets::has_prefix(&self.targets, &self.typed) {
                        self.typed.pop();
                    } else if let Some((x, y)) = targets::find(&self.targets, &self.typed).map(|t| t.center()) {
                        if self.opts.scroll {
                            self.enter_scroll(x, y);
                            return;
                        }
                        // Shift flips the default: hints click, grid refines.
                        let click_now = self.opts.instant
                            || (self.kind == Kind::Hints) != c.is_ascii_uppercase();
                        if click_now {
                            self.click(x, y, BTN_LEFT, 1);
                            return;
                        }
                        self.mode = Mode::Refine { x, y };
                    }
                }
            }
            Mode::Refine { x, y } => {
                let big = 12.0;
                let small = 2.0;
                let mv = |dx: f64, dy: f64| Mode::Refine { x: x + dx, y: y + dy };
                match (ev.keysym, ch) {
                    (Keysym::BackSpace, _) => {
                        self.mode = Mode::Select;
                        self.typed.clear();
                    }
                    (Keysym::Return | Keysym::KP_Enter | Keysym::space, _) | (_, Some('f')) => {
                        self.click(x, y, BTN_LEFT, 1)
                    }
                    (_, Some('r')) => self.click(x, y, BTN_RIGHT, 1),
                    (_, Some('m')) => self.click(x, y, BTN_MIDDLE, 1),
                    (_, Some('d')) => self.click(x, y, BTN_LEFT, 2),
                    (_, Some('s')) => {
                        self.enter_scroll(x, y);
                        return;
                    }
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
            Mode::Scroll { pending_g, .. } => {
                use wl_pointer::Axis::{HorizontalScroll as H, VerticalScroll as V};
                let mut g = false;
                match (ev.keysym, ch) {
                    (Keysym::BackSpace, _) | (_, Some('p')) => {
                        self.mode = Mode::Select;
                        self.typed.clear();
                    }
                    (_, Some('q')) => self.exit = true,
                    (_, Some('j')) => self.scroll(V, 1),
                    (_, Some('k')) => self.scroll(V, -1),
                    (_, Some('J')) => self.scroll(V, 3),
                    (_, Some('K')) => self.scroll(V, -3),
                    (_, Some('l')) => self.scroll(H, 1),
                    (_, Some('h')) => self.scroll(H, -1),
                    (_, Some('d')) => self.scroll(V, 5),
                    (_, Some('u')) => self.scroll(V, -5),
                    (_, Some('G')) => self.scroll(V, 200),
                    (_, Some('g')) if pending_g => self.scroll(V, -200),
                    (_, Some('g')) => g = true,
                    _ => {}
                }
                if let Mode::Scroll { pending_g, .. } = &mut self.mode {
                    *pending_g = g;
                }
            }
        }
        if !self.exit {
            self.draw();
        }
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
        let text = &mut self.text;
        let font_px = (11.5 * s) as f32;
        let th = (text.ascent(font_px) + text.descent(font_px)) as f64;
        let (pad_x, pad_y) = (3.0 * s, 1.0 * s);

        match self.mode {
            Mode::Select => {
                cv.clear(if self.kind == Kind::Grid { GRID_BACKDROP } else { 0 });
                for t in &self.targets {
                    if self.kind == Kind::Grid {
                        cv.rect(t.x * s, t.y * s, t.w * s, 1.0, GRID_LINE);
                        cv.rect(t.x * s, t.y * s, 1.0, t.h * s, GRID_LINE);
                    }
                    if !t.label.starts_with(&self.typed) {
                        continue;
                    }
                    let tw = text.width(&t.label, font_px) as f64;
                    let (pw, ph) = (tw + pad_x * 2.0, th + pad_y * 2.0);
                    let (cx, cy) = t.center();
                    let bx = match self.kind {
                        Kind::Grid => cx * s - pw / 2.0,
                        Kind::Hints => t.x * s - 2.0 * s,
                    }
                    .clamp(0.0, (bw as f64 - pw).max(0.0));
                    let by = (cy * s - ph / 2.0).clamp(0.0, (bh as f64 - ph).max(0.0));
                    cv.rounded_rect(bx - s, by - s, pw + 2.0 * s, ph + 2.0 * s, 4.0 * s, LABEL_SHADOW);
                    cv.rounded_rect(bx, by, pw, ph, 3.0 * s, LABEL_BG);
                    let n = self.typed.len();
                    let adv = cv.text(text, &t.label[..n], font_px, bx + pad_x, by + pad_y, LABEL_TYPED);
                    cv.text(text, &t.label[n..], font_px, bx + pad_x + adv, by + pad_y, LABEL_FG);
                }
            }
            Mode::Scroll { x, y, .. } => {
                cv.clear(0);
                let r = 4.0 * s;
                cv.rounded_rect(x * s - r, y * s - r, r * 2.0, r * 2.0, r, SCROLL_DOT);
                let help = "SCROLL   j/k · h/l · d/u · gg/G · p pick spot · esc quit";
                let tw = text.width(help, font_px) as f64;
                let pad = 7.0 * s;
                let bx = bw as f64 - tw - pad * 2.0 - 16.0 * s;
                let by = bh as f64 - th - pad * 2.0 - 16.0 * s;
                cv.rounded_rect(bx, by, tw + pad * 2.0, th + pad * 2.0, 6.0 * s, HELP_BG);
                cv.text(text, help, font_px, bx + pad, by + pad, HELP_FG);
            }
            Mode::Refine { x, y } => {
                cv.clear(0);
                let (px, py) = (x * s, y * s);
                cv.rect(0.0, py.floor(), bw as f64, s, CROSS & 0x60ffffff);
                cv.rect(px.floor(), 0.0, s, bh as f64, CROSS & 0x60ffffff);
                let r = 5.0 * s;
                cv.rounded_rect(px - r, py - r, r * 2.0, r * 2.0, r, CROSS);
                let help = "hjkl move · HJKL fine · space click · r right · m middle · d double · s scroll · bksp back · esc quit";
                let tw = text.width(help, font_px) as f64;
                let pad = 8.0 * s;
                let bx = (bw as f64 - tw) / 2.0 - pad;
                let by = bh as f64 - th - pad * 4.0;
                cv.rounded_rect(bx, by, tw + pad * 2.0, th + pad * 2.0, 6.0 * s, HELP_BG);
                cv.text(text, help, font_px, bx + pad, by + pad, HELP_FG);
            }
        }

        let surface = layer.wl_surface();
        match (self.mode, &self.empty_region) {
            (Mode::Scroll { .. }, Some(r)) => surface.set_input_region(Some(r.wl_region())),
            _ => surface.set_input_region(None),
        }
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
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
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
            self.rebuild_targets();
        }
        let first = !self.configured;
        self.configured = true;
        if first && self.opts.scroll && !self.opts.scroll_pick {
            // Default scroll target: the middle of the screen, i.e. the main content
            // of the focused window (niri keeps the focused column on screen).
            self.enter_scroll(self.width as f64 / 2.0, self.height as f64 / 2.0);
        } else {
            self.draw();
        }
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
        if cap == Capability::Pointer && self.pointer.is_none() {
            self.pointer = self.seat_state.get_pointer(qh, &seat).ok();
        }
    }
    fn remove_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat, cap: Capability) {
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

impl KeyboardHandler for App {
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32, _: &[u32], _: &[Keysym]) {}
    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32) {}
    fn press_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, event: KeyEvent) {
        self.time_base = (event.time, Instant::now());
        self.held = self.repeats(&event).then(|| (event.clone(), Instant::now() + REPEAT_DELAY));
        self.on_key(&event);
    }
    fn repeat_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: KeyEvent) {}
    fn release_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, event: KeyEvent) {
        if self.held.as_ref().is_some_and(|(h, _)| h.raw_code == event.raw_code) {
            self.held = None;
        }
    }
    fn update_modifiers(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: Modifiers, _: RawModifiers, _: u32) {}
}

impl PointerHandler for App {
    fn pointer_frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        let ours = self.layer.as_ref().map(|l| l.wl_surface().clone());
        for e in events {
            if Some(&e.surface) != ours.as_ref() {
                continue;
            }
            if let PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } = e.kind {
                self.pointer_pos = Some(e.position);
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
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

smithay_client_toolkit::delegate_dispatch2!(App);
