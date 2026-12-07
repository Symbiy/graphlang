//! Optional GPU evaluation of compiled expressions.
//!
//! No crates and no link-time dependency on a GPU stack: `libEGL.so.1` and `libGLESv2.so.2`
//! (shipped with Mesa and with the NVIDIA driver) are opened at run time with `dlopen`. A
//! headless OpenGL ES 3 context renders one full-screen triangle whose fragment shader is the
//! user's expression (transpiled by `Program::to_glsl`); every pixel of the target is one
//! evaluation, and the result is read back as floats. That is exactly the shape of the heavy
//! work in a graphing program: filling an inequality (one evaluation per screen pixel) and
//! sampling an implicit curve on a grid.
//!
//! The GPU computes in `f32` (the CPU path uses `f64`), so GPU results agree to about 6-7
//! digits. Anything that fails (no libraries, no context, a shader the driver rejects) falls back
//! to the CPU path for that job; nothing about the program changes.
use crate::fast::Program;
use crate::render::Map;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::sync::atomic::{AtomicBool, Ordering};

#[link(name = "dl")]
extern "C" {
    fn dlopen(name: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}
const RTLD_NOW: c_int = 2;

static GLOBAL: AtomicBool = AtomicBool::new(false);

/// Was the GPU requested for the whole run (`--gpu` or GRAPHLANG_GPU=1)?
pub fn global() -> bool {
    GLOBAL.load(Ordering::Relaxed)
}
pub fn set_global(on: bool) {
    GLOBAL.store(on, Ordering::Relaxed);
}

macro_rules! gl_fns {
    ($($field:ident : $name:literal => fn($($arg:ty),*) $(-> $ret:ty)?),* $(,)?) => {
        struct Gl { $($field: unsafe extern "C" fn($($arg),*) $(-> $ret)?),* }
        impl Gl {
            unsafe fn load(lib: *mut c_void, egl_proc: unsafe extern "C" fn(*const c_char) -> *mut c_void) -> Result<Gl, String> {
                Ok(Gl { $($field: {
                    let c = CString::new($name).unwrap();
                    let mut p = dlsym(lib, c.as_ptr());
                    if p.is_null() { p = egl_proc(c.as_ptr()); }
                    if p.is_null() { return Err(format!("missing OpenGL function {}", $name)); }
                    std::mem::transmute_copy(&p)
                }),* })
            }
        }
    };
}

gl_fns! {
    create_shader: "glCreateShader" => fn(u32) -> u32,
    shader_source: "glShaderSource" => fn(u32, i32, *const *const c_char, *const i32),
    compile_shader: "glCompileShader" => fn(u32),
    get_shaderiv: "glGetShaderiv" => fn(u32, u32, *mut i32),
    get_shader_info_log: "glGetShaderInfoLog" => fn(u32, i32, *mut i32, *mut c_char),
    delete_shader: "glDeleteShader" => fn(u32),
    create_program: "glCreateProgram" => fn() -> u32,
    attach_shader: "glAttachShader" => fn(u32, u32),
    link_program: "glLinkProgram" => fn(u32),
    get_programiv: "glGetProgramiv" => fn(u32, u32, *mut i32),
    get_program_info_log: "glGetProgramInfoLog" => fn(u32, i32, *mut i32, *mut c_char),
    use_program: "glUseProgram" => fn(u32),
    delete_program: "glDeleteProgram" => fn(u32),
    get_uniform_location: "glGetUniformLocation" => fn(u32, *const c_char) -> i32,
    uniform2f: "glUniform2f" => fn(i32, f32, f32),
    gen_framebuffers: "glGenFramebuffers" => fn(i32, *mut u32),
    bind_framebuffer: "glBindFramebuffer" => fn(u32, u32),
    gen_textures: "glGenTextures" => fn(i32, *mut u32),
    delete_textures: "glDeleteTextures" => fn(i32, *const u32),
    bind_texture: "glBindTexture" => fn(u32, u32),
    tex_image_2d: "glTexImage2D" => fn(u32, i32, i32, i32, i32, i32, u32, u32, *const c_void),
    tex_parameteri: "glTexParameteri" => fn(u32, u32, i32),
    framebuffer_texture_2d: "glFramebufferTexture2D" => fn(u32, u32, u32, u32, i32),
    check_framebuffer_status: "glCheckFramebufferStatus" => fn(u32) -> u32,
    viewport: "glViewport" => fn(i32, i32, i32, i32),
    draw_arrays: "glDrawArrays" => fn(u32, i32, i32),
    read_pixels: "glReadPixels" => fn(i32, i32, i32, i32, u32, u32, *mut c_void),
    gen_vertex_arrays: "glGenVertexArrays" => fn(i32, *mut u32),
    bind_vertex_array: "glBindVertexArray" => fn(u32),
    get_string: "glGetString" => fn(u32) -> *const u8,
    get_integerv: "glGetIntegerv" => fn(u32, *mut i32),
    finish: "glFinish" => fn(),
}

const FRAGMENT_HEAD: &str = "#version 300 es
precision highp float;
precision highp int;
uniform vec2 u_off;
uniform vec2 u_step;
uniform vec2 u_size;
uniform vec2 u_xr;
uniform vec2 u_yr;
uniform vec2 u_log;
out vec4 o;
float gpow(float a, float b) {
    // GLSL's pow() is undefined for negative bases; integer exponents must work (x^2, x^-3)
    if (b == floor(b) && abs(b) < 2048.0) {
        float r = 1.0;
        float n = abs(b);
        float base = a;
        for (int i = 0; i < 12; i++) {
            if (mod(n, 2.0) >= 1.0) { r *= base; }
            base *= base;
            n = floor(n / 2.0);
        }
        return b < 0.0 ? 1.0 / r : r;
    }
    return pow(a, b);
}
void main() {
    vec2 p = u_off + floor(gl_FragCoord.xy) * u_step;
    float tx = u_xr.x + p.x / u_size.x * (u_xr.y - u_xr.x);
    float ty = u_yr.y - p.y / u_size.y * (u_yr.y - u_yr.x);
    float x = u_log.x > 0.5 ? exp(tx) : tx;
    float y = u_log.y > 0.5 ? exp(ty) : ty;
    float r = ";
const FRAGMENT_TAIL: &str = ";
    o = vec4(r, 0.0, 0.0, 1.0);
}
";
const VERTEX: &str = "#version 300 es
void main() {
    vec2 p = vec2(float((gl_VertexID << 1) & 2), float(gl_VertexID & 2));
    gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
}
";

struct Gpu {
    gl: Gl,
    renderer: String,
    max_size: usize,
    vao: u32,
    fbo: u32,
    tex: u32,
    tex_size: (usize, usize),
    /// expression -> linked program (None = the driver rejected it)
    programs: HashMap<String, Option<u32>>,
    jobs: usize,
}

impl Gpu {
    unsafe fn open() -> Result<Gpu, String> {
        let open = |names: &[&str]| {
            for n in names {
                let c = CString::new(*n).unwrap();
                let h = dlopen(c.as_ptr(), RTLD_NOW);
                if !h.is_null() {
                    return Ok(h);
                }
            }
            Err(format!("could not load {}", names[0]))
        };
        let egl = open(&["libEGL.so.1", "libEGL.so"])?;
        let gles = open(&["libGLESv2.so.2", "libGLESv2.so"])?;
        let sym = |name: &str| -> Result<*mut c_void, String> {
            let c = CString::new(name).unwrap();
            let p = dlsym(egl, c.as_ptr());
            if p.is_null() { Err(format!("libEGL lacks {name}")) } else { Ok(p) }
        };
        let get_proc: unsafe extern "C" fn(*const c_char) -> *mut c_void = std::mem::transmute(sym("eglGetProcAddress")?);
        let get_display: unsafe extern "C" fn(*mut c_void) -> *mut c_void = std::mem::transmute(sym("eglGetDisplay")?);
        let initialize: unsafe extern "C" fn(*mut c_void, *mut i32, *mut i32) -> u32 = std::mem::transmute(sym("eglInitialize")?);
        let bind_api: unsafe extern "C" fn(u32) -> u32 = std::mem::transmute(sym("eglBindAPI")?);
        let choose_config: unsafe extern "C" fn(*mut c_void, *const i32, *mut *mut c_void, i32, *mut i32) -> u32 = std::mem::transmute(sym("eglChooseConfig")?);
        let create_context: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *const i32) -> *mut c_void = std::mem::transmute(sym("eglCreateContext")?);
        let create_pbuffer: unsafe extern "C" fn(*mut c_void, *mut c_void, *const i32) -> *mut c_void = std::mem::transmute(sym("eglCreatePbufferSurface")?);
        let make_current: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void) -> u32 = std::mem::transmute(sym("eglMakeCurrent")?);

        // 1) Mesa's headless "surfaceless" platform (no display server needed), 2) the default display
        let mut displays: Vec<*mut c_void> = Vec::new();
        let name = CString::new("eglGetPlatformDisplayEXT").unwrap();
        let pd = get_proc(name.as_ptr());
        if !pd.is_null() {
            let f: unsafe extern "C" fn(u32, *mut c_void, *const i32) -> *mut c_void = std::mem::transmute(pd);
            let d = f(0x31DD, std::ptr::null_mut(), std::ptr::null());
            if !d.is_null() {
                displays.push(d);
            }
        }
        let d = get_display(std::ptr::null_mut());
        if !d.is_null() {
            displays.push(d);
        }
        let mut last_err = "no EGL display".to_string();
        for dpy in displays {
            let (mut maj, mut min) = (0, 0);
            if initialize(dpy, &mut maj, &mut min) == 0 {
                last_err = "eglInitialize failed".into();
                continue;
            }
            if bind_api(0x30A0) == 0 {
                last_err = "OpenGL ES is not available".into();
                continue;
            }
            let cfg_attr = [0x3040, 0x40, 0x3033, 1, 0x3038]; // ES3 renderable, pbuffer-capable
            let mut cfg: *mut c_void = std::ptr::null_mut();
            let mut n = 0;
            if choose_config(dpy, cfg_attr.as_ptr(), &mut cfg, 1, &mut n) == 0 || n == 0 {
                last_err = "no suitable EGL config".into();
                continue;
            }
            let ctx = create_context(dpy, cfg, std::ptr::null_mut(), [0x3098, 3, 0x3038].as_ptr());
            if ctx.is_null() {
                last_err = "could not create an OpenGL ES 3 context".into();
                continue;
            }
            let surf = create_pbuffer(dpy, cfg, [0x3057, 1, 0x3056, 1, 0x3038].as_ptr());
            if make_current(dpy, surf, surf, ctx) == 0 && make_current(dpy, std::ptr::null_mut(), std::ptr::null_mut(), ctx) == 0 {
                last_err = "eglMakeCurrent failed".into();
                continue;
            }
            let gl = Gl::load(gles, get_proc)?;
            let s = |e: u32| {
                let p = (gl.get_string)(e);
                if p.is_null() { String::new() } else { CStr::from_ptr(p as *const c_char).to_string_lossy().into_owned() }
            };
            let renderer = format!("{} ({})", s(0x1F01), s(0x1F00));
            let mut max = 0;
            (gl.get_integerv)(0x0D33, &mut max);
            let mut vao = 0;
            (gl.gen_vertex_arrays)(1, &mut vao);
            let (mut fbo, mut tex) = (0, 0);
            (gl.gen_framebuffers)(1, &mut fbo);
            (gl.gen_textures)(1, &mut tex);
            return Ok(Gpu { gl, renderer, max_size: max.max(0) as usize, vao, fbo, tex, tex_size: (0, 0), programs: HashMap::new(), jobs: 0 });
        }
        Err(last_err)
    }

    unsafe fn compile(&self, kind: u32, src: &str) -> Result<u32, String> {
        let gl = &self.gl;
        let sh = (gl.create_shader)(kind);
        let c = CString::new(src).unwrap();
        (gl.shader_source)(sh, 1, &c.as_ptr(), std::ptr::null());
        (gl.compile_shader)(sh);
        let mut ok = 0;
        (gl.get_shaderiv)(sh, 0x8B81, &mut ok);
        if ok == 0 {
            let mut buf = vec![0u8; 2048];
            let mut len = 0;
            (gl.get_shader_info_log)(sh, buf.len() as i32, &mut len, buf.as_mut_ptr() as *mut c_char);
            (gl.delete_shader)(sh);
            return Err(String::from_utf8_lossy(&buf[..len.max(0) as usize]).into_owned());
        }
        Ok(sh)
    }

    unsafe fn program_for(&mut self, expr: &str) -> Result<Option<u32>, String> {
        if let Some(p) = self.programs.get(expr) {
            return Ok(*p);
        }
        if self.programs.len() > 64 {
            for p in self.programs.values().flatten() {
                (self.gl.delete_program)(*p);
            }
            self.programs.clear();
        }
        let frag = format!("{FRAGMENT_HEAD}{expr}{FRAGMENT_TAIL}");
        let built = (|| -> Result<u32, String> {
            let vs = self.compile(0x8B31, VERTEX)?;
            let fs = self.compile(0x8B30, &frag)?;
            let gl = &self.gl;
            let prog = (gl.create_program)();
            (gl.attach_shader)(prog, vs);
            (gl.attach_shader)(prog, fs);
            (gl.link_program)(prog);
            (gl.delete_shader)(vs);
            (gl.delete_shader)(fs);
            let mut ok = 0;
            (gl.get_programiv)(prog, 0x8B82, &mut ok);
            if ok == 0 {
                let mut buf = vec![0u8; 2048];
                let mut len = 0;
                (gl.get_program_info_log)(prog, buf.len() as i32, &mut len, buf.as_mut_ptr() as *mut c_char);
                (gl.delete_program)(prog);
                return Err(String::from_utf8_lossy(&buf[..len.max(0) as usize]).into_owned());
            }
            Ok(prog)
        })();
        match built {
            Ok(p) => {
                self.programs.insert(expr.to_string(), Some(p));
                Ok(Some(p))
            }
            Err(e) => {
                eprintln!("note: the GPU driver rejected an expression ({}); using the CPU for it", e.lines().next().unwrap_or(""));
                self.programs.insert(expr.to_string(), None);
                Ok(None)
            }
        }
    }

    unsafe fn eval(&mut self, expr: &str, map: &Map, w: usize, h: usize, off: (f64, f64), step: (f64, f64)) -> Result<Option<Vec<f32>>, String> {
        if w == 0 || h == 0 || w > self.max_size || h > self.max_size {
            return Ok(None);
        }
        let Some(prog) = self.program_for(expr)? else { return Ok(None) };
        if self.tex_size != (w, h) {
            let gl = &self.gl;
            (gl.bind_texture)(0x0DE1, self.tex);
            (gl.tex_image_2d)(0x0DE1, 0, 0x8814, w as i32, h as i32, 0, 0x1908, 0x1406, std::ptr::null());
            (gl.tex_parameteri)(0x0DE1, 0x2801, 0x2600);
            (gl.tex_parameteri)(0x0DE1, 0x2800, 0x2600);
            (gl.bind_framebuffer)(0x8D40, self.fbo);
            (gl.framebuffer_texture_2d)(0x8D40, 0x8CE0, 0x0DE1, self.tex, 0);
            if (gl.check_framebuffer_status)(0x8D40) != 0x8CD5 {
                self.tex_size = (0, 0);
                return Err("this GPU cannot render to float textures".into());
            }
            self.tex_size = (w, h);
        }
        let gl = &self.gl;
        (gl.bind_framebuffer)(0x8D40, self.fbo);
        (gl.bind_vertex_array)(self.vao);
        (gl.viewport)(0, 0, w as i32, h as i32);
        (gl.use_program)(prog);
        let set = |name: &str, a: f64, b: f64| {
            let c = CString::new(name).unwrap();
            (gl.uniform2f)((gl.get_uniform_location)(prog, c.as_ptr()), a as f32, b as f32);
        };
        let (xr, yr) = (map.xr(), map.yr());
        set("u_off", off.0, off.1);
        set("u_step", step.0, step.1);
        set("u_size", map.w, map.h);
        set("u_xr", xr.0, xr.1);
        set("u_yr", yr.0, yr.1);
        set("u_log", map.xlog as u8 as f64, map.ylog as u8 as f64);
        (gl.draw_arrays)(0x0004, 0, 3);
        let mut px = vec![0f32; w * h * 4];
        (gl.read_pixels)(0, 0, w as i32, h as i32, 0x1908, 0x1406, px.as_mut_ptr() as *mut c_void);
        (gl.finish)();
        self.jobs += 1;
        Ok(Some(px.chunks_exact(4).map(|c| c[0]).collect()))
    }
}

