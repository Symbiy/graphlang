//! Layout of the scene into pixel-space primitives (`layout`), plus the SVG and PNG/window
//! backends that draw them. Everything (grid, axes, labels, curves, fills, text) goes through
//! the same `Plan`, so the backends only have to know how to draw a handful of primitives.
use crate::fast::par_map;
use crate::interp::Interp;
use crate::scene::*;

/// A drawable thing in pixel coordinates (origin top-left, y down).
pub enum Prim {
    Line { pts: Vec<(f64, f64)>, color: Color, width: f64, alpha: f64 },
    Segs { segs: Vec<[(f64, f64); 2]>, color: Color, width: f64, alpha: f64 },
    Dots { pts: Vec<(f64, f64)>, color: Color, r: f64, alpha: f64 },
    /// One byte per pixel (`w * h`), non-zero where the region is filled.
    Fill { mask: Vec<u8>, color: Color, alpha: f64 },
    /// Heat map covering the pixel rectangle `(x0, y0)-(x1, y1)` (y0 is the top): `nx * ny` RGB
    /// cells, row 0 at the bottom; cells that are not finite are `None`-transparent (`ok == 0`).
    Image { x0: f64, y0: f64, x1: f64, y1: f64, nx: usize, ny: usize, rgb: Vec<u8>, ok: Vec<u8>, alpha: f64, smooth: bool },
    /// `(x, y)` is the vertical centre of the text; `anchor` says what `x` refers to.
    Text { x: f64, y: f64, s: String, size: f64, color: Color, alpha: f64, anchor: Anchor },
}

/// Even-odd scanline fill of a polygon given in pixel space, sampled at pixel centres.
pub fn poly_mask(pts: &[(f64, f64)], w: usize, h: usize) -> Vec<u8> {
    let mut m = vec![0u8; w * h];
    let n = pts.len();
    let mut xs: Vec<f64> = Vec::new();
    for row in 0..h {
        let y = row as f64 + 0.5;
        xs.clear();
        for i in 0..n {
            let (a, b) = (pts[i], pts[(i + 1) % n]);
            if (a.1 <= y) != (b.1 <= y) {
                xs.push(a.0 + (y - a.1) / (b.1 - a.1) * (b.0 - a.0));
            }
        }
        xs.sort_by(|a, b| a.partial_cmp(b).unwrap());
        for pair in xs.chunks_exact(2) {
            let lo = (pair[0] - 0.5).ceil().max(0.0) as usize;
            let hi = ((pair[1] - 0.5).floor() + 1.0).clamp(0.0, w as f64) as usize;
            for c in lo..hi.max(lo) {
                if c < w {
                    m[row * w + c] = 1;
                }
            }
        }
    }
    m
}

pub struct Plan {
    pub w: usize,
    pub h: usize,
    pub bg: Color,
    pub prims: Vec<Prim>,
}

/// World <-> pixel mapping, with optional logarithmic axes.
#[derive(Clone, Copy, Debug)]
pub struct Map {
    pub view: View,
    pub w: f64,
    pub h: f64,
    pub xlog: bool,
    pub ylog: bool,
}

impl Map {
    pub fn new(mut view: View, w: f64, h: f64, xlog: bool, ylog: bool) -> Map {
        let fix = |lo: &mut f64, hi: &mut f64| {
            if *lo <= 0.0 {
                *lo = if *hi > 0.0 { *hi * 1e-6 } else { 1e-6 };
            }
            if *hi <= *lo {
                *hi = *lo * 10.0;
            }
        };
        if xlog {
            fix(&mut view.xmin, &mut view.xmax);
        }
        if ylog {
            fix(&mut view.ymin, &mut view.ymax);
        }
        Map { view, w, h, xlog, ylog }
    }
    pub fn xr(&self) -> (f64, f64) {
        if self.xlog { (self.view.xmin.ln(), self.view.xmax.ln()) } else { (self.view.xmin, self.view.xmax) }
    }
    pub fn yr(&self) -> (f64, f64) {
        if self.ylog { (self.view.ymin.ln(), self.view.ymax.ln()) } else { (self.view.ymin, self.view.ymax) }
    }
    pub fn px(&self, x: f64) -> f64 {
        let (a, b) = self.xr();
        ((if self.xlog { x.ln() } else { x }) - a) / (b - a) * self.w
    }
    pub fn py(&self, y: f64) -> f64 {
        let (a, b) = self.yr();
        (b - (if self.ylog { y.ln() } else { y })) / (b - a) * self.h
    }
    pub fn wx(&self, u: f64) -> f64 {
        let (a, b) = self.xr();
        let v = a + u / self.w * (b - a);
        if self.xlog { v.exp() } else { v }
    }
    pub fn wy(&self, v: f64) -> f64 {
        let (a, b) = self.yr();
        let t = b - v / self.h * (b - a);
        if self.ylog { t.exp() } else { t }
    }
}

pub fn default_view(scene: &Scene) -> View {
    scene.view.unwrap_or_else(|| {
        let half_x = 10.0;
        let half_y = half_x * scene.height as f64 / scene.width as f64;
        let (xmin, xmax) = if scene.xlog { (0.1, 100.0) } else { (-half_x, half_x) };
        let (ymin, ymax) = if scene.ylog { (0.1, 100.0) } else { (-half_y, half_y) };
        View { xmin, xmax, ymin, ymax }
    })
}

fn sample1(it: &mut Interp, c: &Callable, n: usize, arg: impl Fn(usize) -> f64 + Sync) -> Vec<f64> {
    match c {
        Callable::Fast(p) => par_map(n, |i| p.eval(&[arg(i)])),
        Callable::Slow(v) => (0..n).map(|i| it.call_f64(v, &[arg(i)])).collect(),
    }
}

