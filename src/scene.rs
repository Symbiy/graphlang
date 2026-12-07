use crate::fast::Program;
use crate::interp::Value;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color(pub u8, pub u8, pub u8);

impl Color {
    /// Parse a colour name, `#rgb`, `#rrggbb`, `#rrggbbaa`, `rgb(r,g,b)` or `rgba(r,g,b,a)`.
    /// The alpha (0..1), when the text carries one, is returned alongside.
    pub fn parse_alpha(s: &str) -> Option<(Color, Option<f64>)> {
        let s = s.trim().to_lowercase();
        if let Some(h) = s.strip_prefix('#') {
            let v = u32::from_str_radix(h, 16).ok()?;
            return match h.len() {
                3 => Some((Color((((v >> 8) & 15) * 17) as u8, (((v >> 4) & 15) * 17) as u8, ((v & 15) * 17) as u8), None)),
                6 => Some((Color((v >> 16) as u8, (v >> 8) as u8, v as u8), None)),
                8 => Some((Color((v >> 24) as u8, (v >> 16) as u8, (v >> 8) as u8), Some((v & 255) as f64 / 255.0))),
                _ => None,
            };
        }
        if let Some(inner) = s.strip_prefix("rgba(").or_else(|| s.strip_prefix("rgb(")).and_then(|r| r.strip_suffix(')')) {
            let n: Vec<f64> = inner.split(',').map(|t| t.trim().parse().ok()).collect::<Option<_>>()?;
            if n.len() < 3 || n.len() > 4 {
                return None;
            }
            let c = |v: f64| v.round().clamp(0.0, 255.0) as u8;
            return Some((Color(c(n[0]), c(n[1]), c(n[2])), n.get(3).map(|a| a.clamp(0.0, 1.0))));
        }
        let c = match s.as_str() {
            "red" => Color(199, 68, 64),
            "blue" => Color(45, 112, 179),
            "green" => Color(56, 140, 70),
            "purple" => Color(96, 66, 166),
            "orange" => Color(250, 126, 25),
            "black" => Color(0, 0, 0),
            "gray" | "grey" => Color(120, 120, 120),
            "cyan" => Color(0, 170, 190),
            "magenta" => Color(200, 40, 160),
            "yellow" => Color(220, 180, 0),
            "brown" => Color(140, 90, 40),
            "pink" => Color(240, 120, 160),
            "white" => Color(255, 255, 255),
            "navy" => Color(20, 40, 110),
            "teal" => Color(0, 128, 128),
            "lime" => Color(120, 200, 40),
            "gold" => Color(235, 190, 30),
            "silver" => Color(190, 190, 190),
            "maroon" => Color(128, 0, 32),
            "olive" => Color(110, 120, 20),
            "violet" => Color(150, 90, 200),
            "skyblue" => Color(110, 180, 235),
            "lightblue" => Color(173, 205, 235),
            "lightgreen" => Color(160, 220, 160),
            "lightgray" | "lightgrey" => Color(220, 220, 220),
            "darkgray" | "darkgrey" => Color(70, 70, 70),
            "coral" => Color(240, 128, 100),
            "salmon" => Color(250, 150, 130),
            "indigo" => Color(75, 0, 130),
            "royalblue" => Color(65, 105, 225),
            "steelblue" => Color(70, 130, 180),
            "darkblue" => Color(0, 0, 139),
            "darkred" => Color(139, 0, 0),
            "darkgreen" => Color(0, 100, 0),
            "forestgreen" => Color(34, 139, 34),
            "crimson" => Color(220, 20, 60),
            "firebrick" => Color(178, 34, 34),
            "tomato" => Color(255, 99, 71),
            "orchid" => Color(218, 112, 214),
            "plum" => Color(221, 160, 221),
            "turquoise" => Color(64, 224, 208),
            "chocolate" => Color(210, 105, 30),
            "khaki" => Color(240, 230, 140),
            "tan" => Color(210, 180, 140),
            "lavender" => Color(200, 200, 240),
            "slategray" | "slategrey" => Color(112, 128, 144),
            "transparent" => Color(255, 255, 255),
            "beige" => Color(245, 238, 215),
            _ => return None,
        };
        Some((c, None))
    }
    pub fn parse(s: &str) -> Option<Color> {
        Self::parse_alpha(s).map(|c| c.0)
    }
    pub fn hex(&self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.0, self.1, self.2)
    }
    pub fn mix(self, other: Color, t: f64) -> Color {
        let m = |a: u8, b: u8| (a as f64 * (1.0 - t) + b as f64 * t).round() as u8;
        Color(m(self.0, other.0), m(self.1, other.1), m(self.2, other.2))
    }
    pub fn is_dark(&self) -> bool {
        (0.299 * self.0 as f64 + 0.587 * self.1 as f64 + 0.114 * self.2 as f64) < 128.0
    }
}

