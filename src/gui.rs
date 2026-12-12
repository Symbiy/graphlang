//! Interactive windows built on the from-scratch X11 client.
//!
//! * `run` shows just the graph (used by `gl run` and exported executables).
//! * `run_editor` shows a code editor beside the graph with live preview.
//!
//! Graph controls: drag to pan, scroll to zoom at the cursor, arrows pan,
//! +/- zoom, `r` resets the view.
use crate::editor::{Editor, KeyResult};
use crate::input::{key_name, Input};
use crate::interp::{Interp, Value};
use std::collections::HashMap;
use crate::render::{default_view, draw_canvas, Canvas};
use crate::scene::{Color, SliderDef, View};
use crate::x11::{Event, Window};
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Debug, PartialEq)]
pub enum Action {
    None,
    Repaint,
    Redraw,
    Quit,
    /// A slider moved (its new value is in `State::sliders`).
    Slider,
}

pub struct State {
    pub view: View,
    pub home: View,
    pub w: u32,
    pub h: u32,
    /// Width of the editor pane on the left (0 when there is none).
    pub pane_w: u32,
    /// Whether plain `q`/Esc quit (disabled in the editor, where Ctrl+Q is used).
    pub quit_keys: bool,
    /// Program called lock_view(true): panning, zooming and resetting are disabled.
    pub locked: bool,
    /// Simulation paused (Space / F6).
    pub paused: bool,
    /// The program reads the keyboard (`key_down` ...): the window's own single-key shortcuts
    /// (q, Space, arrows, +/-, r) are switched off so they cannot fight the program. Esc and F6 stay.
    pub keys_captured: bool,
    /// Sliders declared by the program (drawn bottom-left over the graph).
    pub sliders: Vec<SliderDef>,
    sl_drag: Option<usize>,
    /// Logarithmic axes: panning and zooming happen in log space.
    pub xlog: bool,
    pub ylog: bool,
    drag: Option<(i16, i16, View)>,
}

impl State {
    pub fn new(view: View, w: u32, h: u32) -> Self {
        State { view, home: view, w, h, pane_w: 0, quit_keys: true, locked: false, paused: false, keys_captured: false, sliders: Vec::new(), sl_drag: None, xlog: false, ylog: false, drag: None }
    }

    /// Width in pixels of the graph area.
    pub fn gw(&self) -> u32 {
        self.w.saturating_sub(self.pane_w).max(1)
    }

    /// The view in "transformed" coordinates (natural log on logarithmic axes).
    fn tv(&self) -> View {
        let v = self.view;
        let t = |x: f64, log: bool| if log { x.max(1e-300).ln() } else { x };
        View { xmin: t(v.xmin, self.xlog), xmax: t(v.xmax, self.xlog), ymin: t(v.ymin, self.ylog), ymax: t(v.ymax, self.ylog) }
    }

    fn set_tv(&mut self, t: View) {
        let u = |x: f64, log: bool| if log { x.exp() } else { x };
        self.view = View { xmin: u(t.xmin, self.xlog), xmax: u(t.xmax, self.xlog), ymin: u(t.ymin, self.ylog), ymax: u(t.ymax, self.ylog) };
    }

    fn zoom_at(&mut self, cx: f64, cy: f64, f: f64) {
        let v = self.tv();
        let (xr, yr) = (v.xmax - v.xmin, v.ymax - v.ymin);
        let wx = v.xmin + cx / self.gw() as f64 * xr;
        let wy = v.ymax - cy / self.h as f64 * yr;
        self.set_tv(View {
            xmin: wx - (wx - v.xmin) * f,
            xmax: wx + (v.xmax - wx) * f,
            ymin: wy - (wy - v.ymin) * f,
            ymax: wy + (v.ymax - wy) * f,
        });
    }

    /// Graph coordinates under graph-relative pixel `(gx, gy)` (honours logarithmic axes).
    pub fn world_at(&self, gx: f64, gy: f64) -> (f64, f64) {
        let v = self.tv();
        let wx = v.xmin + gx / self.gw() as f64 * (v.xmax - v.xmin);
        let wy = v.ymax - gy / self.h as f64 * (v.ymax - v.ymin);
        let u = |x: f64, log: bool| if log { x.exp() } else { x };
        (u(wx, self.xlog), u(wy, self.ylog))
    }

    fn pan_frac(&mut self, fx: f64, fy: f64) {
        let v = self.tv();
        let (dx, dy) = ((v.xmax - v.xmin) * fx, (v.ymax - v.ymin) * fy);
        self.set_tv(View { xmin: v.xmin + dx, xmax: v.xmax + dx, ymin: v.ymin + dy, ymax: v.ymax + dy });
    }

    /// Which slider (if any) is under graph-relative pixel `(gx, gy)`.
    pub fn slider_at(&self, gx: i64, gy: i64) -> Option<usize> {
        let n = self.sliders.len();
        (0..n).find(|&i| {
            let y = slider_row_y(self.h, n, i);
            gy >= y && gy < y + SL_ROW && gx >= SL_X + SL_LABEL - 8 && gx <= SL_X + SL_LABEL + SL_TRACK + 8
        })
    }

    fn slider_set(&mut self, i: usize, gx: i64) {
        let t = ((gx - (SL_X + SL_LABEL)) as f64 / SL_TRACK as f64).clamp(0.0, 1.0);
        let sl = &mut self.sliders[i];
        let mut v = sl.min + t * (sl.max - sl.min);
        if sl.step > 0.0 {
            v = (sl.min + ((v - sl.min) / sl.step).round() * sl.step).clamp(sl.min, sl.max);
        }
        sl.value = v;
    }

    /// Move the editor/graph divider: the window keeps its size, the graph gets the rest.
    pub fn set_pane(&mut self, new_pane: u32) -> bool {
        let new_pane = new_pane.clamp(MIN_PANE, self.w.saturating_sub(MIN_GRAPH).max(MIN_PANE));
        if new_pane == self.pane_w {
            return false;
        }
        if !self.locked {
            let v = self.tv();
            let new_gw = self.w - new_pane;
            let xr = (v.xmax - v.xmin) * new_gw as f64 / self.gw() as f64;
            self.pane_w = new_pane;
            self.set_tv(View { xmin: v.xmin, xmax: v.xmin + xr, ymin: v.ymin, ymax: v.ymax });
        } else {
            self.pane_w = new_pane;
        }
        true
    }