/// Evaluate an interpreted function that may return a number or a list of numbers per sample.
/// Returns one column of samples per list element (a list result draws several curves).
fn sample_multi(it: &mut Interp, f: &crate::interp::Value, n: usize, arg: impl Fn(usize) -> f64) -> Vec<Vec<f64>> {
    use crate::interp::Value;
    let mut rows: Vec<Vec<f64>> = Vec::with_capacity(n);
    let mut width = 1;
    for i in 0..n {
        let row = match it.call_value(f, vec![Value::Num(arg(i))]) {
            Ok(Value::Num(v)) => vec![v],
            Ok(Value::Bool(b)) => vec![b as u8 as f64],
            Ok(Value::List(l)) => l
                .borrow()
                .iter()
                .map(|v| match v {
                    Value::Num(n) => *n,
                    _ => f64::NAN,
                })
                .collect(),
            Ok(_) => vec![f64::NAN],
            Err(e) => {
                if it.callback_err.is_none() {
                    it.callback_err = Some(e);
                }
                vec![f64::NAN]
            }
        };
        width = width.max(row.len());
        rows.push(row);
    }
    (0..width).map(|j| rows.iter().map(|r| r.get(j).copied().unwrap_or(f64::NAN)).collect()).collect()
}

fn split_runs(pts: impl Iterator<Item = (f64, f64)>, max_jump: f64) -> Vec<Vec<(f64, f64)>> {
    let mut runs = Vec::new();
    let mut cur: Vec<(f64, f64)> = Vec::new();
    for p in pts {
        if !p.0.is_finite() || !p.1.is_finite() {
            if cur.len() >= 2 {
                runs.push(std::mem::take(&mut cur));
            }
            cur.clear();
            continue;
        }
        if let Some(q) = cur.last() {
            if ((p.0 - q.0).powi(2) + (p.1 - q.1).powi(2)).sqrt() > max_jump {
                if cur.len() >= 2 {
                    runs.push(std::mem::take(&mut cur));
                }
                cur.clear();
            }
        }
        cur.push(p);
    }
    if cur.len() >= 2 {
        runs.push(cur);
    }
    runs
}

