//! A from-scratch X11 client: speaks the X11 wire protocol directly over the
//! display socket using only the standard library. Supports exactly what a
//! graph viewer needs: one window, framebuffer upload (PutImage), mouse,
//! keyboard, resize and close events.
//!
//! On Ubuntu's Wayland session this works through XWayland (which provides
//! `DISPLAY`). A native Wayland backend is a separate future module.
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::os::unix::net::UnixStream;

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Expose,
    Resize(u16, u16),
    /// `sym` honours Shift/Caps Lock; `base` is the same physical key unshifted (for game-style input).
    Key { sym: u32, base: u32, pressed: bool, state: u16 },
    Button { button: u8, x: i16, y: i16, press: bool },
    Motion { x: i16, y: i16, state: u16 },
    Close,
    /// The window lost keyboard focus.
    Blur,
    /// Text pasted from the clipboard (answer to `request_paste`).
    Paste(String),
    // Selection protocol traffic; handled inside `next_event`, never returned to callers.
    SelRequest { requestor: u32, selection: u32, target: u32, property: u32, time: u32 },
    SelNotify { target: u32, property: u32 },
    SelClear,
}

enum Conn {
    Unix(UnixStream),
    Tcp(TcpStream),
}

impl Conn {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        match self {
            Conn::Unix(s) => s.read(b),
            Conn::Tcp(s) => s.read(b),
        }
    }
    fn write_all(&mut self, b: &[u8]) -> io::Result<()> {
        match self {
            Conn::Unix(s) => s.write_all(b),
            Conn::Tcp(s) => s.write_all(b),
        }
    }
    fn set_nonblocking(&self, nb: bool) -> io::Result<()> {
        match self {
            Conn::Unix(s) => s.set_nonblocking(nb),
            Conn::Tcp(s) => s.set_nonblocking(nb),
        }
    }
}

fn pad4(n: usize) -> usize {
    (4 - n % 4) % 4
}
fn p16(v: &mut Vec<u8>, x: u16) {
    v.extend_from_slice(&x.to_le_bytes());
}
fn p32(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_le_bytes());
}
fn g16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn g32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

/// Read the MIT-MAGIC-COOKIE-1 for `display_num` from the Xauthority file.
fn read_auth(display_num: &str) -> (Vec<u8>, Vec<u8>) {
    let path = std::env::var("XAUTHORITY")
        .ok()
        .or_else(|| std::env::var("HOME").ok().map(|h| format!("{h}/.Xauthority")));
    let Some(data) = path.and_then(|p| std::fs::read(p).ok()) else { return (vec![], vec![]) };
    let be16 = |b: &[u8], o: usize| u16::from_be_bytes([b[o], b[o + 1]]) as usize;
    let mut i = 0;
    while i + 2 <= data.len() {
        let field = |i: &mut usize| -> Option<Vec<u8>> {
            if *i + 2 > data.len() {
                return None;
            }
            let n = be16(&data, *i);
            let s = data.get(*i + 2..*i + 2 + n)?.to_vec();
            *i += 2 + n;
            Some(s)
        };
        i += 2; // family
        let (Some(_addr), Some(num), Some(name), Some(cookie)) = (field(&mut i), field(&mut i), field(&mut i), field(&mut i)) else { break };
        if num.is_empty() || num == display_num.as_bytes() {
            return (name, cookie);
        }
    }
    (vec![], vec![])
}

#[derive(Default, Clone, Copy)]
struct Atoms {
    clipboard: u32,
    utf8: u32,
    targets: u32,
    paste_prop: u32,
    incr: u32,
}

pub struct Window {
    conn: Conn,
    buf: Vec<u8>,
    pending: VecDeque<Event>,
    pub wid: u32,
    root: u32,
    gc: u32,
    depth: u8,
    max_req_words: usize,
    keysyms: Vec<u32>,
    per_key: usize,
    min_kc: u8,
    wm_delete: u32,
    atoms: Atoms,
    clip_text: String,
    owns_clip: bool,
    tried_string: bool,
}