    pub fn handle(&mut self, e: Event) -> Action {
        let pane = self.pane_w as i16;
        match e {
            Event::Close => Action::Quit,
            Event::Expose => Action::Repaint,
            Event::Resize(nw, nh) => {
                let (nw, nh) = (nw as u32, nh as u32);
                if (nw == self.w && nh == self.h) || nw <= self.pane_w || nh == 0 {
                    return Action::None;
                }
                if self.locked {
                    // the view is fixed in world units; the picture simply stretches
                    self.w = nw;
                    self.h = nh;
                    return Action::Redraw;
                }
                // keep the scale (pixels per unit) and the top-left corner
                let new_gw = nw - self.pane_w;
                let v = self.tv();
                let xr = (v.xmax - v.xmin) * new_gw as f64 / self.gw() as f64;
                let yr = (v.ymax - v.ymin) * nh as f64 / self.h as f64;
                self.set_tv(View { xmin: v.xmin, xmax: v.xmin + xr, ymin: v.ymax - yr, ymax: v.ymax });
                self.w = nw;
                self.h = nh;
                Action::Redraw
            }
            Event::Button { button: 1, x, y, press: true } if self.slider_at((x - pane) as i64, y as i64).is_some() => {
                let i = self.slider_at((x - pane) as i64, y as i64).unwrap();
                self.sl_drag = Some(i);
                self.slider_set(i, (x - pane) as i64);
                Action::Slider
            }
            Event::Motion { x, state, .. } if self.sl_drag.is_some() => {
                let i = self.sl_drag.unwrap();
                if state & 0x100 == 0 || i >= self.sliders.len() {
                    self.sl_drag = None;
                    return Action::None;
                }
                self.slider_set(i, (x - pane) as i64);
                Action::Slider
            }
            Event::Button { button: 1, press: false, .. } if self.sl_drag.is_some() => {
                self.sl_drag = None;
                Action::None
            }
            Event::Button { button: 1, .. } | Event::Button { button: 4 | 5, .. } | Event::Motion { .. } if self.locked => Action::None,
            Event::Button { button: 1, x, y, press } => {
                self.drag = if press { Some((x, y, self.tv())) } else { None };
                Action::None
            }
            Event::Button { button: b @ (4 | 5), x, y, press: true } => {
                self.zoom_at((x - pane) as f64, y as f64, if b == 4 { 0.8 } else { 1.25 });
                Action::Redraw
            }
            Event::Motion { x, y, state } => {
                if state & 0x100 == 0 {
                    self.drag = None;
                }
                if let Some((sx, sy, v0)) = self.drag {
                    let dx = (x - sx) as f64 * (v0.xmax - v0.xmin) / self.gw() as f64;
                    let dy = (y - sy) as f64 * (v0.ymax - v0.ymin) / self.h as f64;
                    self.set_tv(View { xmin: v0.xmin - dx, xmax: v0.xmax - dx, ymin: v0.ymin + dy, ymax: v0.ymax + dy });
                    return Action::Redraw;
                }
                Action::None
            }
            Event::Key { sym, pressed: true, .. } => {
                let (cx, cy) = (self.gw() as f64 / 2.0, self.h as f64 / 2.0);
                match sym {
                    0x71 if self.quit_keys && !self.keys_captured => Action::Quit,
                    0xff1b if self.quit_keys => Action::Quit,
                    0x20 | 0xffc3 if sym == 0xffc3 || !self.keys_captured => {
                        self.paused = !self.paused;
                        Action::Redraw
                    }
                    _ if self.locked || self.keys_captured => Action::None,
                    0x72 => {
                        self.view = self.home;
                        Action::Redraw
                    }
                    0x2b | 0x3d => {
                        self.zoom_at(cx, cy, 0.8);
                        Action::Redraw
                    }
                    0x2d => {
                        self.zoom_at(cx, cy, 1.25);
                        Action::Redraw
                    }
                    0xff51 => {
                        self.pan_frac(-0.1, 0.0);
                        Action::Redraw
                    }
                    0xff53 => {
                        self.pan_frac(0.1, 0.0);
                        Action::Redraw
                    }
                    0xff52 => {
                        self.pan_frac(0.0, 0.1);
                        Action::Redraw
                    }
                    0xff54 => {
                        self.pan_frac(0.0, -0.1);
                        Action::Redraw
                    }
                    _ => Action::None,
                }
            }
            _ => Action::None,
        }
    }
}

const SL_ROW: i64 = 26;
const SL_X: i64 = 14;
const SL_LABEL: i64 = 124;
const SL_TRACK: i64 = 170;
const SL_MARGIN: i64 = 12;

fn slider_row_y(h: u32, n: usize, i: usize) -> i64 {
    h as i64 - SL_MARGIN - (n - i) as i64 * SL_ROW
}

fn fmt_slider(v: f64, step: f64) -> String {
    let dec = if step > 0.0 { (-step.log10().floor()).clamp(0.0, 6.0) as usize } else { 3 };
    let s = format!("{:.*}", dec, v);
    if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s }
}

/// Draw the sliders over a graph canvas whose left edge is at `ox`.
fn draw_sliders(cv: &mut Canvas, sliders: &[SliderDef], ox: i64, h: u32) {
    let n = sliders.len();
    if n == 0 {
        return;
    }
    let top = slider_row_y(h, n, 0);
    cv.fill_rect_a(ox + 4, top - 4, SL_X + SL_LABEL + SL_TRACK + 14, n as i64 * SL_ROW + 8, Color(248, 248, 248), 0.88);
    for (i, sl) in sliders.iter().enumerate() {
        let y = slider_row_y(h, n, i);
        let label = format!("{} = {}", sl.name, fmt_slider(sl.value, sl.step));
        let clip = (ox, y, ox + SL_X + SL_LABEL - 4, y + SL_ROW);
        for (k, ch) in label.chars().enumerate() {
            cv.glyph(ox + SL_X + (k * 7) as i64, y + 6, ch, Color(40, 40, 40), clip);
        }
        let x0 = ox + SL_X + SL_LABEL;
        let t = ((sl.value - sl.min) / (sl.max - sl.min)).clamp(0.0, 1.0);
        let my = y + SL_ROW / 2;
        cv.fill_rect(x0, my - 2, SL_TRACK, 4, Color(205, 205, 205));
        cv.fill_rect(x0, my - 2, (SL_TRACK as f64 * t) as i64, 4, Color(70, 110, 200));
        cv.dot((x0 as f64 + SL_TRACK as f64 * t, my as f64), 7.0, Color(70, 110, 200), 1.0);
        cv.dot((x0 as f64 + SL_TRACK as f64 * t, my as f64), 3.0, Color(255, 255, 255), 1.0);
    }
}

/// Feed one window event into the program-visible input state. `keys_on` is false while the
/// keyboard belongs to the editor. `ox` is the left edge of the graph area.
fn feed_input(inp: &mut Input, e: &Event, st: &State, keys_on: bool, now: Instant) {
    let ox = st.pane_w as f64;
    let point = |inp: &mut Input, x: i16, y: i16| {
        let (gx, gy) = (x as f64 - ox, y as f64);
        let inside = gx >= 0.0 && gx < st.gw() as f64 && gy >= 0.0 && gy < st.h as f64;
        if inside {
            inp.set_pointer(st.world_at(gx, gy), (gx, gy), true);
        } else {
            let (w, px) = (inp.mouse, inp.mouse_px);
            inp.set_pointer(w, px, false);
        }
        inside
    };
    match *e {
        Event::Motion { x, y, .. } => {
            point(inp, x, y);
        }
        Event::Button { button, x, y, press } => {
            let inside = point(inp, x, y);
            // a release always counts (the drag may have left the graph); a press only inside it
            if inside || !press {
                inp.button(button, press);
            }
        }
        Event::Key { base, pressed, .. } => {
            if let Some(name) = key_name(base) {
                // releases always count, so a key can never get stuck by a focus change
                if keys_on || !pressed {
                    inp.key(name, pressed, now);
                }
            }
        }
        Event::Blur => inp.release_all(),
        _ => {}
    }
}

/// Block for the next event, or until `wake` elapses (then a harmless `Expose` is returned so the
/// caller can run its timers). `None` for `wake` means wait indefinitely.
fn wait_event(win: &mut Window, wake: Option<Duration>) -> Result<Option<Event>, String> {
    match wake {
        None => win.next_event(true),
        Some(d) => {
            let end = Instant::now() + d;
            loop {
                if let Some(e) = win.next_event(false)? {
                    return Ok(Some(e));
                }
                let now = Instant::now();
                if now >= end {
                    return Ok(Some(Event::Expose));
                }
                std::thread::sleep((end - now).min(Duration::from_millis(2)));
            }
        }
    }
}

/// Time until the next simulation tick is due (None when there is no running ticker).
fn tick_wake(hz: Option<f64>, paused: bool, last: Instant) -> Option<Duration> {
    let hz = hz?;
    if paused {
        return None;
    }
    Some(Duration::from_secs_f64(1.0 / hz).saturating_sub(last.elapsed()))
}

fn graph_frame(it: &mut Interp, st: &State) -> Vec<u8> {
    let mut cv = draw_canvas(it, st.view, st.w, st.h);
    if st.paused && it.ticker.is_some() {
        cv.label(cv.w as i64 - 24 * 7 - 16, 8, "paused - Space to resume", Color(255, 255, 255), Color(60, 60, 60));
    }
    draw_sliders(&mut cv, &st.sliders, 0, st.h);
    cv.to_bgra()
}

