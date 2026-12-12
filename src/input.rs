//! Mouse and keyboard state that `.gl` programs can read (`mouse_x()`, `key_down("w")`, ...).
//!
//! The window owns one master `Input` that it feeds from X events. Before each simulation tick
//! (or redraw) the interpreter's copy is synchronised from it, and the one-shot "edge" flags
//! (`*_pressed`, `*_released`, wheel) are cleared once a tick has seen them.
use std::collections::HashSet;
use std::time::{Duration, Instant};

/// A key release is held back this long: X auto-repeat sends release+press pairs, which must not
/// look like the key being let go and pressed again.
const RELEASE_DELAY: Duration = Duration::from_millis(25);

#[derive(Clone, Debug, Default)]
pub struct Input {
    /// Pointer position in graph coordinates (last known).
    pub mouse: (f64, f64),
    /// Pointer position in pixels, relative to the graph area's top-left corner.
    pub mouse_px: (f64, f64),
    /// Whether the pointer is over the graph area.
    pub inside: bool,
    /// Held buttons, bit 0 = left, bit 1 = middle, bit 2 = right.
    pub buttons: u8,
    pub b_pressed: u8,
    pub b_released: u8,
    /// Wheel notches since the last tick (+ = away from you / up).
    pub wheel: f64,
    pub keys: HashSet<String>,
    pub pressed: HashSet<String>,
    pub released: HashSet<String>,
    pending_release: Vec<(String, Instant)>,
    /// Bumped whenever the state changes (lets the window decide whether a redraw is needed).
    pub rev: u64,
    /// Set by the built-ins: the program reads the mouse / the keyboard.
    pub used_mouse: bool,
    pub used_keys: bool,
}

impl Input {
    pub fn uses_input(&self) -> bool {
        self.used_mouse || self.used_keys
    }

    pub fn set_pointer(&mut self, world: (f64, f64), px: (f64, f64), inside: bool) {
        if self.mouse != world || self.mouse_px != px || self.inside != inside {
            self.mouse = world;
            self.mouse_px = px;
            self.inside = inside;
            self.rev += 1;
        }
    }

    /// X button 1-3 are the mouse buttons, 4/5 the wheel (6/7, horizontal wheel, are ignored).
    pub fn button(&mut self, button: u8, press: bool) {
        match button {
            1..=3 => {
                let bit = 1u8 << (button - 1);
                if press {
                    self.buttons |= bit;
                    self.b_pressed |= bit;
                } else if self.buttons & bit != 0 {
                    self.buttons &= !bit;
                    self.b_released |= bit;
                }
                self.rev += 1;
            }
            4 | 5 if press => {
                self.wheel += if button == 4 { 1.0 } else { -1.0 };
                self.rev += 1;
            }
            _ => {}
        }
    }

    pub fn key(&mut self, name: String, down: bool, now: Instant) {
        if down {
            if let Some(i) = self.pending_release.iter().position(|(k, _)| *k == name) {
                self.pending_release.remove(i); // auto-repeat: still held, no new press
                return;
            }
            if self.keys.insert(name.clone()) {
                self.pressed.insert(name);
                self.rev += 1;
            }
        } else if self.keys.contains(&name) && !self.pending_release.iter().any(|(k, _)| *k == name) {
            self.pending_release.push((name, now));
        }
    }

    /// Apply key releases that were not cancelled by an auto-repeat press.
    pub fn flush(&mut self, now: Instant) {
        if self.pending_release.is_empty() {
            return;
        }
        let mut i = 0;
        while i < self.pending_release.len() {
            if now.duration_since(self.pending_release[i].1) >= RELEASE_DELAY {
                let (k, _) = self.pending_release.remove(i);
                if self.keys.remove(&k) {
                    self.released.insert(k);
                    self.rev += 1;
                }
            } else {
                i += 1;
            }
        }
    }

    /// Time until a held-back release must be applied (so the event loop can wake up for it).
    pub fn next_flush(&self, now: Instant) -> Option<Duration> {
        self.pending_release.iter().map(|(_, t)| (*t + RELEASE_DELAY).saturating_duration_since(now)).min()
    }

    /// The window lost focus: nothing is held any more.
    pub fn release_all(&mut self) {
        for k in self.keys.drain() {
            self.released.insert(k);
        }
        self.pending_release.clear();
        self.b_released |= self.buttons;
        self.buttons = 0;
        self.rev += 1;
    }

    /// Forget the one-shot events once a tick has seen them.
    pub fn clear_edges(&mut self) {
        self.b_pressed = 0;
        self.b_released = 0;
        self.wheel = 0.0;
        self.pressed.clear();
        self.released.clear();
    }