/// How an item is drawn. `color: None` means "next palette colour".
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub color: Option<Color>,
    /// Line thickness in pixels (also scales point size); `None` = default.
    pub width: Option<f64>,
    /// Opacity 0..1.
    pub alpha: f64,
}

impl Default for Style {
    fn default() -> Self {
        Style { color: None, width: None, alpha: 1.0 }
    }
}

pub const LINE_W: f64 = 2.2;
pub const DOT_R: f64 = 4.0;

pub const PALETTE: [Color; 8] = [
    Color(199, 68, 64),
    Color(45, 112, 179),
    Color(56, 140, 70),
    Color(96, 66, 166),
    Color(0, 0, 0),
    Color(250, 126, 25),
    Color(0, 170, 190),
    Color(200, 40, 160),
];

pub enum Callable {
    Fast(Program),
    Slow(Value),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub xmin: f64,
    pub xmax: f64,
    pub ymin: f64,
    pub ymax: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Anchor {
    Left,
    Center,
    Right,
}

pub enum Item {
    Func { f: Callable, style: Style },
    Param { fx: Callable, fy: Callable, t0: f64, t1: f64, style: Style },
    Points { pts: Vec<(f64, f64)>, style: Style },
    Segment { a: (f64, f64), b: (f64, f64), style: Style },
    /// Closed polygon: outline in `style`, interior filled (even-odd) with opacity `fill`.
    Polygon { pts: Vec<(f64, f64)>, fill: f64, style: Style },
    Implicit { f: Callable, style: Style },
    /// Filled region where the 2-variable condition `f(x, y)` is true (non-zero).
    Region { f: Callable, style: Style },
    /// Text at a world position (`screen = false`) or at a pixel offset from the top-left
    /// (`screen = true`; negative values count from the right / bottom edge).
    Text { x: f64, y: f64, s: String, size: f64, color: Option<Color>, alpha: f64, anchor: Anchor, screen: bool },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GridKind {
    None,
    Cartesian,
    Polar,
}

/// A slider declared with `slider(...)`; the window draws it and re-runs the program when it moves.
#[derive(Clone, Debug, PartialEq)]
pub struct SliderDef {
    pub name: String,
    pub min: f64,
    pub max: f64,
    pub value: f64,
    /// 0 = continuous.
    pub step: f64,
}

pub struct Scene {
    pub items: Vec<Item>,
    pub view: Option<View>,
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub grid: GridKind,
    pub xlog: bool,
    pub ylog: bool,
    pub show_xticks: bool,
    pub show_yticks: bool,
    pub show_axes: bool,
    pub background: Color,
    /// `gpu(true/false)` from the program; `None` follows `--gpu` / GRAPHLANG_GPU.
    pub gpu: Option<bool>,
    /// When true the window cannot pan/zoom: the view stays exactly as the program set it.
    pub lock_view: bool,
}

impl Default for Scene {
    fn default() -> Self {
        Scene { items: Vec::new(), view: None, title: String::new(), width: 900, height: 600, grid: GridKind::Cartesian, xlog: false, ylog: false, show_xticks: true, show_yticks: true, show_axes: true, background: Color(255, 255, 255), gpu: None, lock_view: false }
    }
}