/// Open a window showing the interpreter's scene and run until it is closed.
pub type Rerun<'a> = &'a dyn Fn(&HashMap<String, f64>) -> Result<Interp, String>;

/// Open a window for the program's scene. `rerun` rebuilds the program with given slider values;
/// it is what makes sliders work in an exported executable.
pub fn run(it: &mut Interp, rerun: Option<Rerun>) -> Result<(), String> {
    let (w0, h0) = (it.scene.width as u16, it.scene.height as u16);
    let title = if it.scene.title.is_empty() { "GEPACS".to_string() } else { it.scene.title.clone() };
    let mut win = Window::open(&title, w0, h0)?;
    let mut st = State::new(default_view(&it.scene), w0 as u32, h0 as u32);
    st.locked = it.scene.lock_view;
    st.sliders = it.sliders.clone();
    st.xlog = it.scene.xlog;
    st.ylog = it.scene.ylog;
    let mut frame = graph_frame(it, &st);
    win.put_image(st.w, st.h, &frame)?;
    let mut last_tick = Instant::now();
    let mut inp = Input::default();
    loop {
        let hz = it.ticker.as_ref().map(|t| t.1);
        let wake = match (tick_wake(hz, st.paused, last_tick), inp.next_flush(Instant::now())) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let first = wait_event(&mut win, wake)?.ok_or("window closed")?;
        let mut evs = vec![first];
        while let Some(e) = win.next_event(false)? {
            evs.push(e);
        }
        let (mut redraw, mut repaint, mut slider_moved) = (false, false, false);
        let rev0 = inp.rev;
        for e in evs {
            feed_input(&mut inp, &e, &st, true, Instant::now());
            match st.handle(e) {
                Action::Quit => {
                    if let Some(err) = it.callback_err.take() {
                        eprintln!("warning: error while plotting: {err}");
                    }
                    return Ok(());
                }
                Action::Redraw => redraw = true,
                Action::Repaint => repaint = true,
                Action::Slider => slider_moved = true,
                Action::None => {}
            }
        }
        if slider_moved {
            redraw = true;
            if it.ticker.is_some() {
                // a running simulation keeps its state: the variable is just updated in place
                for sl in &st.sliders {
                    it.globals.assign(&sl.name, Value::Num(sl.value));
                }
            } else if let Some(rr) = rerun {
                let vals: HashMap<String, f64> = st.sliders.iter().map(|s| (s.name.clone(), s.value)).collect();
                match rr(&vals) {
                    Ok(n) => {
                        *it = n;
                        // keep the slider the mouse is holding
                        for (a, b) in st.sliders.iter_mut().zip(it.sliders.iter()) {
                            a.min = b.min;
                            a.max = b.max;
                            a.step = b.step;
                        }
                        if st.sliders.len() != it.sliders.len() {
                            st.sliders = it.sliders.clone();
                        }
                    }
                    Err(e) => eprintln!("{e}"),
                }
            }
        }
        inp.flush(Instant::now());
        it.input.sync_from(&inp);
        st.keys_captured = it.input.used_keys;
        if inp.rev != rev0 && it.input.uses_input() {
            redraw = true; // a program that reads the mouse/keys follows them even without a ticker
        }
        let mut ticked = false;
        if let Some(hz) = it.ticker.as_ref().map(|t| t.1) {
            let el = last_tick.elapsed().as_secs_f64();
            if st.paused {
                last_tick = Instant::now();
            } else if el >= 1.0 / hz {
                last_tick = Instant::now();
                if let Err(e) = it.tick(el.min(0.1)) {
                    eprintln!("ticker stopped: {e}");
                }
                redraw = true;
                ticked = true;
            }
        }
        if redraw {
            frame = graph_frame(it, &st);
        }
        // one-shot events (presses, releases, wheel) are seen by exactly one tick
        if ticked || it.ticker.is_none() {
            inp.clear_edges();
        }
        if redraw || repaint {
            win.put_image(st.w, st.h, &frame)?;
        }
    }
}

// ------------------------------------------------------------------------
// Editor + live preview
// ------------------------------------------------------------------------

pub const PANE_W: u32 = 440;
const MIN_PANE: u32 = 160;
const MIN_GRAPH: u32 = 160;
/// Pixels either side of the divider that grab the mouse.
const GRAB: i32 = 4;
const ERR: Color = Color(180, 30, 30);
const OUT: Color = Color(60, 60, 60);
const NOTE: Color = Color(30, 90, 160);

#[derive(PartialEq, Clone, Copy)]
enum Focus {
    Editor,
    Graph,
}

/// Run `src`. `live` runs are sandboxed (no file writes) and time-limited.
fn execute(src: &str, live: bool, base_dir: &std::path::Path, sliders: &HashMap<String, f64>) -> (Result<Interp, String>, String) {
    let mut it = Interp::new();
    it.slider_values = sliders.clone();
    it.base_dir = base_dir.to_path_buf();
    it.capture = Some(String::new());
    it.allow_side_effects = !live;
    it.deadline = if live { Some(Instant::now() + Duration::from_secs(1)) } else { None };
    let r = it.run(src);
    let out = it.capture.take().unwrap_or_default();
    it.deadline = None;
    match r {
        Ok(()) => (Ok(it), out),
        Err(e) => (Err(e), out),
    }
}

/// All editor-window logic, independent of X so it can be tested directly.
pub struct Session {
    pub st: State,
    pub ed: Editor,
    pub cur: Interp,
    focus: Focus,
    path: Option<PathBuf>,
    error: Option<String>,
    output: String,
    note: Option<String>,
    last_prog_view: Option<View>,
    graph: Option<Canvas>,
    live_sandbox: bool,
    run_pending: Option<bool>, // Some(live)
    need_graph: bool,
    repaint: bool,
    /// Text the window should place on the clipboard (set by Ctrl+C / Ctrl+X).
    pub clipboard_out: Option<String>,
    /// Set by Ctrl+V: the window should fetch the clipboard and send back `Event::Paste`.
    pub want_paste: bool,
    base_dir: PathBuf,
    editor_drag: bool,
    last_click: Option<(Instant, i16, i16)>,
    last_tick: Instant,
    /// Slider values by name; they survive edits and re-runs of the program.
    slider_vals: HashMap<String, f64>,
    pane_drag: bool,
    /// Scrollbar being dragged: true = vertical.
    bar_drag: Option<bool>,
    /// Live mouse/keyboard state for the program (copied into `cur.input` before each tick/draw).
    inp: Input,
}

impl Session {
    pub fn new(path: Option<PathBuf>, text: String) -> Session {
        let ed = Editor::new(&text);
        let mut s = Session {
            st: State::new(View { xmin: -10.0, xmax: 10.0, ymin: -6.0, ymax: 6.0 }, PANE_W + 900, 600),
            ed,
            cur: Interp::new(),
            focus: Focus::Editor,
            path,
            error: None,
            output: String::new(),
            note: None,
            last_prog_view: None,
            graph: None,
            live_sandbox: true,
            run_pending: None,
            need_graph: true,
            repaint: true,
            editor_drag: false,
            last_click: None,
            last_tick: Instant::now(),
            slider_vals: HashMap::new(),
            pane_drag: false,
            bar_drag: None,
            inp: Input::default(),
            clipboard_out: None,
            want_paste: false,
            base_dir: PathBuf::new(),
        };
        s.base_dir = s.path.as_ref().and_then(|p| p.parent().map(PathBuf::from)).unwrap_or_default();
        s.st.pane_w = PANE_W;
        s.st.quit_keys = false;
        s.run_now(true);
        // size the window from the program's size() the first time
        let (gw, gh) = (s.cur.scene.width, s.cur.scene.height);
        s.st.w = PANE_W + gw;
        s.st.h = gh.max(400);
        let v = default_view(&crate::scene::Scene { width: gw, height: s.st.h, xlog: s.cur.scene.xlog, ylog: s.cur.scene.ylog, ..Default::default() });
        s.st.view = s.cur.scene.view.unwrap_or(v);
        s.st.home = s.st.view;
        s
    }