enum State {
    Untried,
    Ready(Box<Gpu>),
    Failed(String),
}

thread_local! {
    static STATE: RefCell<State> = const { RefCell::new(State::Untried) };
}

fn with_gpu<R>(f: impl FnOnce(&mut Gpu) -> R) -> Option<R> {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        if matches!(*s, State::Untried) {
            *s = match unsafe { Gpu::open() } {
                Ok(g) => State::Ready(Box::new(g)),
                Err(e) => {
                    eprintln!("note: GPU unavailable ({e}); using the CPU");
                    State::Failed(e)
                }
            };
        }
        match &mut *s {
            State::Ready(g) => Some(f(g)),
            _ => None,
        }
    })
}

/// Evaluate `prog(x, y)` for every cell of a `w` x `h` grid on the GPU. Cell `(c, r)` is sampled
/// at pixel position `off + (c, r) * step` (pixel space of `map`). Returns `None` when the GPU
/// cannot do it (the caller then uses the CPU).
pub fn eval_grid(prog: &Program, map: &Map, w: usize, h: usize, off: (f64, f64), step: (f64, f64)) -> Option<Vec<f32>> {
    let expr = prog.to_glsl(&["x", "y"])?;
    with_gpu(|g| match unsafe { g.eval(&expr, map, w, h, off, step) } {
        Ok(v) => v,
        Err(e) => {
            eprintln!("note: GPU evaluation failed ({e}); using the CPU");
            None
        }
    })
    .flatten()
}

