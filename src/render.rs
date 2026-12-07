//! Sampling ("tessellation") of the scene into world-space geometry, plus
//! SVG and PNG backends. A future window/GPU frontend reuses `tessellate`.
use crate::fast::par_map;
use crate::interp::Interp;
use crate::scene::*;

pub enum Cmd {
    Poly(Vec<(f64, f64)>, Color),
    Dots(Vec<(f64, f64)>, Color),
    Segs(Vec<[(f64, f64); 2]>, Color),
}

pub fn default_view(scene: &Scene) -> View {
    scene.view.unwrap_or_else(|| {
        let half_x = 10.0;
        let half_y = half_x * scene.height as f64 / scene.width as f64;
        View { xmin: -half_x, xmax: half_x, ymin: -half_y, ymax: half_y }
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

pub fn tessellate(it: &mut Interp, view: View, w: u32, h: u32) -> Vec<Cmd> {
    let items = std::mem::take(&mut it.scene.items);
    let mut cmds = Vec::new();
    let (xs, ys) = (view.xmax - view.xmin, view.ymax - view.ymin);
    for (k, item) in items.iter().enumerate() {
        let pick = |c: &Option<Color>| c.unwrap_or(PALETTE[k % PALETTE.len()]);
        match item {
            Item::Func { f, color } => {
                let n = (w as usize * 2).max(64);
                let dx = xs / (n - 1) as f64;
                let x0 = view.xmin;
                let series = match f {
                    Callable::Fast(_) => vec![sample1(it, f, n, |i| x0 + dx * i as f64)],
                    Callable::Slow(v) => sample_multi(it, v, n, |i| x0 + dx * i as f64),
                };
                for (j, vals) in series.iter().enumerate() {
                    let col = color.unwrap_or(PALETTE[(k + j) % PALETTE.len()]);
                    let pts = vals.iter().enumerate().map(|(i, y)| (x0 + dx * i as f64, *y));
                    for run in split_runs(pts, 8.0 * ys.max(xs)) {
                        cmds.push(Cmd::Poly(run, col));
                    }
                }
            }
            Item::Param { fx, fy, t0, t1, color } => {
                let n = 4000usize;
                let dt = (t1 - t0) / (n - 1) as f64;
                let t0 = *t0;
                let px = sample1(it, fx, n, |i| t0 + dt * i as f64);
                let py = sample1(it, fy, n, |i| t0 + dt * i as f64);
                let pts = px.iter().zip(py.iter()).map(|(a, b)| (*a, *b));
                for run in split_runs(pts, 8.0 * ys.max(xs)) {
                    cmds.push(Cmd::Poly(run, pick(color)));
                }
            }
            Item::Points { pts, color } => cmds.push(Cmd::Dots(pts.clone(), pick(color))),
            Item::Segment { a, b, color } => cmds.push(Cmd::Poly(vec![*a, *b], pick(color))),
            Item::Implicit { f, color } => {
                let gx = ((w / 4) as usize).max(8);
                let gy = ((h / 4) as usize).max(8);
                let (cw, ch) = (xs / gx as f64, ys / gy as f64);
                let (x0, y0) = (view.xmin, view.ymin);
                let vals: Vec<f64> = match f {
                    Callable::Fast(p) => par_map((gx + 1) * (gy + 1), |i| {
                        let (r, c) = (i / (gx + 1), i % (gx + 1));
                        p.eval(&[x0 + c as f64 * cw, y0 + r as f64 * ch])
                    }),
                    Callable::Slow(v) => {
                        let mut out = Vec::with_capacity((gx + 1) * (gy + 1));
                        for r in 0..=gy {
                            for c in 0..=gx {
                                out.push(it.call_f64(v, &[x0 + c as f64 * cw, y0 + r as f64 * ch]));
                            }
                        }
                        out
                    }
                };
                let at = |r: usize, c: usize| vals[r * (gx + 1) + c];
                let mut segs = Vec::new();
                for r in 0..gy {
                    for c in 0..gx {
                        let corners = [(r, c), (r, c + 1), (r + 1, c + 1), (r + 1, c)];
                        // edges: bottom, right, top, left
                        let mut pts: [Option<(f64, f64)>; 4] = [None; 4];
                        for e in 0..4 {
                            let (ra, ca) = corners[e];
                            let (rb, cb) = corners[(e + 1) % 4];
                            let (va, vb) = (at(ra, ca), at(rb, cb));
                            if va.is_finite() && vb.is_finite() && (va < 0.0) != (vb < 0.0) {
                                let t = va / (va - vb);
                                let pa = (x0 + ca as f64 * cw, y0 + ra as f64 * ch);
                                let pb = (x0 + cb as f64 * cw, y0 + rb as f64 * ch);
                                pts[e] = Some((pa.0 + (pb.0 - pa.0) * t, pa.1 + (pb.1 - pa.1) * t));
                            }
                        }
                        let found: Vec<(usize, (f64, f64))> =
                            pts.iter().enumerate().filter_map(|(i, p)| p.map(|p| (i, p))).collect();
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
                cmds.push(Cmd::Segs(segs, pick(color)));
            }
        }
    }
    it.scene.items = items;
    cmds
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

pub fn render_svg(it: &mut Interp) -> String {
    let (w, h) = (it.scene.width, it.scene.height);
    let view = default_view(&it.scene);
    let cmds = tessellate(it, view, w, h);
    let (wf, hf) = (w as f64, h as f64);
    let px = |x: f64| ((x - view.xmin) / (view.xmax - view.xmin) * wf).clamp(-1e6, 1e6);
    let py = |y: f64| ((view.ymax - y) / (view.ymax - view.ymin) * hf).clamp(-1e6, 1e6);
    let mut s = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\" font-family=\"sans-serif\" font-size=\"11\">\n<rect width=\"100%\" height=\"100%\" fill=\"white\"/>\n"
    );
    let (sx, sy) = (nice_step(view.xmax - view.xmin), nice_step(view.ymax - view.ymin));
    let (ax, ay) = (px(0.0).clamp(0.0, wf), py(0.0).clamp(0.0, hf));
    if it.scene.grid {
        for x in ticks(view.xmin, view.xmax, sx) {
            s += &format!("<line x1=\"{0:.2}\" y1=\"0\" x2=\"{0:.2}\" y2=\"{h}\" stroke=\"#e3e3e3\"/>\n", px(x));
        }
        for y in ticks(view.ymin, view.ymax, sy) {
            s += &format!("<line x1=\"0\" y1=\"{0:.2}\" x2=\"{w}\" y2=\"{0:.2}\" stroke=\"#e3e3e3\"/>\n", py(y));
        }
    }
    s += &format!("<line x1=\"{ax:.2}\" y1=\"0\" x2=\"{ax:.2}\" y2=\"{h}\" stroke=\"#555\" stroke-width=\"1.5\"/>\n");
    s += &format!("<line x1=\"0\" y1=\"{ay:.2}\" x2=\"{w}\" y2=\"{ay:.2}\" stroke=\"#555\" stroke-width=\"1.5\"/>\n");
    for x in ticks(view.xmin, view.xmax, sx) {
        if x.abs() > sx * 0.01 {
            s += &format!("<text x=\"{:.2}\" y=\"{:.2}\" fill=\"#444\" text-anchor=\"middle\">{}</text>\n", px(x), (ay + 14.0).min(hf - 4.0), fmt_tick(x, sx));
        }
    }
    for y in ticks(view.ymin, view.ymax, sy) {
        if y.abs() > sy * 0.01 {
            s += &format!("<text x=\"{:.2}\" y=\"{:.2}\" fill=\"#444\" text-anchor=\"{}\">{}</text>\n", if ax > wf - 40.0 { ax - 5.0 } else { ax + 5.0 }, py(y) + 4.0, if ax > wf - 40.0 { "end" } else { "start" }, fmt_tick(y, sy));
        }
    }
    for c in &cmds {
        match c {
            Cmd::Poly(pts, col) => {
                let p: Vec<String> = pts.iter().map(|(x, y)| format!("{:.2},{:.2}", px(*x), py(*y))).collect();
                s += &format!("<polyline fill=\"none\" stroke=\"{}\" stroke-width=\"2.2\" stroke-linejoin=\"round\" points=\"{}\"/>\n", col.hex(), p.join(" "));
            }
            Cmd::Dots(pts, col) => {
                for (x, y) in pts {
                    s += &format!("<circle cx=\"{:.2}\" cy=\"{:.2}\" r=\"4\" fill=\"{}\"/>\n", px(*x), py(*y), col.hex());
                }
            }
            Cmd::Segs(segs, col) => {
                let mut d = String::new();
                for [a, b] in segs {
                    d += &format!("M{:.2} {:.2}L{:.2} {:.2}", px(a.0), py(a.1), px(b.0), py(b.1));
                }
                s += &format!("<path fill=\"none\" stroke=\"{}\" stroke-width=\"2.2\" d=\"{}\"/>\n", col.hex(), d);
            }
        }
    }
    if !it.scene.title.is_empty() {
        s += &format!("<text x=\"{}\" y=\"22\" text-anchor=\"middle\" font-size=\"15\" fill=\"#222\">{}</text>\n", w / 2, esc(&it.scene.title));
    }
    s += "</svg>\n";
    s
}

// ---------------- PNG backend (CPU rasteriser, no dependencies) ----------------

pub struct Canvas {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u8>,
}

impl Canvas {
    pub fn new(w: usize, h: usize) -> Self {
        Canvas { w, h, px: vec![255; w * h * 3] }
    }
    fn blend(&mut self, x: usize, y: usize, c: Color, a: f64) {
        let i = (y * self.w + x) * 3;
        for (k, v) in [c.0, c.1, c.2].into_iter().enumerate() {
            self.px[i + k] = (self.px[i + k] as f64 * (1.0 - a) + v as f64 * a).round() as u8;
        }
    }
    pub fn seg(&mut self, a: (f64, f64), b: (f64, f64), width: f64, c: Color) {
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
                    self.blend(x, y, c, cov);
                }
            }
        }
    }
    pub fn dot(&mut self, p: (f64, f64), r: f64, c: Color) {
        self.seg(p, p, r * 2.0, c);
    }
}


const GLYPHS: [(char, [u8; 7]); 12] = [
    ('0', [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110]),
    ('1', [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110]),
    ('2', [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111]),
    ('3', [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110]),
    ('4', [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010]),
    ('5', [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110]),
    ('6', [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110]),
    ('7', [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000]),
    ('8', [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110]),
    ('9', [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100]),
    ('-', [0, 0, 0, 0b11111, 0, 0, 0]),
    ('.', [0, 0, 0, 0, 0, 0b01100, 0b01100]),
];

impl Canvas {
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

pub const TEXT_W: usize = 6;
pub const TEXT_H: usize = 7;

impl Canvas {
    /// Draw digits, '-' and '.' with a built-in 5x7 font. (x, y) is the top-left.
    pub fn text(&mut self, x: i64, y: i64, s: &str, c: Color) {
        for (k, ch) in s.chars().enumerate() {
            let Some((_, rows)) = GLYPHS.iter().find(|(g, _)| *g == ch) else { continue };
            for (ry, bits) in rows.iter().enumerate() {
                for rx in 0..5 {
                    if bits >> (4 - rx) & 1 == 1 {
                        let (px, py) = (x + (k * TEXT_W) as i64 + rx as i64, y + ry as i64);
                        if px >= 0 && py >= 0 && (px as usize) < self.w && (py as usize) < self.h {
                            self.blend(px as usize, py as usize, c, 1.0);
                        }
                    }
                }
            }
        }
    }
    pub fn to_bgra(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.w * self.h * 4);
        for p in self.px.chunks_exact(3) {
            out.extend_from_slice(&[p[2], p[1], p[0], 0]);
        }
        out
    }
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
    let (w, h) = (w as usize, h as usize);
    let cmds = tessellate(it, view, w as u32, h as u32);
    let mut cv = Canvas::new(w, h);
    let (wf, hf) = (w as f64, h as f64);
    let px = |p: (f64, f64)| {
        (
            ((p.0 - view.xmin) / (view.xmax - view.xmin) * wf).clamp(-1e6, 1e6),
            ((view.ymax - p.1) / (view.ymax - view.ymin) * hf).clamp(-1e6, 1e6),
        )
    };
    let (sx, sy) = (nice_step(view.xmax - view.xmin), nice_step(view.ymax - view.ymin));
    if it.scene.grid {
        for x in ticks(view.xmin, view.xmax, sx) {
            let a = px((x, view.ymin)).0;
            cv.seg((a, 0.0), (a, hf), 1.0, Color(227, 227, 227));
        }
        for y in ticks(view.ymin, view.ymax, sy) {
            let a = px((view.xmin, y)).1;
            cv.seg((0.0, a), (wf, a), 1.0, Color(227, 227, 227));
        }
    }
    let o = px((0.0, 0.0));
    cv.seg((o.0, 0.0), (o.0, hf), 1.5, Color(85, 85, 85));
    cv.seg((0.0, o.1), (wf, o.1), 1.5, Color(85, 85, 85));
    for c in &cmds {
        match c {
            Cmd::Poly(pts, col) => {
                for p in pts.windows(2) {
                    cv.seg(px(p[0]), px(p[1]), 2.2, *col);
                }
            }
            Cmd::Dots(pts, col) => {
                for p in pts {
                    cv.dot(px(*p), 4.0, *col);
                }
            }
            Cmd::Segs(segs, col) => {
                for [a, b] in segs {
                    cv.seg(px(*a), px(*b), 2.2, *col);
                }
            }
        }
    }
    // tick labels
    let lab = Color(68, 68, 68);
    let ay = o.1.clamp(0.0, hf - 1.0);
    let ax = o.0.clamp(0.0, wf - 1.0);
    for x in ticks(view.xmin, view.xmax, sx) {
        if x.abs() > sx * 0.01 {
            let t = fmt_tick(x, sx);
            let px_ = px((x, 0.0)).0 as i64 - (t.len() * TEXT_W) as i64 / 2;
            cv.text(px_, (ay as i64 + 5).min(h as i64 - TEXT_H as i64 - 2), &t, lab);
        }
    }
    for y in ticks(view.ymin, view.ymax, sy) {
        if y.abs() > sy * 0.01 {
            let t = fmt_tick(y, sy);
            let tx = if ax > wf - 60.0 { ax as i64 - 5 - (t.len() * TEXT_W) as i64 } else { ax as i64 + 5 };
            cv.text(tx, px((0.0, y)).1 as i64 - 3, &t, lab);
        }
    }
    cv
}