    fn run_now(&mut self, live: bool) {
        let (res, out) = execute(&self.ed.text(), live, &self.base_dir, &self.slider_vals);
        self.live_sandbox = live;
        match res {
            Ok(it) => {
                self.error = None;
                self.st.locked = it.scene.lock_view;
                self.st.xlog = it.scene.xlog;
                self.st.ylog = it.scene.ylog;
                self.st.sliders = it.sliders.clone();
                if self.st.locked {
                    // a locked view always shows exactly what the program asked for
                    let v = it.scene.view.unwrap_or_else(|| {
                        default_view(&crate::scene::Scene { width: self.st.gw(), height: self.st.h, xlog: it.scene.xlog, ylog: it.scene.ylog, ..Default::default() })
                    });
                    self.st.view = v;
                    self.st.home = v;
                    self.last_prog_view = it.scene.view;
                } else {
                    match it.scene.view {
                        Some(v) if self.last_prog_view != Some(v) => {
                            self.st.view = v;
                            self.st.home = v;
                            self.last_prog_view = Some(v);
                        }
                        None => self.last_prog_view = None,
                        _ => {}
                    }
                }
                self.last_tick = Instant::now();
                self.cur = it; // keep the last good program on screen while typing breaks things
            }
            Err(e) => self.error = Some(e),
        }
        self.output = out;
        self.need_graph = true;
        self.repaint = true;
    }

    fn save(&mut self) {
        let p = self.path.get_or_insert_with(|| PathBuf::from("untitled.gl")).clone();
        self.note = Some(match std::fs::write(&p, self.ed.text()) {
            Ok(()) => format!("saved {}", p.display()),
            Err(e) => format!("could not save {}: {e}", p.display()),
        });
        self.repaint = true;
    }

    /// Feed one window event. Returns true when the window should close.
    pub fn on_event(&mut self, e: Event) -> bool {
        let pane = self.st.pane_w as i32;
        // the program sees the mouse over the graph and the keyboard while the graph has focus
        let rev0 = self.inp.rev;
        self.st.keys_captured = self.focus == Focus::Graph && self.cur.input.used_keys;
        feed_input(&mut self.inp, &e, &self.st, self.focus == Focus::Graph, Instant::now());
        if self.inp.rev != rev0 && self.cur.input.uses_input() && self.cur.ticker.is_none() {
            self.need_graph = true;
        }
        match &e {
            Event::Paste(text) => {
                self.ed.insert_text(text);
                self.note = None;
                self.run_pending = Some(true);
                self.repaint = true;
                return false;
            }
            Event::Key { sym, pressed: true, state, .. } => {
                let ctrl = state & 4 != 0;
                match *sym {
                    0x73 | 0x53 if ctrl => {
                        self.save();
                        return false;
                    }
                    0x71 | 0x51 if ctrl => return true,
                    0x63 | 0x43 | 0x78 | 0x58 if ctrl && self.focus == Focus::Editor => {
                        let cut = matches!(*sym, 0x78 | 0x58);
                        let t = self.ed.selected_text();
                        if !t.is_empty() {
                            self.clipboard_out = Some(t);
                            if cut {
                                self.ed.delete_selection();
                                self.note = None;
                                self.run_pending = Some(true);
                            }
                            self.repaint = true;
                        }
                        return false;
                    }
                    0x76 | 0x56 if ctrl && self.focus == Focus::Editor => {
                        self.want_paste = true;
                        return false;
                    }
                    // classic CUA aliases: Ctrl+Insert copy, Shift+Insert paste, Shift+Delete cut
                    0xff63 if self.focus == Focus::Editor && (ctrl || state & 1 != 0) => {
                        if ctrl {
                            let t = self.ed.selected_text();
                            if !t.is_empty() {
                                self.clipboard_out = Some(t);
                            }
                        } else {
                            self.want_paste = true;
                        }
                        return false;
                    }
                    0xffff if self.focus == Focus::Editor && state & 1 != 0 && self.ed.selection().is_some() => {
                        self.clipboard_out = Some(self.ed.selected_text());
                        self.ed.delete_selection();
                        self.note = None;
                        self.run_pending = Some(true);
                        self.repaint = true;
                        return false;
                    }
                    0x61 | 0x41 if ctrl && self.focus == Focus::Editor => {
                        self.ed.select_all();
                        self.repaint = true;
                        return false;
                    }
                    0x7a | 0x5a if ctrl && self.focus == Focus::Editor => {
                        let did = if state & 1 != 0 { self.ed.redo() } else { self.ed.undo() };
                        if did {
                            self.note = None;
                            self.run_pending = Some(true);
                        }
                        self.repaint = true;
                        return false;
                    }
                    0x79 | 0x59 if ctrl && self.focus == Focus::Editor => {
                        if self.ed.redo() {
                            self.note = None;
                            self.run_pending = Some(true);
                        }
                        self.repaint = true;
                        return false;
                    }
                    0xffc3 => {
                        self.st.paused = !self.st.paused;
                        self.last_tick = Instant::now();
                        self.need_graph = true;
                        return false;
                    }
                    0xffc2 => {
                        self.run_pending = Some(false);
                        return false;
                    }
                    0xff0d | 0xff8d if ctrl => {
                        self.run_pending = Some(false);
                        return false;
                    }
                    _ => {}
                }
                if self.focus == Focus::Editor && !ctrl {
                    match self.ed.handle_key(*sym, state & 1 != 0) {
                        KeyResult::Edited => {
                            self.note = None;
                            self.run_pending = Some(true);
                            self.repaint = true;
                        }
                        KeyResult::Moved => self.repaint = true,
                        KeyResult::None => {}
                    }
                    return false;
                }
            }
            Event::Button { button: 1, x, press: true, .. } if (*x as i32 - pane).abs() <= GRAB => {
                self.pane_drag = true;
                self.repaint = true;
                return false;
            }
            Event::Motion { x, state, .. } if self.pane_drag => {
                if state & 0x100 == 0 {
                    self.pane_drag = false;
                } else {
                    if self.st.set_pane((*x).max(0) as u32) {
                        self.need_graph = true;
                    }
                    self.repaint = true;
                    return false;
                }
            }
            Event::Button { button: 1, press: false, .. } if self.pane_drag || self.bar_drag.is_some() => {
                self.pane_drag = false;
                self.bar_drag = None;
                self.repaint = true;
                return false;
            }
            Event::Button { button: 1, x, y, press: true } if (*x as i32) < pane && self.ed.bar_at(*x as i64, *y as i64, pane as usize, self.st.h as usize).is_some() => {
                let v = self.ed.bar_at(*x as i64, *y as i64, pane as usize, self.st.h as usize).unwrap();
                self.bar_drag = Some(v);
                self.ed.drag_bar(v, *x as i64, *y as i64, pane as usize, self.st.h as usize);
                self.repaint = true;
                return false;
            }
            Event::Motion { x, y, state } if self.bar_drag.is_some() => {
                if state & 0x100 == 0 {
                    self.bar_drag = None;
                } else {
                    self.ed.drag_bar(self.bar_drag.unwrap(), *x as i64, *y as i64, pane as usize, self.st.h as usize);
                    self.repaint = true;
                    return false;
                }
            }
            Event::Button { button, x, y, press } if (*x as i32) < pane => {
                if *press {
                    self.focus = Focus::Editor;
                    match button {
                        1 => {
                            self.ed.click(*x as i64, *y as i64);
                            let now = Instant::now();
                            let double = matches!(self.last_click, Some((t, lx, ly))
                                if now.duration_since(t) < Duration::from_millis(400) && (lx - *x).abs() <= 3 && (ly - *y).abs() <= 3);
                            if double {
                                self.ed.select_word();
                                self.editor_drag = false;
                                self.last_click = None;
                            } else {
                                self.editor_drag = true;
                                self.last_click = Some((now, *x, *y));
                            }
                        }
                        4 => self.ed.scroll(-3),
                        5 => self.ed.scroll(3),
                        6 => self.ed.scroll_h(-6),
                        7 => self.ed.scroll_h(6),
                        _ => {}
                    }
                    self.repaint = true;
                } else if *button == 1 {
                    self.editor_drag = false;
                }
                return false;
            }
            Event::Motion { x, y, state } if self.editor_drag => {
                if state & 0x100 == 0 {
                    self.editor_drag = false;
                } else {
                    self.ed.drag_to(*x as i64, *y as i64, self.st.h as usize);
                    self.repaint = true;
                    return false;
                }
            }
            Event::Button { button: 1, press: false, .. } => self.editor_drag = false,
            Event::Button { button: 1, press: true, .. } => {
                self.focus = Focus::Graph;
                self.repaint = true;
            }
            _ => {}
        }
        match self.st.handle(e) {
            Action::Quit => return true,
            Action::Redraw => self.need_graph = true,
            Action::Repaint => self.repaint = true,
            Action::Slider => self.apply_sliders(),
            Action::None => {}
        }
        false
    }

