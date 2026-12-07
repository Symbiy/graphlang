//! Interactive graph window built on the from-scratch X11 client.
//! Drag to pan, scroll to zoom at the cursor, arrow keys pan, +/- zoom,
//! `r` resets the view, `q`/Esc quit.
use crate::interp::Interp;
use crate::render::{default_view, draw_canvas};
use crate::scene::View;
use crate::x11::{Event, Window};

#[derive(Debug, PartialEq)]
pub enum Action {
    None,
    Repaint,
    Redraw,
    Quit,
}

pub struct State {
    pub view: View,
    pub home: View,
    pub w: u32,
    pub h: u32,
    drag: Option<(i16, i16, View)>,
}

impl State {
    pub fn new(view: View, w: u32, h: u32) -> Self {
        State { view, home: view, w, h, drag: None }
    }

    fn zoom_at(&mut self, cx: f64, cy: f64, f: f64) {
        let v = self.view;
        let (xr, yr) = (v.xmax - v.xmin, v.ymax - v.ymin);
        let wx = v.xmin + cx / self.w as f64 * xr;
        let wy = v.ymax - cy / self.h as f64 * yr;
        self.view = View {
            xmin: wx - (wx - v.xmin) * f,
            xmax: wx + (v.xmax - wx) * f,
            ymin: wy - (wy - v.ymin) * f,
            ymax: wy + (v.ymax - wy) * f,
        };
    }

    fn pan_frac(&mut self, fx: f64, fy: f64) {
        let v = self.view;
        let (dx, dy) = ((v.xmax - v.xmin) * fx, (v.ymax - v.ymin) * fy);
        self.view = View { xmin: v.xmin + dx, xmax: v.xmax + dx, ymin: v.ymin + dy, ymax: v.ymax + dy };
    }

    pub fn handle(&mut self, e: Event) -> Action {
        match e {
            Event::Close => Action::Quit,
            Event::Expose => Action::Repaint,
            Event::Resize(nw, nh) => {
                let (nw, nh) = (nw as u32, nh as u32);
                if (nw == self.w && nh == self.h) || nw == 0 || nh == 0 {
                    return Action::None;
                }
                // keep the scale (pixels per unit) and the top-left corner
                let v = self.view;
                let xr = (v.xmax - v.xmin) * nw as f64 / self.w as f64;
                let yr = (v.ymax - v.ymin) * nh as f64 / self.h as f64;
                self.view = View { xmin: v.xmin, xmax: v.xmin + xr, ymin: v.ymax - yr, ymax: v.ymax };
                self.w = nw;
                self.h = nh;
                Action::Redraw
            }
            Event::Button { button: 1, x, y, press } => {
                self.drag = if press { Some((x, y, self.view)) } else { None };
                Action::None
            }
            Event::Button { button: b @ (4 | 5), x, y, press: true } => {
                self.zoom_at(x as f64, y as f64, if b == 4 { 0.8 } else { 1.25 });
                Action::Redraw
            }
            Event::Motion { x, y, state } => {
                if state & 0x100 == 0 {
                    self.drag = None;
                }
                if let Some((sx, sy, v0)) = self.drag {
                    let dx = (x - sx) as f64 * (v0.xmax - v0.xmin) / self.w as f64;
                    let dy = (y - sy) as f64 * (v0.ymax - v0.ymin) / self.h as f64;
                    self.view = View { xmin: v0.xmin - dx, xmax: v0.xmax - dx, ymin: v0.ymin + dy, ymax: v0.ymax + dy };
                    return Action::Redraw;
                }
                Action::None
            }
            Event::Key { sym, pressed: true } => match sym {
                0x71 | 0xff1b => Action::Quit,
                0x72 => {
                    self.view = self.home;
                    // home was defined for the initial size; refit to the current one
                    Action::Redraw
                }
                0x2b | 0x3d => {
                    self.zoom_at(self.w as f64 / 2.0, self.h as f64 / 2.0, 0.8);
                    Action::Redraw
                }
                0x2d => {
                    self.zoom_at(self.w as f64 / 2.0, self.h as f64 / 2.0, 1.25);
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
            },
            _ => Action::None,
        }
    }
}

/// Open a window showing the interpreter's scene and run until it is closed.
pub fn run(it: &mut Interp) -> Result<(), String> {
    let (w0, h0) = (it.scene.width as u16, it.scene.height as u16);
    let title = if it.scene.title.is_empty() { "GraphLang".to_string() } else { it.scene.title.clone() };
    let mut win = Window::open(&title, w0, h0)?;
    let mut st = State::new(default_view(&it.scene), w0 as u32, h0 as u32);
    let mut frame = draw_canvas(it, st.view, st.w, st.h).to_bgra();
    win.put_image(st.w, st.h, &frame)?;
    loop {
        let first = win.next_event(true)?.ok_or("window closed")?;
        let mut evs = vec![first];
        while let Some(e) = win.next_event(false)? {
            evs.push(e);
        }
        let (mut redraw, mut repaint) = (false, false);
        for e in evs {
            match st.handle(e) {
                Action::Quit => {
                    if let Some(err) = it.callback_err.take() {
                        eprintln!("warning: error while plotting: {err}");
                    }
                    return Ok(());
                }
                Action::Redraw => redraw = true,
                Action::Repaint => repaint = true,
                Action::None => {}
            }
        }
        if redraw {
            frame = draw_canvas(it, st.view, st.w, st.h).to_bgra();
        }
        if redraw || repaint {
            win.put_image(st.w, st.h, &frame)?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st() -> State {
        State::new(View { xmin: -10.0, xmax: 10.0, ymin: -5.0, ymax: 5.0 }, 800, 400)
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
        // 80 px right = 2 units left; 20 px down = 0.5 units up
        assert!((s.view.xmin - -12.0).abs() < 1e-9 && (s.view.ymax - 5.5).abs() < 1e-9);
        s.handle(Event::Key { sym: 0x72, pressed: true });
        assert_eq!(s.view.xmin, -10.0);
    }

    #[test]
    fn resize_keeps_scale_and_quit_keys() {
        let mut s = st();
        s.handle(Event::Resize(1600, 400));
        assert!((s.view.xmax - s.view.xmin - 40.0).abs() < 1e-9 && s.view.xmin == -10.0);
        assert_eq!(s.handle(Event::Key { sym: 0x71, pressed: true }), Action::Quit);
        assert_eq!(s.handle(Event::Close), Action::Quit);
    }

    /// Needs an X server; skipped silently otherwise. Run with `xvfb-run -a cargo test`.
    #[test]
    fn x11_roundtrip() {
        if !Window::display_available() {
            return;
        }
        let mut w = Window::open("graphlang test", 320, 200).expect("open window");
        let frame: Vec<u8> = (0..320 * 200).flat_map(|i| [(i % 256) as u8, 0x40, 0x80, 0]).collect();
        w.put_image(320, 200, &frame).expect("put_image");
        let ev = w.synthetic_button(4, 12, 34, true);
        w.send_to_self(ev).unwrap();
        let mut got = None;
        for _ in 0..50 {
            match w.next_event(true).unwrap() {
                Some(e @ Event::Button { .. }) => {
                    got = Some(e);
                    break;
                }
                _ => {}
            }
        }
        assert_eq!(got, Some(Event::Button { button: 4, x: 12, y: 34, press: true }));
    }
}