/// Sample every item of the scene into pixel-space primitives, in drawing order.
pub fn tessellate(it: &mut Interp, view: View, w: u32, h: u32) -> Vec<Prim> {
    let items = std::mem::take(&mut it.scene.items);
    let map = Map::new(view, w as f64, h as f64, it.scene.xlog, it.scene.ylog);
    let dark_bg = it.scene.background.is_dark();
    let mut out = Vec::new();
    let (wf, hf) = (w as f64, h as f64);
    let jump = 8.0 * wf.max(hf);
    let gpu_on = it.scene.gpu.unwrap_or_else(crate::gpu::global);
    for (k, item) in items.iter().enumerate() {
        let pick = |st: &Style, j: usize| {
            let c = st.color.unwrap_or(PALETTE[(k + j) % PALETTE.len()]);
            if st.color.is_none() && dark_bg && c == Color(0, 0, 0) { Color(255, 255, 255) } else { c }
        };
        match item {
            Item::Func { f, style } => {
                let n = (w as usize * 2).max(64);
                let u = |i: usize| i as f64 / (n - 1) as f64 * wf;
                let series = match f {
                    Callable::Fast(_) => vec![sample1(it, f, n, |i| map.wx(u(i)))],
                    Callable::Slow(v) => sample_multi(it, v, n, |i| map.wx(u(i))),
                };
                for (j, vals) in series.iter().enumerate() {
                    let pts = vals.iter().enumerate().map(|(i, y)| (u(i), map.py(*y)));
                    for run in split_runs(pts, jump) {
                        out.push(Prim::Line { pts: run, color: pick(style, j), width: style.width.unwrap_or(LINE_W), alpha: style.alpha });
                    }
                }
            }
            Item::Param { fx, fy, t0, t1, style } => {
                let mut n = 4000usize;
                let t0 = *t0;
                // on the GPU the curve is sampled 4x as densely
                let gpu_xy = match (gpu_on, fx, fy) {
                    (true, Callable::Fast(a), Callable::Fast(b)) => {
                        let n2 = 16000usize;
                        let dt2 = (t1 - t0) / (n2 - 1) as f64;
                        match (crate::gpu::eval_linear(a, t0, dt2, n2), crate::gpu::eval_linear(b, t0, dt2, n2)) {
                            (Some(x), Some(y)) => Some((x, y)),
                            _ => None,
                        }
                    }
                    _ => None,
                };
                let (px, py) = match gpu_xy {
                    Some((x, y)) => {
                        n = 16000;
                        (x.into_iter().map(f64::from).collect::<Vec<f64>>(), y.into_iter().map(f64::from).collect::<Vec<f64>>())
                    }
                    None => {
                        let dt = (t1 - t0) / (n - 1) as f64;
                        (sample1(it, fx, n, |i| t0 + dt * i as f64), sample1(it, fy, n, |i| t0 + dt * i as f64))
                    }
                };
                let _ = n;
                let pts = px.iter().zip(py.iter()).map(|(a, b)| (map.px(*a), map.py(*b)));
                for run in split_runs(pts, jump) {
                    out.push(Prim::Line { pts: run, color: pick(style, 0), width: style.width.unwrap_or(LINE_W), alpha: style.alpha });
                }
            }
            Item::Points { pts, style } => {
                let r = style.width.map(|w| w * 1.8).unwrap_or(DOT_R);
                out.push(Prim::Dots { pts: pts.iter().map(|p| (map.px(p.0), map.py(p.1))).collect(), color: pick(style, 0), r, alpha: style.alpha });
            }
            Item::Segment { a, b, style } => {
                let pts = vec![(map.px(a.0), map.py(a.1)), (map.px(b.0), map.py(b.1))];
                out.push(Prim::Line { pts, color: pick(style, 0), width: style.width.unwrap_or(LINE_W), alpha: style.alpha });
            }
            Item::Image { vals, nx, ny, x0, y0, x1, y1, cmap, lo, hi, alpha, smooth } => {
                let fin = vals.iter().copied().filter(|v| v.is_finite());
                let mn = fin.clone().fold(f64::INFINITY, f64::min);
                let mx = fin.fold(f64::NEG_INFINITY, f64::max);
                let (lo, hi) = (lo.unwrap_or(mn), hi.unwrap_or(mx));
                let span = if hi > lo { hi - lo } else { 1.0 };
                let mut rgb = Vec::with_capacity(vals.len() * 3);
                let mut ok = Vec::with_capacity(vals.len());
                for v in vals {
                    let c = crate::scene::colormap(cmap, (v - lo) / span);
                    rgb.extend_from_slice(&[c.0, c.1, c.2]);
                    ok.push(v.is_finite() as u8);
                }
                let (ax, bx) = (map.px(*x0), map.px(*x1));
                let (ay, by) = (map.py(*y1), map.py(*y0));
                if [ax, bx, ay, by].iter().all(|v| v.is_finite()) {
                    out.push(Prim::Image { x0: ax, y0: ay, x1: bx, y1: by, nx: *nx, ny: *ny, rgb, ok, alpha: *alpha, smooth: *smooth });
                }
            }
            Item::Polygon { pts, fill, style } => {
                let px: Vec<(f64, f64)> = pts.iter().map(|p| (map.px(p.0), map.py(p.1))).collect();
                if px.len() >= 3 && px.iter().all(|p| p.0.is_finite() && p.1.is_finite()) {
                    if *fill > 0.0 {
                        out.push(Prim::Fill { mask: poly_mask(&px, w as usize, h as usize), color: pick(style, 0), alpha: *fill });
                    }
                    let mut ring = px.clone();
                    ring.push(px[0]);
                    out.push(Prim::Line { pts: ring, color: pick(style, 0), width: style.width.unwrap_or(LINE_W), alpha: style.alpha });
                } else if px.len() >= 2 {
                    out.push(Prim::Line { pts: px, color: pick(style, 0), width: style.width.unwrap_or(LINE_W), alpha: style.alpha });
                }
            }
            Item::Implicit { f, style } => {
                let mut gx = ((w / 4) as usize).max(8);
                let mut gy = ((h / 4) as usize).max(8);
                // on the GPU the grid can be 4x denser (2 px cells) at no real cost
                let mut gpu_vals: Option<Vec<f64>> = None;
                if let (true, Callable::Fast(p)) = (gpu_on, f) {
                    let (g2x, g2y) = (((w / 2) as usize).max(8), ((h / 2) as usize).max(8));
                    if let Some(v) = crate::gpu::eval_grid(p, &map, g2x + 1, g2y + 1, (0.0, 0.0), (wf / g2x as f64, hf / g2y as f64)) {
                        gx = g2x;
                        gy = g2y;
                        gpu_vals = Some(v.into_iter().map(f64::from).collect());
                    }
                }
                let (cw, ch) = (wf / gx as f64, hf / gy as f64);
                let vals: Vec<f64> = if let Some(v) = gpu_vals { v } else { match f {
                    Callable::Fast(p) => par_map((gx + 1) * (gy + 1), |i| {
                        let (r, c) = (i / (gx + 1), i % (gx + 1));
                        p.eval(&[map.wx(c as f64 * cw), map.wy(r as f64 * ch)])
                    }),
                    Callable::Slow(v) => {
                        let mut o = Vec::with_capacity((gx + 1) * (gy + 1));
                        for r in 0..=gy {
                            for c in 0..=gx {
                                o.push(it.call_f64(v, &[map.wx(c as f64 * cw), map.wy(r as f64 * ch)]));
                            }
                        }
                        o
                    }
                } };
                let at = |r: usize, c: usize| vals[r * (gx + 1) + c];
                let mut segs = Vec::new();
                for r in 0..gy {
                    for c in 0..gx {
                        let corners = [(r, c), (r, c + 1), (r + 1, c + 1), (r + 1, c)];
                        let mut pts: [Option<(f64, f64)>; 4] = [None; 4];
                        for e in 0..4 {
                            let (ra, ca) = corners[e];
                            let (rb, cb) = corners[(e + 1) % 4];
                            let (va, vb) = (at(ra, ca), at(rb, cb));
                            if va.is_finite() && vb.is_finite() && (va < 0.0) != (vb < 0.0) {
                                let t = va / (va - vb);
                                let pa = (ca as f64 * cw, ra as f64 * ch);
                                let pb = (cb as f64 * cw, rb as f64 * ch);
                                pts[e] = Some((pa.0 + (pb.0 - pa.0) * t, pa.1 + (pb.1 - pa.1) * t));
                            }
                        }
                        let found: Vec<(usize, (f64, f64))> = pts.iter().enumerate().filter_map(|(i, p)| p.map(|p| (i, p))).collect();
                        match found.len() {
                            2 => segs.push([found[0].1, found[1].1]),
                            4 => {
                                segs.push([found[0].1, found[3].1]);
                                segs.push([found[1].1, found[2].1]);
                            }
                            _ => {}
                        }
                    }
                }
                out.push(Prim::Segs { segs, color: pick(style, 0), width: style.width.unwrap_or(LINE_W), alpha: style.alpha });
            }
            Item::Region { f, style } => {
                let (wi, hi) = (w as usize, h as usize);
                let truthy = |v: f64| v != 0.0 && !v.is_nan();
                let gpu_mask = match (gpu_on, f) {
                    (true, Callable::Fast(p)) => crate::gpu::eval_grid(p, &map, wi, hi, (0.5, 0.5), (1.0, 1.0)),
                    _ => None,
                };
                let mask: Vec<u8> = match f {
                    Callable::Fast(_) if gpu_mask.is_some() => gpu_mask.unwrap().into_iter().map(|v| (v != 0.0 && !v.is_nan()) as u8).collect(),
                    Callable::Fast(p) => par_map(wi * hi, |i| {
                        let (r, c) = (i / wi, i % wi);
                        truthy(p.eval(&[map.wx(c as f64 + 0.5), map.wy(r as f64 + 0.5)])) as u8 as f64
                    })
                    .into_iter()
                    .map(|v| v as u8)
                    .collect(),
                    Callable::Slow(v) => {
                        // interpreted conditions are sampled on a coarser grid (4x4 pixel blocks)
                        const B: usize = 4;
                        let mut m = vec![0u8; wi * hi];
                        for by in (0..hi).step_by(B) {
                            for bx in (0..wi).step_by(B) {
                                let val = it.call_f64(v, &[map.wx(bx as f64 + B as f64 / 2.0), map.wy(by as f64 + B as f64 / 2.0)]);
                                if truthy(val) {
                                    for y in by..(by + B).min(hi) {
                                        for x in bx..(bx + B).min(wi) {
                                            m[y * wi + x] = 1;
                                        }
                                    }
                                }
                            }
                        }
                        m
                    }
                };
                out.push(Prim::Fill { mask, color: pick(style, 0), alpha: style.alpha });
            }
            Item::Text { x, y, s, size, color, alpha, anchor, screen } => {
                let (px, py) = if *screen {
                    (if *x < 0.0 { wf + x } else { *x }, if *y < 0.0 { hf + y - size / 2.0 } else { y + size / 2.0 })
                } else {
                    (map.px(*x), map.py(*y))
                };
                if px.is_finite() && py.is_finite() {
                    out.push(Prim::Text { x: px, y: py, s: s.clone(), size: *size, color: color.unwrap_or(if dark_bg { Color(255, 255, 255) } else { Color(0, 0, 0) }), alpha: *alpha, anchor: *anchor });
                }
            }
        }
    }
    it.scene.items = items;
    out
}