/// Numeric-keypad keysyms that stand for a printable character (KP_Multiply, KP_7, ...) become
/// that character, so `*`, `+`, `-`, `/`, `.`, `=` and digits type from the keypad too.
pub fn kp_to_ascii(sym: u32) -> u32 {
    match sym {
        0xffaa => '*' as u32,
        0xffab => '+' as u32,
        0xffac => ',' as u32,
        0xffad => '-' as u32,
        0xffae => '.' as u32,
        0xffaf => '/' as u32,
        0xffb0..=0xffb9 => '0' as u32 + (sym - 0xffb0),
        0xffbd => '=' as u32,
        _ => sym,
    }
}

impl Window {
    pub fn display_available() -> bool {
        std::env::var("DISPLAY").map_or(false, |d| !d.is_empty())
    }

    pub fn open(title: &str, w: u16, h: u16) -> Result<Window, String> {
        let display = std::env::var("DISPLAY").map_err(|_| "DISPLAY is not set (no X server / XWayland)".to_string())?;
        let (host, rest) = display.split_once(':').ok_or("bad DISPLAY")?;
        let num = rest.split('.').next().unwrap_or("0");
        // Some X servers drop a connection that arrives while another one is being set up
        // (an independent raw-socket client sees the same), so retry the handshake a few times.
        let mut last_err = String::new();
        for attempt in 0..6 {
            if attempt > 0 {
                std::thread::sleep(std::time::Duration::from_millis(15 * attempt));
            }
            let conn = if host.is_empty() || host == "unix" {
                match UnixStream::connect(format!("/tmp/.X11-unix/X{num}")) {
                    Ok(s) => Conn::Unix(s),
                    Err(e) => {
                        last_err = format!("cannot connect to X server: {e}");
                        continue;
                    }
                }
            } else {
                let port = 6000 + num.parse::<u16>().map_err(|_| "bad DISPLAY number")?;
                match TcpStream::connect((host, port)) {
                    Ok(s) => Conn::Tcp(s),
                    Err(e) => {
                        last_err = format!("cannot connect to X server: {e}");
                        continue;
                    }
                }
            };
            let mut win = Window {
                conn,
                buf: Vec::new(),
                pending: VecDeque::new(),
                wid: 0,
                root: 0,
                gc: 0,
                depth: 24,
                max_req_words: 65535,
                keysyms: Vec::new(),
                per_key: 0,
                min_kc: 8,
                wm_delete: 0,
                atoms: Atoms::default(),
                clip_text: String::new(),
                owns_clip: false,
                tried_string: false,
            };
            match win.handshake(num) {
                Ok(()) => {}
                Err(e) if e.contains("refused the connection") => return Err(format!("X handshake: {e}")),
                Err(e) => {
                    last_err = format!("X handshake: {e}");
                    continue;
                }
            }
            win.create(title, w, h).map_err(|e| format!("X window setup: {e}"))?;
            return Ok(win);
        }
        Err(last_err)
    }