/// Number of GPU jobs completed on this thread (for tests and `gpu_info()`).
pub fn jobs() -> usize {
    STATE.with(|s| match &*s.borrow() {
        State::Ready(g) => g.jobs,
        _ => 0,
    })
}

/// Can a GPU context be created here? (Tries once.)
pub fn available() -> bool {
    with_gpu(|_| ()).is_some()
}

/// Human-readable status, for `gpu_info()`.
pub fn info() -> String {
    if !available() {
        return STATE.with(|s| match &*s.borrow() {
            State::Failed(e) => format!("unavailable: {e}"),
            _ => "unavailable".into(),
        });
    }
    with_gpu(|g| format!("{}, {} GPU jobs so far", g.renderer, g.jobs)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interp::Interp;
    use crate::render::{layout, paint};
    use crate::scene::{Callable, Item, View};

    fn prog(src: &str) -> Program {
        let mut it = Interp::new();
        let stmt = if src.contains('<') || src.contains('>') { format!("{src};") } else { format!("implicit {src};") };
        it.run(&stmt).unwrap();
        match it.scene.items.pop() {
            Some(Item::Region { f: Callable::Fast(p), .. }) | Some(Item::Implicit { f: Callable::Fast(p), .. }) => p,
            _ => panic!("expected a compiled program"),
        }
    }

    const V: View = View { xmin: -5.0, xmax: 5.0, ymin: -5.0, ymax: 5.0 };

    #[test]
    fn glsl_text_for_negative_constants_and_powers() {
        let g = prog("x^2 - 3*y < -1.5").to_glsl(&["x", "y"]).unwrap();
        assert!(g.contains("gpow(x, (2.0))"), "{g}");
        assert!(!g.contains("--"), "negative constants must be parenthesised: {g}");
    }

    /// Compares the GPU with the CPU on a grid. Silently passes when this machine has no EGL / GLES.
    #[test]
    fn gpu_matches_cpu_when_available() {
        if !available() {
            eprintln!("(no GPU / software GL here: GPU test skipped)");
            return;
        }
        let map = Map::new(V, 90.0, 60.0, false, false);
        for src in ["x^2 + y^2 - 4 > 0 && y < x", "sin(x*y) + x^3 / 10 - y", "x^-2 + y^3 < 1", "hypot(x, y) < 3 || max(x, y) > 4", "atan2(y, x) * 2 > mod(x, 2)"] {
            let p = prog(src);
            let gpu = eval_grid(&p, &map, 90, 60, (0.5, 0.5), (1.0, 1.0)).expect("gpu job");
            let mut bad = 0;
            for r in 0..60 {
                for c in 0..90 {
                    let cpu = p.eval(&[map.wx(c as f64 + 0.5), map.wy(r as f64 + 0.5)]);
                    let g = gpu[r * 90 + c] as f64;
                    let same = (cpu.is_nan() && g.is_nan()) || (cpu - g).abs() <= 1e-3 * cpu.abs().max(1.0) || (cpu.is_infinite() && g.is_infinite());
                    // comparisons can flip right at a boundary because f32 != f64: tolerate a few cells
                    if !same {
                        bad += 1;
                    }
                }
            }
            assert!(bad <= 12, "{src}: {bad} of 5400 cells differ");
        }
        assert!(jobs() >= 5);
    }

    #[test]
    fn gpu_log_axes_and_fills_render_like_the_cpu() {
        if !available() {
            return;
        }
        let src = "grid(\"log\"); view(0.1, 100, 0.1, 100); y > x^0.5, \"red\", 1; implicit x*y = 10, \"blue\";";
        let render = |gpu: bool| {
            let mut it = Interp::new();
            it.run(&format!("gpu({gpu}); {src}")).unwrap();
            let v = it.scene.view.unwrap();
            paint(&layout(&mut it, v, 200, 150))
        };
        let (cpu, gpu) = (render(false), render(true));
        let diff = cpu.px.iter().zip(gpu.px.iter()).filter(|(a, b)| (**a as i32 - **b as i32).abs() > 40).count();
        assert!(diff < cpu.px.len() / 50, "{diff} of {} bytes differ noticeably", cpu.px.len());
        assert!(jobs() >= 2);
    }
}