pub fn nice_step(range: f64) -> f64 {
    let raw = range / 10.0;
    let mag = 10f64.powf(raw.log10().floor());
    let n = raw / mag;
    mag * if n < 1.5 { 1.0 } else if n < 3.5 { 2.0 } else if n < 7.5 { 5.0 } else { 10.0 }
}

fn fmt_tick(v: f64, step: f64) -> String {
    let dec = (-step.log10().floor()).max(0.0) as usize;
    let s = format!("{:.*}", dec, v);
    if s.starts_with("-0") && s.trim_start_matches("-0").trim_start_matches('.').chars().all(|c| c == '0') {
        s[1..].to_string()
    } else {
        s
    }
}

fn ticks(lo: f64, hi: f64, step: f64) -> Vec<f64> {
    let (a, b) = ((lo / step).ceil() as i64, (hi / step).floor() as i64);
    if b - a > 1000 {
        return Vec::new();
    }
    (a..=b).map(|k| k as f64 * step).collect()
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}


const TICK_SIZE: f64 = 14.0;

/// Tick values on a logarithmic axis: (value, is_decade, gets_label).
fn log_ticks(lo: f64, hi: f64) -> Vec<(f64, bool, bool)> {
    if !(lo > 0.0 && hi > lo) {
        return Vec::new();
    }
    let span = (hi / lo).log10();
    let (k0, k1) = (lo.log10().floor() as i32, hi.log10().ceil() as i32);
    if k1 - k0 > 300 {
        return Vec::new();
    }
    let mut v = Vec::new();
    for k in k0..=k1 {
        let d = 10f64.powi(k);
        for m in 1..=9 {
            let x = m as f64 * d;
            if x < lo * (1.0 - 1e-12) || x > hi * (1.0 + 1e-12) {
                continue;
            }
            if m > 1 && span > 6.0 {
                continue;
            }
            v.push((x, m == 1, m == 1 || (span <= 2.0 && (m == 2 || m == 5))));
        }
    }
    v
}

fn fmt_log(v: f64) -> String {
    let k = v.log10().round() as i32;
    let m = v / 10f64.powi(k);
    if (m - 1.0).abs() < 1e-9 && !(-3..=5).contains(&k) {
        return format!("1e{k}");
    }
    if v >= 1.0 {
        format!("{}", v.round() as i64)
    } else {
        format!("{:.*}", (-(v.log10().floor())) as usize, v)
    }
}