    /// Copy the live state into an interpreter's copy (keeps that copy's `used_*` flags).
    pub fn sync_from(&mut self, m: &Input) {
        self.mouse = m.mouse;
        self.mouse_px = m.mouse_px;
        self.inside = m.inside;
        self.buttons = m.buttons;
        self.b_pressed = m.b_pressed;
        self.b_released = m.b_released;
        self.wheel = m.wheel;
        self.keys.clone_from(&m.keys);
        self.pressed.clone_from(&m.pressed);
        self.released.clone_from(&m.released);
    }
}

/// Name a key by its unshifted keysym: `a`..`z`, `0`..`9`, punctuation as itself, `space`,
/// `enter`, `escape`, `tab`, `backspace`, `delete`, `insert`, `up`/`down`/`left`/`right`,
/// `home`, `end`, `pageup`, `pagedown`, `shift`, `ctrl`, `alt`, `f1`..`f12`.
pub fn key_name(sym: u32) -> Option<String> {
    let s: &str = match sym {
        0x20 => "space",
        0x41..=0x5a => return Some(((sym as u8) + 32) as char).map(|c| c.to_string()),
        0x21..=0x7e => return Some((sym as u8 as char).to_string()),
        0xff0d | 0xff8d => "enter",
        0xff1b => "escape",
        0xff09 => "tab",
        0xff08 => "backspace",
        0xffff => "delete",
        0xff63 => "insert",
        0xff51 => "left",
        0xff52 => "up",
        0xff53 => "right",
        0xff54 => "down",
        0xff50 => "home",
        0xff57 => "end",
        0xff55 => "pageup",
        0xff56 => "pagedown",
        0xffe1 | 0xffe2 => "shift",
        0xffe3 | 0xffe4 => "ctrl",
        0xffe9 | 0xffea | 0xffe7 | 0xffe8 => "alt",
        0xffbe..=0xffc9 => return Some(format!("f{}", sym - 0xffbe + 1)),
        _ => return None,
    };
    Some(s.to_string())
}

/// Normalise a name typed in a program (`"Esc"`, `"W"`, `" "`, `"Return"`) to `key_name` form.
pub fn canonical_key(name: &str) -> String {
    if name == " " {
        return "space".into();
    }
    let n = name.trim().to_lowercase();
    match n.as_str() {
        "esc" => "escape",
        "return" => "enter",
        "del" => "delete",
        "control" => "ctrl",
        "option" | "meta" => "alt",
        "pgup" | "page_up" => "pageup",
        "pgdn" | "pgdown" | "page_down" | "pagedown" => "pagedown",
        "spacebar" => "space",
        _ => return n,
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_buttons_and_edges() {
        let t0 = Instant::now();
        let mut i = Input::default();
        i.key("a".into(), true, t0);
        assert!(i.keys.contains("a") && i.pressed.contains("a"));
        i.clear_edges();
        i.key("a".into(), true, t0); // already down: not a new press
        assert!(i.pressed.is_empty());
        i.key("a".into(), false, t0);
        i.flush(t0); // too soon: still held
        assert!(i.keys.contains("a"));
        i.flush(t0 + Duration::from_millis(30));
        assert!(!i.keys.contains("a") && i.released.contains("a"));
        i.button(1, true);
        i.button(4, true);
        assert_eq!((i.buttons, i.b_pressed, i.wheel), (1, 1, 1.0));
        i.clear_edges();
        i.button(1, false);
        assert_eq!((i.buttons, i.b_released), (0, 1));
    }

    #[test]
    fn autorepeat_release_press_pair_is_not_a_tap() {
        let t0 = Instant::now();
        let mut i = Input::default();
        i.key("w".into(), true, t0);
        i.clear_edges();
        for _ in 0..3 {
            i.key("w".into(), false, t0); // X auto-repeat: release...
            i.key("w".into(), true, t0); // ...then press, same instant
        }
        i.flush(t0 + Duration::from_millis(100));
        assert!(i.keys.contains("w"));
        assert!(i.pressed.is_empty() && i.released.is_empty());
    }

    #[test]
    fn focus_loss_releases_everything() {
        let mut i = Input::default();
        i.key("shift".into(), true, Instant::now());
        i.button(3, true);
        i.release_all();
        assert!(i.keys.is_empty() && i.buttons == 0 && i.released.contains("shift") && i.b_released == 4);
    }

    #[test]
    fn names() {
        assert_eq!(key_name('W' as u32).as_deref(), Some("w"));
        assert_eq!(key_name(0xff52).as_deref(), Some("up"));
        assert_eq!(key_name(0xffc1).as_deref(), Some("f4"));
        assert_eq!(canonical_key("Esc"), "escape");
        assert_eq!(canonical_key(" "), "space");
    }
}