    fn fill(&mut self, need: usize, block: bool) -> Result<bool, String> {
        while self.buf.len() < need {
            self.conn.set_nonblocking(!block).map_err(|e| e.to_string())?;
            let mut tmp = [0u8; 8192];
            match self.conn.read(&mut tmp) {
                Ok(0) => return Err("X server closed the connection".into()),
                Ok(n) => self.buf.extend_from_slice(&tmp[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(false),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.to_string()),
            }
        }
        Ok(true)
    }

    fn take(&mut self, n: usize) -> Vec<u8> {
        self.buf.drain(..n).collect()
    }

    fn send(&mut self, data: &[u8]) -> Result<(), String> {
        self.conn.set_nonblocking(false).map_err(|e| e.to_string())?;
        self.conn.write_all(data).map_err(|e| format!("write to X server failed: {e}"))
    }

    fn handshake(&mut self, display_num: &str) -> Result<(), String> {
        let (name, cookie) = read_auth(display_num);
        let mut r = vec![b'l', 0];
        p16(&mut r, 11);
        p16(&mut r, 0);
        p16(&mut r, name.len() as u16);
        p16(&mut r, cookie.len() as u16);
        p16(&mut r, 0);
        r.extend_from_slice(&name);
        r.resize(r.len() + pad4(name.len()), 0);
        r.extend_from_slice(&cookie);
        r.resize(r.len() + pad4(cookie.len()), 0);
        self.send(&r)?;

        self.fill(8, true)?;
        let head = self.take(8);
        let body_len = g16(&head, 6) as usize * 4;
        self.fill(body_len, true)?;
        let b = self.take(body_len);
        if head[0] != 1 {
            let reason = String::from_utf8_lossy(&b[..(head[1] as usize).min(b.len())]).to_string();
            return Err(format!("X server refused the connection: {reason}"));
        }
        let rid_base = g32(&b, 4);
        let rid_mask = g32(&b, 8);
        let vendor_len = g16(&b, 16) as usize;
        self.max_req_words = g16(&b, 18) as usize;
        let nscreens = b[20];
        let nformats = b[21] as usize;
        let img_order = b[22];
        self.min_kc = b[26];
        if img_order != 0 {
            return Err("big-endian X servers are not supported".into());
        }
        if nscreens == 0 {
            return Err("X server reported no screens".into());
        }
        let mut off = 32 + vendor_len + pad4(vendor_len);
        let formats_off = off;
        off += nformats * 8;
        self.root = g32(&b, off);
        let root_depth = b[off + 38];
        self.depth = root_depth;
        let mut bpp_ok = false;
        for f in 0..nformats {
            let fo = formats_off + f * 8;
            if b[fo] == root_depth && b[fo + 1] == 32 {
                bpp_ok = true;
            }
        }
        if !bpp_ok {
            return Err(format!("unsupported X pixel format (need 32 bits per pixel at depth {root_depth})"));
        }
        let first = rid_base | (rid_mask & rid_mask.wrapping_neg()); // lowest allowed id bit
        self.wid = first;
        self.gc = first.wrapping_add(rid_mask & rid_mask.wrapping_neg());
        Ok(())
    }

    fn wait_reply(&mut self) -> Result<Vec<u8>, String> {
        loop {
            self.fill(32, true)?;
            let pkt = self.take(32);
            match pkt[0] {
                0 => return Err(format!("X protocol error {} (request opcode {})", pkt[1], pkt[10])),
                1 => {
                    let extra = g32(&pkt, 4) as usize * 4;
                    self.fill(extra, true)?;
                    let mut v = pkt;
                    v.extend(self.take(extra));
                    return Ok(v);
                }
                _ => {
                    if let Some(e) = self.parse_event(&pkt) {
                        self.pending.push_back(e);
                    }
                }
            }
        }
    }

    fn intern_atom(&mut self, name: &str) -> Result<u32, String> {
        let mut r = vec![16, 0, 0, 0];
        p16(&mut r, name.len() as u16);
        p16(&mut r, 0);
        r.extend_from_slice(name.as_bytes());
        r.resize(r.len() + pad4(name.len()), 0);
        let words = (r.len() / 4) as u16;
        r[2..4].copy_from_slice(&words.to_le_bytes());
        self.send(&r)?;
        let rep = self.wait_reply()?;
        Ok(g32(&rep, 8))
    }

    fn change_property(&mut self, prop: u32, ty: u32, format: u8, data: &[u8]) -> Result<(), String> {
        self.change_property_on(self.wid, prop, ty, format, data)
    }

    fn change_property_on(&mut self, win: u32, prop: u32, ty: u32, format: u8, data: &[u8]) -> Result<(), String> {
        let mut r = vec![18, 0, 0, 0];
        p32(&mut r, win);
        p32(&mut r, prop);
        p32(&mut r, ty);
        r.extend_from_slice(&[format, 0, 0, 0]);
        p32(&mut r, (data.len() / (format as usize / 8)) as u32);
        r.extend_from_slice(data);
        r.resize(r.len() + pad4(data.len()), 0);
        let words = (r.len() / 4) as u16;
        r[2..4].copy_from_slice(&words.to_le_bytes());
        self.send(&r)
    }

    fn create(&mut self, title: &str, w: u16, h: u16) -> Result<(), String> {
        // events: KeyPress|KeyRelease|ButtonPress|ButtonRelease|PointerMotion|Exposure|StructureNotify|FocusChange
        let events: u32 = 0x1 | 0x2 | 0x4 | 0x8 | 0x40 | 0x8000 | 0x20000 | 0x200000;
        let mut r = vec![1, self.depth, 0, 0];
        p32(&mut r, self.wid);
        p32(&mut r, self.root);
        p16(&mut r, 0);
        p16(&mut r, 0);
        p16(&mut r, w);
        p16(&mut r, h);
        p16(&mut r, 0); // border
        p16(&mut r, 1); // InputOutput
        p32(&mut r, 0); // visual: CopyFromParent
        p32(&mut r, 0x800); // value mask: event-mask
        p32(&mut r, events);
        let words = (r.len() / 4) as u16;
        r[2..4].copy_from_slice(&words.to_le_bytes());
        self.send(&r)?;

        // graphics context
        let mut g = vec![55, 0, 4, 0];
        p32(&mut g, self.gc);
        p32(&mut g, self.wid);
        p32(&mut g, 0);
        self.send(&g)?;

        // title (WM_NAME is atom 39, STRING is atom 31)
        self.change_property(39, 31, 8, title.as_bytes())?;

        // ask the window manager to send us a message instead of killing us on close
        let protocols = self.intern_atom("WM_PROTOCOLS")?;
        self.wm_delete = self.intern_atom("WM_DELETE_WINDOW")?;
        let d = self.wm_delete.to_le_bytes();
        self.change_property(protocols, 4, 32, &d)?;

        // clipboard atoms
        self.atoms = Atoms {
            clipboard: self.intern_atom("CLIPBOARD")?,
            utf8: self.intern_atom("UTF8_STRING")?,
            targets: self.intern_atom("TARGETS")?,
            paste_prop: self.intern_atom("GL_PASTE")?,
            incr: self.intern_atom("INCR")?,
        };

        // keyboard mapping
        let count = 255 - self.min_kc as usize;
        self.send(&[101, 0, 2, 0, self.min_kc, count as u8, 0, 0])?;
        let rep = self.wait_reply()?;
        self.per_key = rep[1] as usize;
        self.keysyms = (0..(rep.len() - 32) / 4).map(|i| g32(&rep, 32 + i * 4)).collect();

        // map (show) the window
        let mut m = vec![8, 0, 2, 0];
        p32(&mut m, self.wid);
        self.send(&m)
    }

    /// Upload a BGRA framebuffer of `w`x`h` pixels to the whole window.
    pub fn put_image(&mut self, w: u32, h: u32, bgra: &[u8]) -> Result<(), String> {
        let row = w as usize * 4;
        if row == 0 || bgra.len() < row * h as usize {
            return Err("framebuffer too small".into());
        }
        let max_words = self.max_req_words.min(65535);
        let rows_per = (((max_words - 6) * 4) / row).max(1);
        let mut y = 0usize;
        while y < h as usize {
            let n = rows_per.min(h as usize - y);
            let data = &bgra[y * row..(y + n) * row];
            let mut r = vec![72, 2, 0, 0];
            p32(&mut r, self.wid);
            p32(&mut r, self.gc);
            p16(&mut r, w as u16);
            p16(&mut r, n as u16);
            p16(&mut r, 0);
            p16(&mut r, y as u16);
            r.extend_from_slice(&[0, self.depth, 0, 0]);
            r.extend_from_slice(data);
            let words = (r.len() / 4) as u16;
            r[2..4].copy_from_slice(&words.to_le_bytes());
            self.send(&r)?;
            y += n;
        }
        Ok(())
    }

    /// Keysym for `keycode` honouring Shift (state bit 0) and Caps Lock (bit 1).
    fn keysym(&self, keycode: u8, state: u16) -> u32 {
        if self.per_key == 0 || keycode < self.min_kc {
            return 0;
        }
        let base = (keycode - self.min_kc) as usize * self.per_key;
        let col = |i: usize| if i < self.per_key { self.keysyms.get(base + i).copied().unwrap_or(0) } else { 0 };
        let (shift, caps) = (state & 1 != 0, state & 2 != 0);
        let mut s = kp_to_ascii(if shift && col(1) != 0 { col(1) } else { col(0) });
        if caps {
            if (0x61..=0x7a).contains(&s) {
                s -= 0x20;
            } else if (0x41..=0x5a).contains(&s) {
                s += 0x20;
            }
        }
        s
    }

    fn parse_event(&self, p: &[u8]) -> Option<Event> {
        let ty = p[0] & 0x7f;
        Some(match ty {
            2 | 3 => {
                let state = g16(p, 28);
                Event::Key { sym: self.keysym(p[1], state), base: self.keysym(p[1], 0), pressed: ty == 2, state }
            }
            4 | 5 => Event::Button { button: p[1], x: g16(p, 24) as i16, y: g16(p, 26) as i16, press: ty == 4 },
            6 => Event::Motion { x: g16(p, 24) as i16, y: g16(p, 26) as i16, state: g16(p, 28) },
            10 => Event::Blur,
            12 => Event::Expose,
            22 => Event::Resize(g16(p, 20), g16(p, 22)),
            29 => Event::SelClear,
            30 => Event::SelRequest { time: g32(p, 4), requestor: g32(p, 12), selection: g32(p, 16), target: g32(p, 20), property: g32(p, 24) },
            31 => Event::SelNotify { target: g32(p, 16), property: g32(p, 20) },
            33 if g32(p, 12) == self.wm_delete => Event::Close,
            _ => return None,
        })
    }

    /// Next event. With `block == false` returns `Ok(None)` when nothing is waiting.
    /// Clipboard protocol traffic is serviced here; only `Event::Paste` surfaces.
    pub fn next_event(&mut self, block: bool) -> Result<Option<Event>, String> {
        loop {
            let ev = if let Some(e) = self.pending.pop_front() {
                e
            } else {
                if !self.fill(32, block)? {
                    return Ok(None);
                }
                let pkt = self.take(32);
                if pkt[0] == 0 {
                    eprintln!("X protocol error {} (request opcode {})", pkt[1], pkt[10]);
                    continue;
                }
                if pkt[0] == 1 {
                    continue; // stray reply
                }
                match self.parse_event(&pkt) {
                    Some(e) => e,
                    None => continue,
                }
            };
            match ev {
                Event::SelRequest { requestor, selection, target, property, time } => {
                    self.answer_request(requestor, selection, target, property, time)?
                }
                Event::SelClear => self.owns_clip = false,
                Event::SelNotify { target, property } => {
                    if let Some(t) = self.finish_paste(property, target)? {
                        return Ok(Some(Event::Paste(t)));
                    }
                }
                other => return Ok(Some(other)),
            }
        }
    }

    /// Put `text` on the CLIPBOARD (we become the selection owner and serve requests from other apps).
    /// Note: without a clipboard manager the text disappears when this window closes.
    pub fn set_clipboard(&mut self, text: &str) -> Result<(), String> {
        if text.is_empty() {
            return Ok(());
        }
        self.clip_text = text.to_string();
        self.owns_clip = true;
        let mut r = vec![22, 0, 4, 0];
        p32(&mut r, self.wid);
        p32(&mut r, self.atoms.clipboard);
        p32(&mut r, 0); // CurrentTime
        self.send(&r)
    }

    /// Ask for the clipboard text. If we own it the text is returned immediately;
    /// otherwise the answer arrives later as `Event::Paste`.
    pub fn request_paste(&mut self) -> Result<Option<String>, String> {
        if self.owns_clip {
            return Ok(Some(self.clip_text.clone()));
        }
        self.tried_string = false;
        self.convert_selection(self.atoms.utf8)?;
        Ok(None)
    }

    fn convert_selection(&mut self, target: u32) -> Result<(), String> {
        let mut r = vec![24, 0, 6, 0];
        p32(&mut r, self.wid);
        p32(&mut r, self.atoms.clipboard);
        p32(&mut r, target);
        p32(&mut r, self.atoms.paste_prop);
        p32(&mut r, 0);
        self.send(&r)
    }

    fn answer_request(&mut self, requestor: u32, selection: u32, target: u32, property: u32, time: u32) -> Result<(), String> {
        let prop = if property == 0 { target } else { property }; // obsolete clients send no property
        let mut ok = false;
        const STRING: u32 = 31;
        if selection == self.atoms.clipboard && self.owns_clip {
            if target == self.atoms.targets {
                let mut d = Vec::new();
                for a in [self.atoms.targets, self.atoms.utf8, STRING] {
                    d.extend_from_slice(&a.to_le_bytes());
                }
                self.change_property_on(requestor, prop, 4, 32, &d)?;
                ok = true;
            } else if (target == self.atoms.utf8 || target == STRING) && self.clip_text.len() + 100 < self.max_req_words * 4 {
                let data = self.clip_text.clone().into_bytes();
                self.change_property_on(requestor, prop, target, 8, &data)?;
                ok = true;
            }
        }
        let mut e = [0u8; 32];
        e[0] = 31; // SelectionNotify
        e[4..8].copy_from_slice(&time.to_le_bytes());
        e[8..12].copy_from_slice(&requestor.to_le_bytes());
        e[12..16].copy_from_slice(&selection.to_le_bytes());
        e[16..20].copy_from_slice(&target.to_le_bytes());
        e[20..24].copy_from_slice(&(if ok { prop } else { 0 }).to_le_bytes());
        self.send_event_to(requestor, e)
    }

    fn finish_paste(&mut self, property: u32, target: u32) -> Result<Option<String>, String> {
        if property == 0 {
            // conversion refused: retry once with the legacy STRING target
            if target == self.atoms.utf8 && !self.tried_string {
                self.tried_string = true;
                self.convert_selection(31)?;
            }
            return Ok(None);
        }
        let mut r = vec![20, 1, 6, 0]; // GetProperty, delete = true
        p32(&mut r, self.wid);
        p32(&mut r, property);
        p32(&mut r, 0); // AnyPropertyType
        p32(&mut r, 0);
        p32(&mut r, 0x0010_0000);
        self.send(&r)?;
        let rep = self.wait_reply()?;
        let (format, ty, len) = (rep[1], g32(&rep, 8), g32(&rep, 16) as usize);
        if ty == self.atoms.incr || format != 8 {
            return Ok(None); // incremental (huge) transfers are not supported
        }
        let end = (32 + len).min(rep.len());
        Ok(Some(String::from_utf8_lossy(&rep[32..end]).into_owned()))
    }

    /// Deliver a synthetic event to our own window (used by tests).
    pub fn send_to_self(&mut self, event: [u8; 32]) -> Result<(), String> {
        self.send_event_to(self.wid, event)
    }

    fn send_event_to(&mut self, dest: u32, event: [u8; 32]) -> Result<(), String> {
        let mut r = vec![25, 0, 11, 0];
        p32(&mut r, dest);
        p32(&mut r, 0);
        r.extend_from_slice(&event);
        self.send(&r)
    }

    pub fn synthetic_button(&self, button: u8, x: i16, y: i16, press: bool) -> [u8; 32] {
        let mut e = [0u8; 32];
        e[0] = if press { 4 } else { 5 };
        e[1] = button;
        e[24..26].copy_from_slice(&x.to_le_bytes());
        e[26..28].copy_from_slice(&y.to_le_bytes());
        e[30] = 1;
        e
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc, Arc, Mutex};
    use std::time::{Duration, Instant};

    /// The CLIPBOARD is one global resource per X server, so clipboard tests must not overlap.
    static CLIP_LOCK: Mutex<()> = Mutex::new(());

    /// Two separate X clients: one owns the clipboard, the other pastes from it.
    /// Needs an X server; skipped silently otherwise (`xvfb-run -a cargo test`).
    #[test]
    fn clipboard_between_two_clients() {
        if !Window::display_available() {
            return;
        }
        let _guard = CLIP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let text = "plot x^2;\nsecond line \u{e9}";
        let done = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let d2 = done.clone();
        let owner = std::thread::spawn(move || {
            let mut a = Window::open("owner", 100, 100).unwrap();
            a.set_clipboard("plot x^2;\nsecond line \u{e9}").unwrap();
            tx.send(()).unwrap();
            while !d2.load(Ordering::SeqCst) {
                let _ = a.next_event(false).unwrap(); // serves SelectionRequests
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        rx.recv().unwrap();
        let mut b = Window::open("paster", 100, 100).unwrap();
        assert!(b.request_paste().unwrap().is_none(), "not the owner, answer must arrive asynchronously");
        let mut got = None;
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) {
            if let Some(Event::Paste(t)) = b.next_event(false).unwrap() {
                got = Some(t);
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        done.store(true, Ordering::SeqCst);
        owner.join().unwrap();
        assert_eq!(got.as_deref(), Some(text));
    }

    #[test]
    fn owner_pastes_its_own_text_immediately_and_loses_ownership_to_another() {
        if !Window::display_available() {
            return;
        }
        let _guard = CLIP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut a = Window::open("a", 100, 100).unwrap();
        a.set_clipboard("mine").unwrap();
        assert_eq!(a.request_paste().unwrap().as_deref(), Some("mine"));
        let mut b = Window::open("b", 100, 100).unwrap();
        b.set_clipboard("theirs").unwrap();
        // a is told it lost the selection
        let start = Instant::now();
        while a.owns_clip && start.elapsed() < Duration::from_secs(3) {
            let _ = a.next_event(false).unwrap();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!a.owns_clip);
    }
}