/// Build everything that is drawn for `view` at `w` x `h` pixels, back to front.
pub fn layout(it: &mut Interp, view: View, w: u32, h: u32) -> Plan {
    let sc = &it.scene;
    let (grid, show_x, show_y, show_axes, bg) = (sc.grid, sc.show_xticks, sc.show_yticks, sc.show_axes, sc.background);
    let map = Map::new(view, w as f64, h as f64, sc.xlog, sc.ylog);
    let view = map.view;
    let (wf, hf) = (w as f64, h as f64);
    let ink = if bg.is_dark() { Color(255, 255, 255) } else { Color(0, 0, 0) };
    let grid_c = bg.mix(ink, 0.11);
    let minor_c = bg.mix(ink, 0.055);
    let axis_c = bg.mix(ink, 0.67);
    let label_c = bg.mix(ink, 0.73);
    let mut prims = Vec::new();
    let mut lines = |segs: Vec<[(f64, f64); 2]>, color: Color, width: f64, prims: &mut Vec<Prim>| {
        if !segs.is_empty() {
            prims.push(Prim::Segs { segs, color, width, alpha: 1.0 });
        }
    };
    let polar = grid == GridKind::Polar && !map.xlog && !map.ylog;
    let (sx, sy) = (nice_step(view.xmax - view.xmin), nice_step(view.ymax - view.ymin));
    // x / y tick positions with labels: (value, label)
    let mut xt: Vec<(f64, String)> = Vec::new();
    let mut yt: Vec<(f64, String)> = Vec::new();
    if map.xlog {
        let t = log_ticks(view.xmin, view.xmax);
        if grid != GridKind::None {
            let major: Vec<_> = t.iter().filter(|v| v.1).map(|v| [(map.px(v.0), 0.0), (map.px(v.0), hf)]).collect();
            let minor: Vec<_> = t.iter().filter(|v| !v.1).map(|v| [(map.px(v.0), 0.0), (map.px(v.0), hf)]).collect();
            lines(minor, minor_c, 1.0, &mut prims);
            lines(major, grid_c, 1.0, &mut prims);
        }
        xt = t.iter().filter(|v| v.2).map(|v| (v.0, fmt_log(v.0))).collect();
    } else {
        let t = ticks(view.xmin, view.xmax, sx);
        if grid == GridKind::Cartesian {
            lines(t.iter().map(|x| [(map.px(*x), 0.0), (map.px(*x), hf)]).collect(), grid_c, 1.0, &mut prims);
        }
        xt = t.iter().filter(|x| x.abs() > sx * 0.01).map(|x| (*x, fmt_tick(*x, sx))).collect();
    }
    if map.ylog {
        let t = log_ticks(view.ymin, view.ymax);
        if grid != GridKind::None {
            let major: Vec<_> = t.iter().filter(|v| v.1).map(|v| [(0.0, map.py(v.0)), (wf, map.py(v.0))]).collect();
            let minor: Vec<_> = t.iter().filter(|v| !v.1).map(|v| [(0.0, map.py(v.0)), (wf, map.py(v.0))]).collect();
            lines(minor, minor_c, 1.0, &mut prims);
            lines(major, grid_c, 1.0, &mut prims);
        }
        yt = t.iter().filter(|v| v.2).map(|v| (v.0, fmt_log(v.0))).collect();
    } else {
        let t = ticks(view.ymin, view.ymax, sy);
        if grid == GridKind::Cartesian {
            lines(t.iter().map(|y| [(0.0, map.py(*y)), (wf, map.py(*y))]).collect(), grid_c, 1.0, &mut prims);
        }
        yt = t.iter().filter(|y| y.abs() > sy * 0.01).map(|y| (*y, fmt_tick(*y, sy))).collect();
    }
    if polar {
        // rings around the origin and rays every 15 degrees
        let far = [(view.xmin, view.ymin), (view.xmin, view.ymax), (view.xmax, view.ymin), (view.xmax, view.ymax)]
            .iter()
            .map(|(x, y)| (x * x + y * y).sqrt())
            .fold(0.0, f64::max);
        let step = nice_step(far * 1.4);
        let rings = ((far / step).ceil() as usize).min(200);
        for k in 1..=rings {
            let r = k as f64 * step;
            let pts: Vec<(f64, f64)> = (0..=180).map(|i| {
                let a = i as f64 / 180.0 * std::f64::consts::TAU;
                (map.px(r * a.cos()), map.py(r * a.sin()))
            }).collect();
            prims.push(Prim::Line { pts, color: grid_c, width: 1.0, alpha: 1.0 });
        }
        let rays: Vec<[(f64, f64); 2]> = (0..24).map(|i| {
            let a = i as f64 * std::f64::consts::TAU / 24.0;
            [(map.px(0.0), map.py(0.0)), (map.px(far * a.cos()), map.py(far * a.sin()))]
        }).collect();
        lines(rays, grid_c, 1.0, &mut prims);
        xt = (1..=rings).map(|k| (k as f64 * step, fmt_tick(k as f64 * step, step))).collect();
        yt = Vec::new();
    }
    // axes cross at the origin; on a log axis they sit on the left / bottom edge
    let ox = if map.xlog { 0.0 } else { map.px(0.0) };
    let oy = if map.ylog { hf } else { map.py(0.0) };
    if show_axes {
        lines(vec![[(ox, 0.0), (ox, hf)], [(0.0, oy), (wf, oy)]], axis_c, 1.5, &mut prims);
    }
    prims.extend(tessellate(it, view, w, h));
    if show_axes {
        let ay = oy.clamp(0.0, hf - 1.0);
        let ax = ox.clamp(0.0, wf - 1.0);
        if show_x {
            for (v, t) in &xt {
                let y = (ay + 13.0).min(hf - 9.0);
                prims.push(Prim::Text { x: map.px(*v), y, s: t.clone(), size: TICK_SIZE, color: label_c, alpha: 1.0, anchor: Anchor::Center });
            }
        }
        if show_y {
            for (v, t) in &yt {
                let right = ax > wf - 60.0;
                prims.push(Prim::Text {
                    x: if right { ax - 5.0 } else { ax + 5.0 },
                    y: map.py(*v),
                    s: t.clone(),
                    size: TICK_SIZE,
                    color: label_c,
                    alpha: 1.0,
                    anchor: if right { Anchor::Right } else { Anchor::Left },
                });
            }
        }
    }
    Plan { w: w as usize, h: h as usize, bg, prims }
}

pub fn render_svg(it: &mut Interp) -> String {
    let (w, h) = (it.scene.width, it.scene.height);
    let view = default_view(&it.scene);
    let plan = layout(it, view, w, h);
    let mut s = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\" font-family=\"monospace\">\n<rect width=\"100%\" height=\"100%\" fill=\"{}\"/>\n",
        plan.bg.hex()
    );
    let pts_attr = |pts: &[(f64, f64)]| pts.iter().map(|(x, y)| format!("{:.2},{:.2}", x.clamp(-1e6, 1e6), y.clamp(-1e6, 1e6))).collect::<Vec<_>>().join(" ");
    for p in &plan.prims {
        match p {
            Prim::Line { pts, color, width, alpha } => {
                s += &format!("<polyline fill=\"none\" stroke=\"{}\" stroke-opacity=\"{}\" stroke-width=\"{}\" stroke-linejoin=\"round\" points=\"{}\"/>\n", color.hex(), alpha, width, pts_attr(pts));
            }
            Prim::Segs { segs, color, width, alpha } => {
                let mut d = String::new();
                for [a, b] in segs {
                    d += &format!("M{:.2} {:.2}L{:.2} {:.2}", a.0, a.1, b.0, b.1);
                }
                s += &format!("<path fill=\"none\" stroke=\"{}\" stroke-opacity=\"{}\" stroke-width=\"{}\" d=\"{}\"/>\n", color.hex(), alpha, width, d);
            }
            Prim::Dots { pts, color, r, alpha } => {
                for (x, y) in pts {
                    s += &format!("<circle cx=\"{:.2}\" cy=\"{:.2}\" r=\"{}\" fill=\"{}\" fill-opacity=\"{}\"/>\n", x, y, r, color.hex(), alpha);
                }
            }
            Prim::Image { x0, y0, x1, y1, nx, ny, rgb, ok, alpha, .. } => {
                let (cw, ch) = ((x1 - x0) / *nx as f64, (y1 - y0) / *ny as f64);
                s += &format!("<g fill-opacity=\"{alpha}\" shape-rendering=\"crispEdges\">\n");
                for r in 0..*ny {
                    for c in 0..*nx {
                        let i = r * nx + c;
                        if ok[i] != 0 {
                            // row 0 is the bottom row
                            let y = y0 + (*ny - 1 - r) as f64 * ch;
                            s += &format!("<rect x=\"{:.2}\" y=\"{:.2}\" width=\"{:.2}\" height=\"{:.2}\" fill=\"#{:02x}{:02x}{:02x}\"/>\n", x0 + c as f64 * cw, y, cw + 0.5, ch + 0.5, rgb[i * 3], rgb[i * 3 + 1], rgb[i * 3 + 2]);
                        }
                    }
                }
                s += "</g>\n";
            }
            Prim::Fill { mask, color, alpha } => {
                s += &format!("<g fill=\"{}\" fill-opacity=\"{}\" shape-rendering=\"crispEdges\">\n", color.hex(), alpha);
                for y in 0..plan.h {
                    let row = &mask[y * plan.w..(y + 1) * plan.w];
                    let mut x = 0;
                    while x < plan.w {
                        if row[x] != 0 {
                            let x0 = x;
                            while x < plan.w && row[x] != 0 {
                                x += 1;
                            }
                            s += &format!("<rect x=\"{x0}\" y=\"{y}\" width=\"{}\" height=\"1\"/>\n", x - x0);
                        } else {
                            x += 1;
                        }
                    }
                }
                s += "</g>\n";
            }
            Prim::Text { x, y, s: t, size, color, alpha, anchor } => {
                let a = match anchor {
                    Anchor::Left => "start",
                    Anchor::Center => "middle",
                    Anchor::Right => "end",
                };
                s += &format!("<text x=\"{:.2}\" y=\"{:.2}\" font-size=\"{:.1}\" fill=\"{}\" fill-opacity=\"{}\" text-anchor=\"{}\" dominant-baseline=\"central\">{}</text>\n", x, y, size * 0.85, color.hex(), alpha, a, esc(t));
            }
        }
    }
    if !it.scene.title.is_empty() {
        let c = if plan.bg.is_dark() { "#eee" } else { "#222" };
        s += &format!("<text x=\"{}\" y=\"22\" text-anchor=\"middle\" font-size=\"15\" font-family=\"sans-serif\" fill=\"{c}\">{}</text>\n", w / 2, esc(&it.scene.title));
    }
    s += "</svg>\n";
    s
}