    /// A slider moved: remember the values, then re-run the program (or, while a simulation is
    /// running, just update the variables so its state is kept).
    fn apply_sliders(&mut self) {
        for sl in &self.st.sliders {
            self.slider_vals.insert(sl.name.clone(), sl.value);
        }
        if self.cur.ticker.is_some() {
            for sl in &self.st.sliders {
                self.cur.globals.assign(&sl.name, Value::Num(sl.value));
            }
        } else {
            self.run_pending = Some(self.live_sandbox);
        }
        self.need_graph = true;
        self.repaint = true;
    }

    /// Run one simulation step of `dt` seconds (no-op without a ticker).
    pub fn tick_now(&mut self, dt: f64) {
        if self.cur.ticker.is_none() {
            return;
        }
        self.sync_input();
        self.cur.deadline = Some(Instant::now() + Duration::from_millis(250));
        // print() inside the step replaces the output line each frame, so it shows live values
        self.cur.capture = Some(String::new());
        let r = self.cur.tick(dt);
        self.cur.deadline = None;
        self.inp.clear_edges(); // each tick sees every press/release/wheel event exactly once
        if let Some(out) = self.cur.capture.take() {
            if !out.is_empty() {
                self.output = out;
                self.note = None;
                self.repaint = true;
            }
        }
        if let Err(e) = r {
            self.error = Some(format!("ticker stopped: {e}"));
        }
        self.need_graph = true;
    }

    /// Hand the current mouse/keyboard state to the running program.
    fn sync_input(&mut self) {
        self.inp.flush(Instant::now());
        self.cur.input.sync_from(&self.inp);
        self.st.keys_captured = self.focus == Focus::Graph && self.cur.input.used_keys;
    }

    /// Advance the simulation if a tick is due. Returns true when it ran.
    pub fn maybe_tick(&mut self, now: Instant) -> bool {
        // apply key releases that were held back to tell them apart from auto-repeat
        let rev0 = self.inp.rev;
        self.inp.flush(now);
        if self.inp.rev != rev0 && self.cur.input.uses_input() && self.cur.ticker.is_none() {
            self.need_graph = true;
        }
        let hz = match &self.cur.ticker {
            Some((_, hz)) => *hz,
            None => return false,
        };
        if self.st.paused {
            self.last_tick = now;
            return false;
        }
        let el = now.duration_since(self.last_tick).as_secs_f64();
        if el < 1.0 / hz {
            return false;
        }
        self.last_tick = now;
        self.tick_now(el.min(0.1));
        true
    }

