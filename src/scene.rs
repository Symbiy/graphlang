use crate::fast::Program;
use crate::interp::Value;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color(pub u8, pub u8, pub u8);

impl Color {
    pub fn parse(s: &str) -> Option<Color> {
        let s = s.trim().to_lowercase();
        if let Some(h) = s.strip_prefix('#') {
            if h.len() == 6 {
                let v = u32::from_str_radix(h, 16).ok()?;
                return Some(Color((v >> 16) as u8, (v >> 8) as u8, v as u8));
            }
            return None;
        }
        Some(match s.as_str() {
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
            _ => return None,
        })
    }
    pub fn hex(&self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.0, self.1, self.2)
    }
}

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

pub enum Item {
    Func { f: Callable, color: Option<Color> },
    Param { fx: Callable, fy: Callable, t0: f64, t1: f64, color: Option<Color> },
    Points { pts: Vec<(f64, f64)>, color: Option<Color> },
    Segment { a: (f64, f64), b: (f64, f64), color: Option<Color> },
    Implicit { f: Callable, color: Option<Color> },
}

pub struct Scene {
    pub items: Vec<Item>,
    pub view: Option<View>,
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub grid: bool,
    /// When true the window cannot pan/zoom: the view stays exactly as the program set it.
    pub lock_view: bool,
}

impl Default for Scene {
    fn default() -> Self {
        Scene { items: Vec::new(), view: None, title: String::new(), width: 900, height: 600, grid: true, lock_view: false }
    }
}