// ---------------- PNG / window backend (CPU rasteriser, no dependencies) ----------------

pub struct Canvas {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u8>,
}

impl Canvas {
    pub fn new(w: usize, h: usize) -> Self {
        Canvas { w, h, px: vec![255; w * h * 3] }
    }
    pub fn filled(w: usize, h: usize, c: Color) -> Self {
        let mut px = Vec::with_capacity(w * h * 3);
        for _ in 0..w * h {
            px.extend_from_slice(&[c.0, c.1, c.2]);
        }
        Canvas { w, h, px }
    }
    fn blend(&mut self, x: usize, y: usize, c: Color, a: f64) {
        let i = (y * self.w + x) * 3;
        for (k, v) in [c.0, c.1, c.2].into_iter().enumerate() {
            self.px[i + k] = (self.px[i + k] as f64 * (1.0 - a) + v as f64 * a).round() as u8;
        }
    }
    /// Walk the pixels near the capsule a-b of the given width, calling `f(x, y, coverage)`.
    fn seg_cov(&self, a: (f64, f64), b: (f64, f64), width: f64, mut f: impl FnMut(usize, usize, f64)) {
        if !(a.0.is_finite() && a.1.is_finite() && b.0.is_finite() && b.1.is_finite()) {
            return;
        }
        let hw = width / 2.0 + 0.5;
        let x0 = ((a.0.min(b.0) - hw).floor().max(0.0)) as usize;
        let y0 = ((a.1.min(b.1) - hw).floor().max(0.0)) as usize;
        let x1 = ((a.0.max(b.0) + hw).ceil().min(self.w as f64 - 1.0)).max(-1.0);
        let y1 = ((a.1.max(b.1) + hw).ceil().min(self.h as f64 - 1.0)).max(-1.0);
        if x1 < 0.0 || y1 < 0.0 {
            return;
        }
        let (x1, y1) = (x1 as usize, y1 as usize);
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len2 = dx * dx + dy * dy;
        for y in y0..=y1 {
            for x in x0..=x1 {
                let (cx, cy) = (x as f64 + 0.5, y as f64 + 0.5);
                let t = if len2 == 0.0 { 0.0 } else { (((cx - a.0) * dx + (cy - a.1) * dy) / len2).clamp(0.0, 1.0) };
                let d = ((cx - (a.0 + t * dx)).powi(2) + (cy - (a.1 + t * dy)).powi(2)).sqrt();
                let cov = (width / 2.0 + 0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    f(x, y, cov);
                }
            }
        }
    }
    pub fn seg(&mut self, a: (f64, f64), b: (f64, f64), width: f64, c: Color) {
        let mut hits = Vec::new();
        self.seg_cov(a, b, width, |x, y, cov| hits.push((x, y, cov)));
        for (x, y, cov) in hits {
            self.blend(x, y, c, cov);
        }
    }
    /// Stroke many segments as ONE shape: overlaps (joints) do not get darker when `alpha < 1`.
    pub fn stroke(&mut self, segs: impl Iterator<Item = [(f64, f64); 2]>, width: f64, c: Color, alpha: f64) {
        if alpha >= 0.999 {
            for [a, b] in segs {
                self.seg(a, b, width, c);
            }
            return;
        }
        // Coverage is accumulated only inside the strokes' bounding box: a short translucent
        // line must not cost a pass over the whole canvas.
        let segs: Vec<[(f64, f64); 2]> = segs.collect();
        let (mut lx, mut ly, mut hx, mut hy) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for [a, b] in &segs {
            for p in [a, b] {
                if p.0.is_finite() && p.1.is_finite() {
                    lx = lx.min(p.0);
                    hx = hx.max(p.0);
                    ly = ly.min(p.1);
                    hy = hy.max(p.1);
                }
            }
        }
        if lx > hx {
            return;
        }
        let hw = width / 2.0 + 1.5;
        let bx0 = (lx - hw).floor().max(0.0) as usize;
        let by0 = (ly - hw).floor().max(0.0) as usize;
        let bx1 = (hx + hw).ceil().min(self.w as f64 - 1.0);
        let by1 = (hy + hw).ceil().min(self.h as f64 - 1.0);
        if bx1 < bx0 as f64 || by1 < by0 as f64 {
            return;
        }
        let (bx1, by1) = (bx1 as usize, by1 as usize);
        let bw = bx1 - bx0 + 1;
        let mut cov = vec![0f32; bw * (by1 - by0 + 1)];
        for [a, b] in segs {
            self.seg_cov(a, b, width, |x, y, v| {
                if x >= bx0 && x <= bx1 && y >= by0 && y <= by1 {
                    let slot = &mut cov[(y - by0) * bw + (x - bx0)];
                    *slot = slot.max(v as f32);
                }
            });
        }
        for (i, &v) in cov.iter().enumerate() {
            if v > 0.0 {
                self.blend(bx0 + i % bw, by0 + i / bw, c, v as f64 * alpha);
            }
        }
    }
    pub fn dot(&mut self, p: (f64, f64), r: f64, c: Color, alpha: f64) {
        let mut hits = Vec::new();
        self.seg_cov(p, p, r * 2.0, |x, y, cov| hits.push((x, y, cov)));
        for (x, y, cov) in hits {
            self.blend(x, y, c, cov * alpha);
        }
    }
    /// Heat map: nearest-cell or bilinear sampling of an `nx * ny` RGB grid (row 0 at the bottom).
    fn draw_image(&mut self, r: (f64, f64, f64, f64), n: (usize, usize), rgb: &[u8], ok: &[u8], alpha: f64, smooth: bool) {
        let (nx, ny) = n;
        let (x0, y0, x1, y1) = r;
        if nx == 0 || ny == 0 || x1 == x0 || y1 == y0 {
            return;
        }
        let (px0, px1) = (x0.min(x1).floor().max(0.0) as usize, (x0.max(x1).ceil().min(self.w as f64)).max(0.0) as usize);
        let (py0, py1) = (y0.min(y1).floor().max(0.0) as usize, (y0.max(y1).ceil().min(self.h as f64)).max(0.0) as usize);
        for py in py0..py1 {
            let v = (py as f64 + 0.5 - y0) / (y1 - y0); // 0 at the top
            if !(0.0..1.0).contains(&v) {
                continue;
            }
            let fy = (1.0 - v) * ny as f64; // cell coordinate, row 0 at the bottom
            for px in px0..px1 {
                let u = (px as f64 + 0.5 - x0) / (x1 - x0);
                if !(0.0..1.0).contains(&u) {
                    continue;
                }
                let fx = u * nx as f64;
                let cell = |c: usize, r: usize| (r.min(ny - 1) * nx + c.min(nx - 1)) as usize;
                let col = if smooth {
                    // bilinear between cell centres
                    let (gx, gy) = ((fx - 0.5).max(0.0), (fy - 0.5).max(0.0));
                    let (ix, iy) = (gx.floor() as usize, gy.floor() as usize);
                    let (tx, ty) = (gx - ix as f64, gy - iy as f64);
                    let idx = [cell(ix, iy), cell(ix + 1, iy), cell(ix, iy + 1), cell(ix + 1, iy + 1)];
                    let wts = [(1.0 - tx) * (1.0 - ty), tx * (1.0 - ty), (1.0 - tx) * ty, tx * ty];
                    let mut wsum = 0.0;
                    let mut acc = [0.0f64; 3];
                    for (i, wt) in idx.iter().zip(wts) {
                        if ok[*i] != 0 {
                            wsum += wt;
                            for k in 0..3 {
                                acc[k] += rgb[i * 3 + k] as f64 * wt;
                            }
                        }
                    }
                    if wsum <= 0.0 {
                        continue;
                    }
                    Color((acc[0] / wsum).round() as u8, (acc[1] / wsum).round() as u8, (acc[2] / wsum).round() as u8)
                } else {
                    let i = cell(fx as usize, fy as usize);
                    if ok[i] == 0 {
                        continue;
                    }
                    Color(rgb[i * 3], rgb[i * 3 + 1], rgb[i * 3 + 2])
                };
                self.blend(px, py, col, alpha);
            }
        }
    }
    fn fill_mask(&mut self, mask: &[u8], c: Color, alpha: f64) {
        for (i, m) in mask.iter().enumerate() {
            if *m != 0 {
                self.blend(i % self.w, i / self.w, c, alpha);
            }
        }
    }
    /// Text with the built-in 7x14 font scaled to `size` pixels tall (nearest neighbour).
    pub fn text_sized(&mut self, x: f64, y_mid: f64, s: &str, size: f64, c: Color, alpha: f64, anchor: Anchor) {
        use crate::font::{FONT, FONT_H, FONT_W};
        let scale = (size / FONT_H as f64).max(0.05);
        let cw = FONT_W as f64 * scale;
        let total = cw * s.chars().count() as f64;
        let x0 = match anchor {
            Anchor::Left => x,
            Anchor::Center => x - total / 2.0,
            Anchor::Right => x - total,
        };
        let y0 = y_mid - FONT_H as f64 * scale / 2.0;
        let ph = (FONT_H as f64 * scale).ceil() as i64;
        let pw = cw.ceil() as i64;
        for (k, ch) in s.chars().enumerate() {
            let code = ch as usize;
            if !(33..=126).contains(&code) {
                continue;
            }
            let rows = &FONT[code - 32];
            let gx = (x0 + k as f64 * cw).round() as i64;
            let gy = y0.round() as i64;
            for dy in 0..ph {
                let sy = ((dy as f64 + 0.5) / scale) as usize;
                if sy >= FONT_H {
                    continue;
                }
                for dx in 0..pw {
                    let sx = ((dx as f64 + 0.5) / scale) as usize;
                    if sx >= FONT_W || rows[sy] >> (FONT_W - 1 - sx) & 1 == 0 {
                        continue;
                    }
                    let (px, py) = (gx + dx, gy + dy);
                    if px >= 0 && py >= 0 && (px as usize) < self.w && (py as usize) < self.h {
                        self.blend(px as usize, py as usize, c, alpha);
                    }
                }
            }
        }
    }
}