    /// How long the event loop may sleep before the next tick is due.
    pub fn next_wake(&self) -> Option<Duration> {
        let t = tick_wake(self.cur.ticker.as_ref().map(|t| t.1), self.st.paused, self.last_tick);
        match (t, self.inp.next_flush(Instant::now())) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Do pending work (re-run, re-tessellate). Returns true when a new frame must be painted.
    pub fn update(&mut self) -> bool {
        if let Some(live) = self.run_pending.take() {
            self.run_now(live);
        }
        if self.need_graph || self.graph.is_none() {
            // slow user functions must not freeze the window
            self.sync_input();
            self.cur.deadline = Some(Instant::now() + Duration::from_secs(2));
            self.graph = Some(draw_canvas(&mut self.cur, self.st.view, self.st.gw(), self.st.h));
            self.cur.deadline = None;
            if let Some(e) = self.cur.callback_err.take() {
                self.error.get_or_insert(format!("while plotting: {e}"));
            }
            self.need_graph = false;
            self.repaint = true;
            if self.cur.ticker.is_none() {
                self.inp.clear_edges();
            }
        }
        std::mem::take(&mut self.repaint)
    }

    /// Compose the full BGRA frame (editor pane + graph).
    pub fn frame(&mut self) -> Vec<u8> {
        self.ed.ensure_visible(self.st.pane_w as usize, self.st.h as usize);
        let mut cv = Canvas::new(self.st.w as usize, self.st.h as usize);
        if let Some(g) = &self.graph {
            cv.blit(g, self.st.pane_w as usize);
        }
        if self.st.paused && self.cur.ticker.is_some() {
            cv.label(self.st.w as i64 - 27 * 7 - 16, 8, "paused - Space/F6 to resume", Color(255, 255, 255), Color(60, 60, 60));
        }
        draw_sliders(&mut cv, &self.st.sliders, self.st.pane_w as i64, self.st.h);
        // the divider between editor and graph is a draggable handle
        let (dx, hot) = (self.st.pane_w as i64, self.pane_drag);
        cv.fill_rect(dx - 1, 0, 3, self.st.h as i64, if hot { Color(70, 130, 220) } else { Color(190, 190, 186) });
        cv.fill_rect(dx, self.st.h as i64 / 2 - 14, 1, 28, Color(110, 110, 106));
        let (status, color) = if let Some(n) = &self.note {
            (n.clone(), NOTE)
        } else if let Some(e) = &self.error {
            (e.clone(), ERR)
        } else if self.output.is_empty() {
            let hint = if self.live_sandbox {
                "Live preview. Ctrl+Enter runs for real (file writes), Ctrl+S saves, Ctrl+Q quits."
            } else {
                "Ran for real. Ctrl+S saves, Ctrl+Q quits."
            };
            (hint.to_string(), Color(130, 130, 130))
        } else {
            (self.output.clone(), OUT)
        };
        self.ed.draw(&mut cv, self.st.pane_w as usize, self.st.h as usize, self.focus == Focus::Editor, &status, color);
        cv.to_bgra()
    }
}

/// Open the editor window for `path` (or an unsaved scratch buffer).
pub fn run_editor(path: Option<PathBuf>, text: String) -> Result<(), String> {
    let mut s = Session::new(path.clone(), text);
    let title = match &path {
        Some(p) => format!("GEPACS - {}", p.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default()),
        None => "GEPACS".to_string(),
    };
    let mut win = Window::open(&title, s.st.w as u16, s.st.h as u16)?;
    loop {
        if s.update() {
            let f = s.frame();
            win.put_image(s.st.w, s.st.h, &f)?;
        }
        let first = wait_event(&mut win, s.next_wake())?.ok_or("window closed")?;
        let mut evs = vec![first];
        while let Some(e) = win.next_event(false)? {
            evs.push(e);
        }
        for e in evs {
            if s.on_event(e) {
                return Ok(());
            }
            if let Some(t) = s.clipboard_out.take() {
                win.set_clipboard(&t)?;
            }
            if std::mem::take(&mut s.want_paste) {
                if let Some(t) = win.request_paste()? {
                    s.on_event(Event::Paste(t));
                }
            }
        }
        s.maybe_tick(Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st() -> State {
        State::new(View { xmin: -10.0, xmax: 10.0, ymin: -5.0, ymax: 5.0 }, 800, 400)
    }

    fn key(sym: u32) -> Event {
        Event::Key { sym, base: sym, pressed: true, state: 0 }
    }

    #[test]
    fn zoom_keeps_point_under_cursor_fixed() {
        let mut s = st();
        let (cx, cy) = (600.0, 100.0);
        let before = (s.view.xmin + cx / 800.0 * 20.0, s.view.ymax - cy / 400.0 * 10.0);
        assert_eq!(s.handle(Event::Button { button: 4, x: 600, y: 100, press: true }), Action::Redraw);
        let after = (s.view.xmin + cx / 800.0 * (s.view.xmax - s.view.xmin), s.view.ymax - cy / 400.0 * (s.view.ymax - s.view.ymin));
        assert!((before.0 - after.0).abs() < 1e-9 && (before.1 - after.1).abs() < 1e-9);
        assert!((s.view.xmax - s.view.xmin - 16.0).abs() < 1e-9);
    }

    #[test]
    fn drag_pans_and_reset_restores() {
        let mut s = st();
        s.handle(Event::Button { button: 1, x: 100, y: 100, press: true });
        assert_eq!(s.handle(Event::Motion { x: 180, y: 120, state: 0x100 }), Action::Redraw);
        assert!((s.view.xmin - -12.0).abs() < 1e-9 && (s.view.ymax - 5.5).abs() < 1e-9);
        s.handle(key(0x72));
        assert_eq!(s.view.xmin, -10.0);
    }

    #[test]
    fn resize_keeps_scale_and_quit_keys() {
        let mut s = st();
        s.handle(Event::Resize(1600, 400));
        assert!((s.view.xmax - s.view.xmin - 40.0).abs() < 1e-9 && s.view.xmin == -10.0);
        assert_eq!(s.handle(key(0x71)), Action::Quit);
        assert_eq!(s.handle(Event::Close), Action::Quit);
    }

    #[test]
    fn pane_offsets_graph_coordinates() {
        let mut s = State::new(View { xmin: -10.0, xmax: 10.0, ymin: -5.0, ymax: 5.0 }, 1000, 400);
        s.pane_w = 200; // graph is 800 wide
        // zooming at the graph's left edge (window x = 200) keeps xmin fixed
        s.handle(Event::Button { button: 4, x: 200, y: 200, press: true });
        assert!((s.view.xmin - -10.0).abs() < 1e-9);
        s.quit_keys = false;
        assert_eq!(s.handle(key(0x71)), Action::None);
    }

    fn type_text(s: &mut Session, text: &str) {
        for ch in text.chars() {
            let sym = if ch == '\n' { 0xff0d } else { ch as u32 };
            s.on_event(Event::Key { sym, base: sym, pressed: true, state: 0 });
        }
    }

    #[test]
    fn typing_live_updates_the_graph_and_keeps_last_good_on_error() {
        let mut s = Session::new(None, String::new());
        assert!(s.cur.scene.items.is_empty());
        type_text(&mut s, "plot x^2;");
        assert!(s.update());
        assert_eq!(s.cur.scene.items.len(), 1);
        assert!(s.error.is_none());
        // break the program: error is shown, but the previous plot stays
        type_text(&mut s, " plot (");
        s.update();
        assert!(s.error.is_some());
        assert_eq!(s.cur.scene.items.len(), 1);
        assert!(!s.frame().is_empty());
    }

    #[test]
    fn live_runs_cannot_write_files_but_ctrl_enter_can() {
        let path = std::env::temp_dir().join("gepacs_session_test.txt");
        let _ = std::fs::remove_file(&path);
        let src = format!("write_file(\"{}\", \"hi\"); print(1);", path.display());
        let mut s = Session::new(None, src);
        assert!(s.error.as_ref().unwrap().contains("Ctrl+Enter"));
        assert!(!path.exists());
        s.on_event(Event::Key { sym: 0xff0d, base: 0xff0d, pressed: true, state: 4 });
        s.update();
        assert!(s.error.is_none());
        assert!(path.exists());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn save_writes_the_buffer_and_infinite_loops_do_not_hang() {
        let path = std::env::temp_dir().join("gepacs_session_save.gl");
        let mut s = Session::new(Some(path.clone()), "plot sin(x);".into());
        s.on_event(Event::Key { sym: 0x73, base: 0x73, pressed: true, state: 4 });
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "plot sin(x);");
        let _ = std::fs::remove_file(&path);
        let t = Instant::now();
        let s2 = Session::new(None, "while true { }".into());
        assert!(s2.error.as_ref().unwrap().contains("time limit"));
        assert!(t.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn clicks_route_to_editor_or_graph() {
        let mut s = Session::new(None, "plot x;\nplot -x;".into());
        s.on_event(Event::Button { button: 1, x: PANE_W as i16 + 50, y: 50, press: true });
        assert!(s.focus == Focus::Graph);
        // typing in graph focus does not edit text
        s.on_event(Event::Key { sym: 'z' as u32, base: 'z' as u32, pressed: true, state: 0 });
        assert_eq!(s.ed.text(), "plot x;\nplot -x;");
        s.on_event(Event::Button { button: 1, x: 100, y: 20, press: true });
        assert!(s.focus == Focus::Editor);
        assert_eq!(s.ed.cy, 1);
    }

    #[test]
    fn selection_via_mouse_and_keyboard_in_session() {
        let mut s = Session::new(None, "plot x;\nplot -x;".into());
        let g = s.ed.gutter_w() as i16 + 6;
        // drag from column 5 on line 1 to column 2 on line 2
        s.on_event(Event::Button { button: 1, x: g + 5 * 7, y: 3, press: true });
        s.on_event(Event::Motion { x: g + 2 * 7, y: 20, state: 0x100 });
        s.on_event(Event::Button { button: 1, x: g + 2 * 7, y: 20, press: false });
        assert_eq!(s.ed.selected_text(), "x;\npl");
        // typing replaces the selection and the live preview re-runs
        type_text(&mut s, "Q");
        s.update();
        assert_eq!(s.ed.text(), "plot Qot -x;");
        // Ctrl+A selects everything, Shift+Left extends from the cursor
        s.on_event(Event::Key { sym: 0x61, base: 0x61, pressed: true, state: 4 });
        assert_eq!(s.ed.selected_text(), "plot Qot -x;");
        // double-click selects a word
        s.on_event(Event::Button { button: 1, x: g + 2 * 7, y: 3, press: true });
        s.on_event(Event::Button { button: 1, x: g + 2 * 7, y: 3, press: false });
        s.on_event(Event::Button { button: 1, x: g + 2 * 7, y: 3, press: true });
        assert_eq!(s.ed.selected_text(), "plot");
        assert!(!s.frame().is_empty());
    }

    #[test]
    fn clipboard_keys_copy_cut_paste() {
        let mut s = Session::new(None, "plot x;\nplot -x;".into());
        s.ed.anchor = Some((0, 0));
        s.ed.cy = 0;
        s.ed.cx = 4;
        s.on_event(Event::Key { sym: 0x63, base: 0x63, pressed: true, state: 4 }); // Ctrl+C
        assert_eq!(s.clipboard_out.take().as_deref(), Some("plot"));
        assert_eq!(s.ed.text(), "plot x;\nplot -x;");
        s.on_event(Event::Key { sym: 0x78, base: 0x78, pressed: true, state: 4 }); // Ctrl+X
        assert_eq!(s.clipboard_out.take().as_deref(), Some("plot"));
        assert_eq!(s.ed.text(), " x;\nplot -x;");
        s.on_event(Event::Key { sym: 0x76, base: 0x76, pressed: true, state: 4 }); // Ctrl+V asks the window
        assert!(s.want_paste);
        s.on_event(Event::Paste("plot x^2;\nplot".into()));
        s.update();
        assert_eq!(s.ed.text(), "plot x^2;\nplot x;\nplot -x;");
        assert!(s.error.is_none(), "{:?}", s.error);
        // copying with nothing selected leaves the clipboard alone
        s.on_event(Event::Key { sym: 0x63, base: 0x63, pressed: true, state: 4 });
        assert!(s.clipboard_out.is_none());
    }

    #[test]
    fn lock_view_disables_pan_zoom_reset_and_snaps_view() {
        let mut s = Session::new(None, "plot x;\nview(-3, 3, -2, 2);\nlock_view(true);".into());
        assert!(s.st.locked);
        let v = s.st.view;
        assert_eq!((v.xmin, v.xmax), (-3.0, 3.0));
        s.on_event(Event::Button { button: 1, x: PANE_W as i16 + 10, y: 10, press: true });
        s.on_event(Event::Motion { x: PANE_W as i16 + 200, y: 100, state: 0x100 });
        s.on_event(Event::Button { button: 4, x: PANE_W as i16 + 200, y: 100, press: true });
        s.on_event(Event::Key { sym: 0x2b, base: 0x2b, pressed: true, state: 0 });
        s.on_event(Event::Key { sym: 0xff53, base: 0xff53, pressed: true, state: 0 });
        assert_eq!(s.st.view, v);
        // resizing keeps the same world rectangle
        s.on_event(Event::Resize(PANE_W as u16 + 400, 300));
        assert_eq!(s.st.view, v);
        // unlocking (edit the program) frees the view again
        s.ed = Editor::new("plot x;\nview(-3, 3, -2, 2);\nlock_view(false);");
        s.on_event(Event::Key { sym: 0xffc2, base: 0xffc2, pressed: true, state: 0 });
        s.update();
        assert!(!s.st.locked);
        s.on_event(Event::Button { button: 1, x: PANE_W as i16 + 10, y: 10, press: true });
        s.on_event(Event::Button { button: 4, x: PANE_W as i16 + 100, y: 100, press: true });
        assert_ne!(s.st.view, v);
    }

    #[test]
    fn editor_resolves_imports_relative_to_the_file() {
        let dir = std::env::temp_dir().join(format!("gepacs_editor_import_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("helper.gl"), "fn f(x) { return x * 3; }").unwrap();
        let s = Session::new(Some(dir.join("main.gl")), "import \"helper\" as h;\nplot h.f(x);".into());
        assert!(s.error.is_none(), "{:?}", s.error);
        assert_eq!(s.cur.scene.items.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Needs an X server; skipped silently otherwise. Run with `xvfb-run -a cargo test`.
    #[test]
    fn x11_roundtrip() {
        if !Window::display_available() {
            return;
        }
        let mut w = Window::open("gepacs test", 320, 200).expect("open window");
        let frame: Vec<u8> = (0..320 * 200).flat_map(|i| [(i % 256) as u8, 0x40, 0x80, 0]).collect();
        w.put_image(320, 200, &frame).expect("put_image");
        let ev = w.synthetic_button(4, 12, 34, true);
        w.send_to_self(ev).unwrap();
        let mut got = None;
        for _ in 0..50 {
            if let Some(e @ Event::Button { .. }) = w.next_event(true).unwrap() {
                got = Some(e);
                break;
            }
        }
        assert_eq!(got, Some(Event::Button { button: 4, x: 12, y: 34, press: true }));
    }

    /// Writes /tmp/gepacs_editor_frame.png so the rendered editor can be inspected.
    #[test]
    fn render_editor_frame_to_png() {
        let src = "`A multi-line comment in backticks:\nit can span lines.`\ntitle(format(\"{} demo\", \"GEPACS\"));\nlet a = 2;   // line comments still work\nplot a*sin(x), \"red\";\nplot cos(x) / (1 + x^2);\nfn sq(n) {\n    return n * n;\n}\nprint(format(\"sq(7) = {}\", sq(7)));\nimplicit(|x, y| x^2 + y^2 - 25, \"green\");\nview(-8, 8, -5, 5);\nlock_view(true);";
        let mut s = Session::new(None, src.into());
        s.ed.cy = 5;
        s.ed.cx = 12;
        s.ed.anchor = Some((5, 5));
        s.ed.handle_key(0xff54, true); // extend selection down one line
        s.update();
        let bgra = s.frame();
        let rgb: Vec<u8> = bgra.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0]]).collect();
        let png = crate::render::encode_png(s.st.w as usize, s.st.h as usize, &rgb);
        std::fs::write(std::env::temp_dir().join("gepacs_editor_frame.png"), png).unwrap();
    }

    fn slider_click(s: &mut Session, frac: f64) {
        let n = s.st.sliders.len();
        let y = (slider_row_y(s.st.h, n, 0) + SL_ROW / 2) as i16;
        let x = (s.st.pane_w as i64 + SL_X + SL_LABEL + (SL_TRACK as f64 * frac) as i64) as i16;
        s.on_event(Event::Button { button: 1, x, y, press: true });
        s.on_event(Event::Button { button: 1, x, y, press: false });
        s.update();
    }

    #[test]
    fn dragging_a_slider_reruns_the_program_and_keeps_its_value_across_edits() {
        let mut s = Session::new(None, "let a = slider(0, 10, 5, 0.5);\nplot a*x;\n".into());
        s.update();
        assert_eq!(s.st.sliders.len(), 1);
        slider_click(&mut s, 1.0);
        assert_eq!(s.cur.globals.get("a").unwrap().display(), "10");
        slider_click(&mut s, 0.5);
        assert_eq!(s.cur.globals.get("a").unwrap().display(), "5");
        slider_click(&mut s, 0.25);
        assert_eq!(s.cur.globals.get("a").unwrap().display(), "2.5");
        // editing the code re-runs it, and the slider keeps the value the user chose
        s.on_event(Event::Key { sym: 'z' as u32, base: 'z' as u32, pressed: true, state: 0 });
        s.update();
        assert_eq!(s.cur.globals.get("a").unwrap().display(), "2.5");
        assert_eq!(s.st.sliders[0].value, 2.5);
    }

    #[test]
    fn ticker_print_is_live_and_sliders_do_not_reset_a_running_simulation() {
        let mut s = Session::new(None, "let g = slider(0, 10, 1);\nlet n = 0;\nfn step(dt) { n += 1; print(\"n=\" + str(n) + \" g=\" + str(g)); }\nticker(step, 60);\n".into());
        s.update();
        for _ in 0..3 {
            s.tick_now(0.016);
        }
        assert_eq!(s.output.trim(), "n=3 g=1");
        slider_click(&mut s, 1.0);
        s.tick_now(0.016);
        assert_eq!(s.output.trim(), "n=4 g=10", "state kept, new slider value seen, print shows the current values");
    }

    /// Writes /tmp/gepacs_sliders_frame.png (editor + sliders + live print + paused badge).
    #[test]
    fn render_slider_frame_to_png() {
        let src = "let a = slider(0, 5, 2, 0.1);\nlet b = slider(-3, 3, 0.5);\nlet t = 0;\nplot a*sin(x) + b, rgb(30, 90, 200), 3;\nx > 4, \"orange\", 0.3;\nfn step(dt) { t += dt; print(\"t = \" + str(t)); hud(10, 10, \"t = \" + str(t), 16); }\nticker(step, 60);\nview(-10, 10, -8, 8);";
        let mut s = Session::new(None, src.into());
        s.update();
        s.tick_now(0.5);
        s.on_event(Event::Key { sym: 0xffc3, base: 0xffc3, pressed: true, state: 0 });
        s.update();
        let bgra = s.frame();
        let rgb: Vec<u8> = bgra.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0]]).collect();
        let png = crate::render::encode_png(s.st.w as usize, s.st.h as usize, &rgb);
        std::fs::write(std::env::temp_dir().join("gepacs_sliders_frame.png"), png).unwrap();
    }

    #[test]
    fn ctrl_z_and_ctrl_y_undo_and_redo_with_live_rerun() {
        let mut s = Session::new(None, "plot x;".into());
        s.update();
        let type_str = |s: &mut Session, t: &str| {
            for c in t.chars() {
                s.on_event(Event::Key { sym: c as u32, base: c as u32, pressed: true, state: 0 });
            }
        };
        s.ed.cy = 0;
        s.ed.cx = 7;
        type_str(&mut s, " plot 2*x;");
        s.update();
        assert_eq!(s.cur.scene.items.len(), 2);
        s.on_event(Event::Key { sym: 'z' as u32, base: 'z' as u32, pressed: true, state: 4 });
        s.update();
        s.on_event(Event::Key { sym: 'z' as u32, base: 'z' as u32, pressed: true, state: 4 });
        s.update();
        assert!(s.ed.text().len() < "plot x; plot 2*x;".len());
        for _ in 0..10 {
            s.on_event(Event::Key { sym: 'z' as u32, base: 'z' as u32, pressed: true, state: 4 });
        }
        s.update();
        assert_eq!(s.ed.text(), "plot x;");
        assert_eq!(s.cur.scene.items.len(), 1, "the graph follows the undo");
        s.on_event(Event::Key { sym: 'y' as u32, base: 'y' as u32, pressed: true, state: 4 });
        s.on_event(Event::Key { sym: 'Z' as u32, base: 'Z' as u32, pressed: true, state: 5 }); // Ctrl+Shift+Z
        s.update();
        assert!(s.ed.text().len() > "plot x;".len());
    }

    #[test]
    fn divider_drag_resizes_panes_and_scroll_sticks() {
        let mut s = Session::new(None, (0..80).map(|i| format!("// line {i}")).collect::<Vec<_>>().join("\n"));
        s.update();
        let (w, h) = (s.st.w, s.st.h);
        let old = s.st.pane_w;
        s.on_event(Event::Button { button: 1, x: old as i16 + 1, y: 100, press: true });
        assert!(s.pane_drag);
        s.on_event(Event::Motion { x: 700, y: 100, state: 0x100 });
        assert_eq!(s.st.pane_w, 700);
        assert_eq!(s.st.w, w, "the window keeps its size");
        s.on_event(Event::Motion { x: 5, y: 100, state: 0x100 });
        assert_eq!(s.st.pane_w, MIN_PANE, "clamped");
        s.on_event(Event::Motion { x: 5000, y: 100, state: 0x100 });
        assert_eq!(s.st.pane_w, w - MIN_GRAPH);
        s.on_event(Event::Button { button: 1, x: 300, y: 100, press: false });
        assert!(!s.pane_drag);
        let f = s.frame();
        assert_eq!(f.len(), (s.st.w * h) as usize * 4);
        // wheel scrolling over the editor sticks across frames
        s.st.set_pane(PANE_W);
        s.on_event(Event::Button { button: 5, x: 50, y: 50, press: true });
        s.frame();
        s.on_event(Event::Button { button: 5, x: 50, y: 50, press: true });
        s.frame();
        assert_eq!(s.ed.top, 6);
        // dragging the vertical scrollbar
        let pane = s.st.pane_w as i16;
        s.on_event(Event::Button { button: 1, x: pane - 9, y: 5, press: true });
        assert_eq!(s.bar_drag, Some(true));
        s.on_event(Event::Motion { x: pane - 9, y: 5000, state: 0x100 });
        assert_eq!(s.ed.top, 79);
        s.on_event(Event::Button { button: 1, x: pane - 9, y: 5000, press: false });
        assert_eq!(s.bar_drag, None);
    }
    fn num_global(s: &Session, n: &str) -> f64 {
        match s.cur.globals.get(n) {
            Some(Value::Num(v)) => v,
            other => panic!("{n} = {:?}", other.map(|v| v.repr())),
        }
    }

    #[test]
    fn programs_read_mouse_and_keyboard() {
        let src = "let x = 0; let hits = 0; let mx = 0; let my = 0; let wheel = 0; let right = false;\n\
                   fn step(dt) { if key_down(\"d\") { x += 1; } if mouse_pressed() { hits += 1; }\n\
                   mx = mouse_x(); my = mouse_y(); wheel += mouse_wheel(); right = mouse_down(\"right\"); }\n\
                   lock_view(true); view(-10, 10, -5, 5); ticker(step, 60);";
        let mut s = Session::new(None, src.to_string());
        s.update();
        let pane = s.st.pane_w as i16;
        let (gw, h) = (s.st.gw() as i16, s.st.h as i16);
        // click in the middle of the graph: focuses it and is seen by exactly one tick
        let (cx, cy) = (pane + gw / 2, h / 2);
        s.on_event(Event::Motion { x: cx, y: cy, state: 0 });
        s.on_event(Event::Button { button: 1, x: cx, y: cy, press: true });
        s.on_event(Event::Button { button: 4, x: cx, y: cy, press: true });
        s.on_event(Event::Button { button: 3, x: cx, y: cy, press: true });
        s.on_event(Event::Key { sym: 'd' as u32, base: 'd' as u32, pressed: true, state: 0 });
        s.tick_now(0.016);
        s.tick_now(0.016);
        assert_eq!(num_global(&s, "hits"), 1.0, "a press is seen by one tick only");
        assert_eq!(num_global(&s, "x"), 2.0, "held key is down on every tick");
        assert_eq!(num_global(&s, "wheel"), 1.0);
        assert!(matches!(s.cur.globals.get("right"), Some(Value::Bool(true))));
        assert!(num_global(&s, "mx").abs() < 0.1 && num_global(&s, "my").abs() < 0.1, "centre of the graph is the origin");
        // top-left corner of the graph area
        s.on_event(Event::Motion { x: pane, y: 0, state: 0 });
        s.tick_now(0.016);
        assert!((num_global(&s, "mx") + 10.0).abs() < 0.05 && (num_global(&s, "my") - 5.0).abs() < 0.05);
        // release is applied after the auto-repeat grace period
        s.on_event(Event::Key { sym: 'd' as u32, base: 'd' as u32, pressed: false, state: 0 });
        std::thread::sleep(Duration::from_millis(40));
        s.maybe_tick(Instant::now());
        let x = num_global(&s, "x");
        s.tick_now(0.016);
        assert_eq!(num_global(&s, "x"), x, "key is up");
        // the keyboard was read, so single-key window shortcuts are off (no panning/zoom on keys)
        assert!(s.st.keys_captured);
    }

    #[test]
    fn editor_typing_is_not_game_input() {
        let src = "let x = 0; fn step(dt) { if key_down(\"a\") { x += 1; } } ticker(step, 60);";
        let mut s = Session::new(None, src.to_string());
        s.update();
        s.tick_now(0.016); // the program has now asked about keys
        // focus is in the editor: typing 'a' goes to the text, not to the program
        s.on_event(Event::Key { sym: 'a' as u32, base: 'a' as u32, pressed: true, state: 0 });
        s.tick_now(0.016);
        assert_eq!(num_global(&s, "x"), 0.0);
    }

    #[test]
    fn static_program_follows_the_mouse_and_focus_loss_releases_keys() {
        let mut s = Session::new(None, "plot x * mouse_x();".to_string());
        s.update();
        s.on_event(Event::Button { button: 1, x: s.st.pane_w as i16 + 10, y: 10, press: true });
        s.update();
        assert!(s.cur.input.uses_input());
        s.update();
        s.on_event(Event::Motion { x: s.st.pane_w as i16 + 50, y: 50, state: 0 });
        assert!(s.update(), "moving the mouse redraws a program that reads it");
        s.on_event(Event::Key { sym: 'w' as u32, base: 'w' as u32, pressed: true, state: 0 });
        s.on_event(Event::Blur);
        assert!(s.inp.keys.is_empty());
    }

}