impl Canvas {
    /// Translucent filled rectangle (UI overlays).
    pub fn fill_rect_a(&mut self, x: i64, y: i64, w: i64, h: i64, c: Color, a: f64) {
        for yy in y.max(0)..(y + h).min(self.h as i64) {
            for xx in x.max(0)..(x + w).min(self.w as i64) {
                self.blend(xx as usize, yy as usize, c, a);
            }
        }
    }
    pub fn fill_rect(&mut self, x: i64, y: i64, w: i64, h: i64, c: Color) {
        for yy in y.max(0)..(y + h).min(self.h as i64) {
            for xx in x.max(0)..(x + w).min(self.w as i64) {
                self.blend(xx as usize, yy as usize, c, 1.0);
            }
        }
    }
    /// Copy `src` into this canvas with its left edge at column `dx`.
    pub fn blit(&mut self, src: &Canvas, dx: usize) {
        for y in 0..src.h.min(self.h) {
            let n = src.w.min(self.w.saturating_sub(dx));
            let (d, s) = ((y * self.w + dx) * 3, y * src.w * 3);
            self.px[d..d + n * 3].copy_from_slice(&src.px[s..s + n * 3]);
        }
    }
    /// Draw one ASCII glyph from the 7x14 font, clipped to `clip` = (x0, y0, x1, y1).
    pub fn glyph(&mut self, x: i64, y: i64, ch: char, c: Color, clip: (i64, i64, i64, i64)) {
        use crate::font::{FONT, FONT_H, FONT_W};
        let code = ch as usize;
        if !(32..=126).contains(&code) {
            return;
        }
        for (ry, bits) in FONT[code - 32].iter().enumerate().take(FONT_H) {
            for rx in 0..FONT_W {
                if bits >> (FONT_W - 1 - rx) & 1 == 1 {
                    let (px, py) = (x + rx as i64, y + ry as i64);
                    if px >= clip.0 && py >= clip.1 && px < clip.2 && py < clip.3 && px < self.w as i64 && py < self.h as i64 && px >= 0 && py >= 0 {
                        self.blend(px as usize, py as usize, c, 1.0);
                    }
                }
            }
        }
    }
}

impl Canvas {
    /// Small text badge using the full ASCII font, on a solid background.
    pub fn label(&mut self, x: i64, y: i64, s: &str, fg: Color, bg: Color) {
        use crate::font::{FONT_H, FONT_W};
        let w = (s.chars().count() * FONT_W) as i64 + 8;
        self.fill_rect(x, y, w, FONT_H as i64 + 6, bg);
        let clip = (0, 0, self.w as i64, self.h as i64);
        for (k, ch) in s.chars().enumerate() {
            self.glyph(x + 4 + (k * FONT_W) as i64, y + 3, ch, fg, clip);
        }
    }
}

impl Canvas {
    pub fn to_bgra(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.w * self.h * 4);
        for p in self.px.chunks_exact(3) {
            out.extend_from_slice(&[p[2], p[1], p[0], 0]);
        }
        out
    }
}

/// Draw a layout into a canvas.
pub fn paint(plan: &Plan) -> Canvas {
    let mut cv = Canvas::filled(plan.w, plan.h, plan.bg);
    for p in &plan.prims {
        match p {
            Prim::Line { pts, color, width, alpha } => cv.stroke(pts.windows(2).map(|w| [w[0], w[1]]), *width, *color, *alpha),
            Prim::Segs { segs, color, width, alpha } => cv.stroke(segs.iter().copied(), *width, *color, *alpha),
            Prim::Dots { pts, color, r, alpha } => {
                for p in pts {
                    cv.dot(*p, *r, *color, *alpha);
                }
            }
            Prim::Fill { mask, color, alpha } => cv.fill_mask(mask, *color, *alpha),
            Prim::Image { x0, y0, x1, y1, nx, ny, rgb, ok, alpha, smooth } => cv.draw_image((*x0, *y0, *x1, *y1), (*nx, *ny), rgb, ok, *alpha, *smooth),
            Prim::Text { x, y, s, size, color, alpha, anchor } => cv.text_sized(*x, *y, s, *size, *color, *alpha, *anchor),
        }
    }
    cv
}

fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (n, t) in table.iter_mut().enumerate() {
        let mut c = n as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB88320 ^ (c >> 1) } else { c >> 1 };
        }
        *t = c;
    }
    let mut c = 0xFFFF_FFFFu32;
    for b in data {
        c = table[((c ^ *b as u32) & 0xFF) as usize] ^ (c >> 8);
    }
    c ^ 0xFFFF_FFFF
}

pub fn encode_png(w: usize, h: usize, rgb: &[u8]) -> Vec<u8> {
    let mut raw = Vec::with_capacity((w * 3 + 1) * h);
    for row in rgb.chunks(w * 3) {
        raw.push(0);
        raw.extend_from_slice(row);
    }
    let mut z = vec![0x78, 0x01];
    let mut chunks = raw.chunks(65535).peekable();
    while let Some(c) = chunks.next() {
        z.push(if chunks.peek().is_none() { 1 } else { 0 });
        z.extend_from_slice(&(c.len() as u16).to_le_bytes());
        z.extend_from_slice(&(!(c.len() as u16)).to_le_bytes());
        z.extend_from_slice(c);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for byte in &raw {
        a = (a + *byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    z.extend_from_slice(&((b << 16) | a).to_be_bytes());
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut chunk = |ty: &[u8; 4], data: &[u8]| {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut body = ty.to_vec();
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc32(&body).to_be_bytes());
    };
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&(w as u32).to_be_bytes());
    ihdr.extend_from_slice(&(h as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(b"IHDR", &ihdr);
    chunk(b"IDAT", &z);
    chunk(b"IEND", &[]);
    out
}

pub fn render_png(it: &mut Interp) -> Vec<u8> {
    let (w, h) = (it.scene.width, it.scene.height);
    let view = default_view(&it.scene);
    let cv = draw_canvas(it, view, w, h);
    encode_png(cv.w, cv.h, &cv.px)
}

/// Rasterise the scene for `view` into a fresh canvas (used by PNG export and the window).
pub fn draw_canvas(it: &mut Interp, view: View, w: u32, h: u32) -> Canvas {
    let plan = layout(it, view, w, h);
    if it.scene.gpu.unwrap_or_else(crate::gpu::global) {
        if let Some(c) = crate::gpu::paint(&plan) {
            return c;
        }
    }
    paint(&plan)
}
