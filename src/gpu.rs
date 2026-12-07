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
use crate::render::{Canvas, Map, Plan, Prim};
use crate::scene::Anchor;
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
    uniform1f_mode: "glUniform1f" => fn(i32, f32),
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
    gen_buffers: "glGenBuffers" => fn(i32, *mut u32),
    bind_buffer: "glBindBuffer" => fn(u32, u32),
    buffer_data: "glBufferData" => fn(u32, isize, *const c_void, u32),
    enable_vertex_attrib_array: "glEnableVertexAttribArray" => fn(u32),
    disable_vertex_attrib_array: "glDisableVertexAttribArray" => fn(u32),
    vertex_attrib_pointer: "glVertexAttribPointer" => fn(u32, i32, u32, u8, i32, *const c_void),
    enable: "glEnable" => fn(u32),
    disable: "glDisable" => fn(u32),
    blend_func: "glBlendFunc" => fn(u32, u32),
    blend_equation: "glBlendEquation" => fn(u32),
    clear_color: "glClearColor" => fn(f32, f32, f32, f32),
    clear: "glClear" => fn(u32),
    uniform1i: "glUniform1i" => fn(i32, i32),
    uniform4f: "glUniform4f" => fn(i32, f32, f32, f32, f32),
    active_texture: "glActiveTexture" => fn(u32),
    pixel_storei: "glPixelStorei" => fn(u32, i32),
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
    float x = u_log.x < -0.5 ? p.x : (u_log.x > 0.5 ? exp(tx) : tx);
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
    paint: Option<PaintRes>,
    wave: Option<WaveRes>,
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
            return Ok(Gpu { gl, renderer, max_size: max.max(0) as usize, vao, fbo, tex, tex_size: (0, 0), programs: HashMap::new(), jobs: 0, paint: None, wave: None });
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

    unsafe fn link(&self, vs_src: &str, fs_src: &str) -> Result<u32, String> {
        let vs = self.compile(0x8B31, vs_src)?;
        let fs = self.compile(0x8B30, fs_src)?;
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
        let built = self.link(VERTEX, &frag);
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

    unsafe fn eval(&mut self, expr: &str, map: &Map, w: usize, h: usize, off: (f64, f64), step: (f64, f64), linear: bool) -> Result<Option<Vec<f32>>, String> {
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
        set("u_log", if linear { -1.0 } else { map.xlog as u8 as f64 }, map.ylog as u8 as f64);
        (gl.draw_arrays)(0x0004, 0, 3);
        let mut px = vec![0f32; w * h * 4];
        (gl.read_pixels)(0, 0, w as i32, h as i32, 0x1908, 0x1406, px.as_mut_ptr() as *mut c_void);
        (gl.finish)();
        self.jobs += 1;
        Ok(Some(px.chunks_exact(4).map(|c| c[0]).collect()))
    }
}

// ---------------------------------------------------------------------------------------------
// Rasteriser: the same pictures as `render::paint`, drawn by the GPU
// ---------------------------------------------------------------------------------------------

const STROKE_VS: &str = "#version 300 es
layout(location = 0) in vec2 a_pos;
layout(location = 1) in vec2 a_a;
layout(location = 2) in vec2 a_b;
layout(location = 3) in float a_w;
uniform vec2 u_res;
out vec2 v_p;
flat out vec2 v_a;
flat out vec2 v_b;
flat out float v_w;
void main() {
    v_p = a_pos; v_a = a_a; v_b = a_b; v_w = a_w;
    gl_Position = vec4(a_pos.x / u_res.x * 2.0 - 1.0, 1.0 - a_pos.y / u_res.y * 2.0, 0.0, 1.0);
}
";
// coverage of a pixel by the capsule a-b: exactly the CPU rasteriser's formula
const STROKE_FS: &str = "#version 300 es
precision highp float;
in vec2 v_p;
flat in vec2 v_a;
flat in vec2 v_b;
flat in float v_w;
uniform vec4 u_color;
uniform float u_mode;
out vec4 o;
void main() {
    vec2 pa = v_p - v_a;
    vec2 ba = v_b - v_a;
    float len2 = dot(ba, ba);
    float t = len2 == 0.0 ? 0.0 : clamp(dot(pa, ba) / len2, 0.0, 1.0);
    float d = length(pa - t * ba);
    float cov = clamp(v_w * 0.5 + 0.5 - d, 0.0, 1.0);
    if (u_mode < 0.5) { o = vec4(u_color.rgb, cov * u_color.a); } else { o = vec4(cov, 0.0, 0.0, 1.0); }
}
";
const COMPOSITE_FS: &str = "#version 300 es
precision highp float;
uniform sampler2D u_tex;
uniform vec4 u_color;
out vec4 o;
void main() {
    float c = texelFetch(u_tex, ivec2(gl_FragCoord.xy), 0).r;
    o = vec4(u_color.rgb, c * u_color.a);
}
";
const FILL_FS: &str = "#version 300 es
precision highp float;
uniform sampler2D u_tex;
uniform vec4 u_color;
uniform vec2 u_res;
out vec4 o;
void main() {
    float m = texelFetch(u_tex, ivec2(int(gl_FragCoord.x), int(u_res.y) - 1 - int(gl_FragCoord.y)), 0).r;
    o = vec4(u_color.rgb, (m > 0.0 ? 1.0 : 0.0) * u_color.a);   // mask bytes are 0/1, not 0/255
}
";
const TEXT_VS: &str = "#version 300 es
layout(location = 0) in vec2 a_pos;
layout(location = 1) in vec2 a_g;
layout(location = 2) in float a_idx;
uniform vec2 u_res;
out vec2 v_g;
flat out float v_idx;
void main() {
    v_g = a_g; v_idx = a_idx;
    gl_Position = vec4(a_pos.x / u_res.x * 2.0 - 1.0, 1.0 - a_pos.y / u_res.y * 2.0, 0.0, 1.0);
}
";
const TEXT_FS: &str = "#version 300 es
precision highp float;
in vec2 v_g;
flat in float v_idx;
uniform sampler2D u_tex;
uniform vec4 u_color;
out vec4 o;
void main() {
    if (v_g.x >= 7.0 || v_g.y >= 14.0 || v_g.x < 0.0 || v_g.y < 0.0) { discard; }
    float c = texelFetch(u_tex, ivec2(int(v_idx) * 7 + int(v_g.x), int(v_g.y)), 0).r;
    o = vec4(u_color.rgb, c * u_color.a);
}
";

struct PaintRes {
    stroke: u32,
    composite: u32,
    fill: u32,
    text: u32,
    vbo: u32,
    fbo: u32,
    tex: u32,
    cov_fbo: u32,
    cov_tex: u32,
    mask_tex: u32,
    atlas_tex: u32,
    size: (usize, usize),
}

impl Gpu {
    unsafe fn new_texture(&self, internal: u32, w: usize, h: usize, format: u32, ty: u32, data: *const c_void) -> u32 {
        let gl = &self.gl;
        let mut t = 0;
        (gl.gen_textures)(1, &mut t);
        (gl.bind_texture)(0x0DE1, t);
        (gl.tex_image_2d)(0x0DE1, 0, internal as i32, w as i32, h as i32, 0, format, ty, data);
        (gl.tex_parameteri)(0x0DE1, 0x2801, 0x2600);
        (gl.tex_parameteri)(0x0DE1, 0x2800, 0x2600);
        (gl.tex_parameteri)(0x0DE1, 0x2802, 0x812F);
        (gl.tex_parameteri)(0x0DE1, 0x2803, 0x812F);
        t
    }

    unsafe fn attach(&self, fbo: u32, tex: u32) -> Result<(), String> {
        let gl = &self.gl;
        (gl.bind_framebuffer)(0x8D40, fbo);
        (gl.framebuffer_texture_2d)(0x8D40, 0x8CE0, 0x0DE1, tex, 0);
        if (gl.check_framebuffer_status)(0x8D40) != 0x8CD5 {
            return Err("incomplete framebuffer".into());
        }
        Ok(())
    }

    unsafe fn paint_res(&mut self, w: usize, h: usize) -> Result<(), String> {
        if self.paint.is_none() {
            let stroke = self.link(STROKE_VS, STROKE_FS)?;
            let composite = self.link(VERTEX, COMPOSITE_FS)?;
            let fill = self.link(VERTEX, FILL_FS)?;
            let text = self.link(TEXT_VS, TEXT_FS)?;
            let gl = &self.gl;
            let (mut vbo, mut fbo, mut cov_fbo) = (0, 0, 0);
            (gl.gen_buffers)(1, &mut vbo);
            (gl.gen_framebuffers)(1, &mut fbo);
            (gl.gen_framebuffers)(1, &mut cov_fbo);
            (gl.pixel_storei)(0x0CF5, 1);
            // glyph atlas: 95 glyphs of 7x14, one byte per texel
            use crate::font::{FONT, FONT_H, FONT_W};
            let aw = 95 * FONT_W;
            let mut atlas = vec![0u8; aw * FONT_H];
            for (g, rows) in FONT.iter().enumerate() {
                for (ry, bits) in rows.iter().enumerate().take(FONT_H) {
                    for rx in 0..FONT_W {
                        if bits >> (FONT_W - 1 - rx) & 1 == 1 {
                            atlas[ry * aw + g * FONT_W + rx] = 255;
                        }
                    }
                }
            }
            let atlas_tex = self.new_texture(0x8229, aw, FONT_H, 0x1903, 0x1401, atlas.as_ptr() as *const c_void);
            self.paint = Some(PaintRes { stroke, composite, fill, text, vbo, fbo, tex: 0, cov_fbo, cov_tex: 0, mask_tex: 0, atlas_tex, size: (0, 0) });
        }
        if self.paint.as_ref().unwrap().size != (w, h) {
            let (old_tex, old_cov, old_mask) = {
                let p = self.paint.as_ref().unwrap();
                (p.tex, p.cov_tex, p.mask_tex)
            };
            for t in [old_tex, old_cov, old_mask] {
                if t != 0 {
                    (self.gl.delete_textures)(1, &t);
                }
            }
            let tex = self.new_texture(0x8058, w, h, 0x1908, 0x1401, std::ptr::null());
            let cov_tex = self.new_texture(0x8058, w, h, 0x1908, 0x1401, std::ptr::null());
            let mask_tex = self.new_texture(0x8229, w, h, 0x1903, 0x1401, std::ptr::null());
            let (fbo, cov_fbo) = {
                let p = self.paint.as_ref().unwrap();
                (p.fbo, p.cov_fbo)
            };
            self.attach(fbo, tex)?;
            self.attach(cov_fbo, cov_tex)?;
            let p = self.paint.as_mut().unwrap();
            p.tex = tex;
            p.cov_tex = cov_tex;
            p.mask_tex = mask_tex;
            p.size = (w, h);
        }
        Ok(())
    }

    unsafe fn uni(&self, prog: u32, name: &str) -> i32 {
        let c = CString::new(name).unwrap();
        (self.gl.get_uniform_location)(prog, c.as_ptr())
    }

    /// Upload `verts` (floats, `stride` per vertex) and draw them as triangles.
    unsafe fn draw_tris(&self, verts: &[f32], layout: &[(u32, i32)], stride: usize) {
        let gl = &self.gl;
        let pr = self.paint.as_ref().unwrap();
        (gl.bind_vertex_array)(self.vao);
        (gl.bind_buffer)(0x8892, pr.vbo);
        let mut off = 0usize;
        for k in 0..4u32 {
            (gl.disable_vertex_attrib_array)(k);
        }
        for (loc, n) in layout {
            (gl.enable_vertex_attrib_array)(*loc);
            (gl.vertex_attrib_pointer)(*loc, *n, 0x1406, 0, (stride * 4) as i32, (off * 4) as *const c_void);
            off += *n as usize;
        }
        // chunks keep single uploads modest
        let per_chunk = (stride * 6 * 100_000).max(stride * 6);
        for chunk in verts.chunks(per_chunk) {
            (gl.buffer_data)(0x8892, (chunk.len() * 4) as isize, chunk.as_ptr() as *const c_void, 0x88E8);
            (gl.draw_arrays)(0x0004, 0, (chunk.len() / stride) as i32);
        }
    }

    unsafe fn draw_fullscreen(&self) {
        (self.gl.bind_vertex_array)(self.vao);
        (self.gl.draw_arrays)(0x0004, 0, 3);
    }

    unsafe fn set_color(&self, prog: u32, c: crate::scene::Color, a: f64) {
        (self.gl.uniform4f)(self.uni(prog, "u_color"), c.0 as f32 / 255.0, c.1 as f32 / 255.0, c.2 as f32 / 255.0, a as f32);
    }

    unsafe fn paint(&mut self, plan: &Plan) -> Result<Option<Canvas>, String> {
        let (w, h) = (plan.w, plan.h);
        if w == 0 || h == 0 || w > self.max_size || h > self.max_size {
            return Ok(None);
        }
        if plan.prims.iter().any(|p| matches!(p, Prim::Image { .. })) {
            return Ok(None); // heat maps are blitted by the CPU rasteriser
        }
        self.paint_res(w, h)?;
        let (stroke, composite, fill, text, fbo, cov_fbo, cov_tex, mask_tex, atlas_tex) = {
            let p = self.paint.as_ref().unwrap();
            (p.stroke, p.composite, p.fill, p.text, p.fbo, p.cov_fbo, p.cov_tex, p.mask_tex, p.atlas_tex)
        };
        let (wf, hf) = (w as f32, h as f32);
        let gl = &self.gl;
        (gl.viewport)(0, 0, w as i32, h as i32);
        (gl.bind_framebuffer)(0x8D40, fbo);
        (gl.disable)(0x0BE2);
        (gl.clear_color)(plan.bg.0 as f32 / 255.0, plan.bg.1 as f32 / 255.0, plan.bg.2 as f32 / 255.0, 1.0);
        (gl.clear)(0x4000);
        (gl.enable)(0x0BE2);
        (gl.blend_func)(0x0302, 0x0303);
        (gl.blend_equation)(0x8006);

        // segments -> two triangles each (bounding quad); the fragment shader does the shape
        let quads = |segs: &mut dyn Iterator<Item = ((f64, f64), (f64, f64))>, width: f64| -> Vec<f32> {
            let mut v: Vec<f32> = Vec::new();
            let hw = width / 2.0 + 0.5;
            for (a, b) in segs {
                if !(a.0.is_finite() && a.1.is_finite() && b.0.is_finite() && b.1.is_finite()) {
                    continue;
                }
                let c = |t: f64| t.clamp(-1e6, 1e6);
                let (a, b) = ((c(a.0), c(a.1)), (c(b.0), c(b.1)));
                let (x0, x1) = (a.0.min(b.0) - hw, a.0.max(b.0) + hw);
                let (y0, y1) = (a.1.min(b.1) - hw, a.1.max(b.1) + hw);
                if x1 < 0.0 || x0 > w as f64 || y1 < 0.0 || y0 > h as f64 {
                    continue;
                }
                let corners = [(x0, y0), (x1, y0), (x1, y1), (x0, y0), (x1, y1), (x0, y1)];
                for (px, py) in corners {
                    v.extend_from_slice(&[px as f32, py as f32, a.0 as f32, a.1 as f32, b.0 as f32, b.1 as f32, width as f32]);
                }
            }
            v
        };
        let stroke_layout = [(0, 2), (1, 2), (2, 2), (3, 1)];

        for prim in &plan.prims {
            match prim {
                Prim::Line { .. } | Prim::Segs { .. } | Prim::Dots { .. } => {
                    let (verts, color, alpha, width, translucent) = match prim {
                        Prim::Line { pts, color, width, alpha } => (quads(&mut pts.windows(2).map(|p| (p[0], p[1])), *width), *color, *alpha, *width, *alpha < 0.999),
                        Prim::Segs { segs, color, width, alpha } => (quads(&mut segs.iter().map(|s| (s[0], s[1])), *width), *color, *alpha, *width, *alpha < 0.999),
                        Prim::Dots { pts, color, r, alpha } => (quads(&mut pts.iter().map(|p| (*p, *p)), r * 2.0), *color, *alpha, r * 2.0, false),
                        _ => unreachable!(),
                    };
                    let _ = width;
                    if verts.is_empty() {
                        continue;
                    }
                    (gl.use_program)(stroke);
                    (gl.uniform2f)(self.uni(stroke, "u_res"), wf, hf);
                    if translucent {
                        // one shape: take the MAX coverage of overlapping segments, then blend once
                        (gl.bind_framebuffer)(0x8D40, cov_fbo);
                        (gl.disable)(0x0BE2);
                        (gl.clear_color)(0.0, 0.0, 0.0, 1.0);
                        (gl.clear)(0x4000);
                        (gl.enable)(0x0BE2);
                        (gl.blend_equation)(0x8008);
                        (gl.blend_func)(1, 1);
                        (gl.uniform1f_mode)(self.uni(stroke, "u_mode"), 1.0);
                        self.draw_tris(&verts, &stroke_layout, 7);
                        (gl.blend_equation)(0x8006);
                        (gl.blend_func)(0x0302, 0x0303);
                        (gl.bind_framebuffer)(0x8D40, fbo);
                        (gl.use_program)(composite);
                        (gl.active_texture)(0x84C0);
                        (gl.bind_texture)(0x0DE1, cov_tex);
                        (gl.uniform1i)(self.uni(composite, "u_tex"), 0);
                        self.set_color(composite, color, alpha);
                        self.draw_fullscreen();
                    } else {
                        (gl.uniform1f_mode)(self.uni(stroke, "u_mode"), 0.0);
                        self.set_color(stroke, color, alpha);
                        self.draw_tris(&verts, &stroke_layout, 7);
                    }
                }
                Prim::Fill { mask, color, alpha } => {
                    (gl.active_texture)(0x84C0);
                    (gl.bind_texture)(0x0DE1, mask_tex);
                    (gl.tex_image_2d)(0x0DE1, 0, 0x8229, w as i32, h as i32, 0, 0x1903, 0x1401, mask.as_ptr() as *const c_void);
                    (gl.use_program)(fill);
                    (gl.uniform1i)(self.uni(fill, "u_tex"), 0);
                    (gl.uniform2f)(self.uni(fill, "u_res"), wf, hf);
                    self.set_color(fill, *color, *alpha);
                    self.draw_fullscreen();
                }
                Prim::Image { .. } => {}
                Prim::Text { x, y, s, size, color, alpha, anchor } => {
                    use crate::font::{FONT_H, FONT_W};
                    let scale = (size / FONT_H as f64).max(0.05);
                    let cw = FONT_W as f64 * scale;
                    let total = cw * s.chars().count() as f64;
                    let x0 = match anchor {
                        Anchor::Left => *x,
                        Anchor::Center => x - total / 2.0,
                        Anchor::Right => x - total,
                    };
                    let y0 = y - FONT_H as f64 * scale / 2.0;
                    let ph = (FONT_H as f64 * scale).ceil();
                    let pw = cw.ceil();
                    let mut v: Vec<f32> = Vec::new();
                    for (k, ch) in s.chars().enumerate() {
                        let code = ch as usize;
                        if !(33..=126).contains(&code) {
                            continue;
                        }
                        let gx = (x0 + k as f64 * cw).round();
                        let gy = y0.round();
                        let (gw, gh) = (pw / scale, ph / scale);
                        let idx = (code - 32) as f32;
                        let cs = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
                        for (u, vv) in cs {
                            v.extend_from_slice(&[(gx + u * pw) as f32, (gy + vv * ph) as f32, (u * gw) as f32, (vv * gh) as f32, idx]);
                        }
                    }
                    if v.is_empty() {
                        continue;
                    }
                    (gl.use_program)(text);
                    (gl.uniform2f)(self.uni(text, "u_res"), wf, hf);
                    (gl.active_texture)(0x84C0);
                    (gl.bind_texture)(0x0DE1, atlas_tex);
                    (gl.uniform1i)(self.uni(text, "u_tex"), 0);
                    self.set_color(text, *color, *alpha);
                    self.draw_tris(&v, &[(0, 2), (1, 2), (2, 1)], 5);
                }
            }
        }
        // read back, flipping rows (GL's first row is the bottom one)
        (gl.bind_framebuffer)(0x8D40, fbo);
        let mut px = vec![0u8; w * h * 4];
        (gl.read_pixels)(0, 0, w as i32, h as i32, 0x1908, 0x1401, px.as_mut_ptr() as *mut c_void);
        (gl.finish)();
        let mut cv = Canvas::new(w, h);
        for r in 0..h {
            let src = &px[(h - 1 - r) * w * 4..(h - r) * w * 4];
            for (c, p) in src.chunks_exact(4).enumerate() {
                let i = (r * w + c) * 3;
                cv.px[i..i + 3].copy_from_slice(&p[..3]);
            }
        }
        self.jobs += 1;
        Ok(Some(cv))
    }
}

// ---------------------------------------------------------------------------------------------
// Wave solver: the 2D time-dependent Schroedinger equation, integrated entirely on the GPU
// ---------------------------------------------------------------------------------------------

const WAVE_FS: &str = "#version 300 es
precision highp float;
precision highp int;
precision highp sampler2D;   // the default for samplers is lowp, which loses most of a float's digits
uniform sampler2D u_state;   // (re, im)
uniform sampler2D u_pot;     // (V, wall)
uniform vec2 u_n;
uniform float u_dt;
uniform float u_inv_dx2;
uniform int u_pass;
out vec4 o;
vec2 S(ivec2 c) {
    if (c.x < 0 || c.y < 0 || c.x >= int(u_n.x) || c.y >= int(u_n.y)) { return vec2(0.0); }
    return texelFetch(u_state, c, 0).rg;
}
void main() {
    ivec2 c = ivec2(gl_FragCoord.xy);
    vec2 s = S(c);
    vec2 p = texelFetch(u_pot, c, 0).rg;
    bool edge = c.x == 0 || c.y == 0 || c.x == int(u_n.x) - 1 || c.y == int(u_n.y) - 1;
    if (p.g > 0.5 || edge) { o = vec4(s, 0.0, 1.0); return; }
    vec2 l = (S(c + ivec2(1, 0)) + S(c - ivec2(1, 0)) + S(c + ivec2(0, 1)) + S(c - ivec2(0, 1)) - 4.0 * s) * u_inv_dx2;
    if (u_pass == 0) {
        o = vec4(s.x + u_dt * (-0.5 * l.y + p.r * s.y), s.y, 0.0, 1.0);
    } else {
        o = vec4(s.x, s.y - u_dt * (-0.5 * l.x + p.r * s.x), 0.0, 1.0);
    }
}
";

struct WaveRes {
    prog: u32,
    tex: [u32; 2],
    fbo: [u32; 2],
    pot: u32,
    n: (usize, usize),
    dx: f64,
    dt: f64,
    cur: usize,
    wall: Vec<bool>,
    cache: Option<(Vec<f32>, Vec<f32>)>,
}

impl Gpu {
    unsafe fn wave_free(&mut self) {
        if let Some(w) = self.wave.take() {
            let gl = &self.gl;
            (gl.delete_textures)(1, &w.tex[0]);
            (gl.delete_textures)(1, &w.tex[1]);
            (gl.delete_textures)(1, &w.pot);
            (gl.delete_program)(w.prog);
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn wave_init(&mut self, nx: usize, ny: usize, re: &[f64], im: &[f64], v: &[f64], wall: &[f64], dx: f64, dt: f64) -> Result<(), String> {
        if nx < 3 || ny < 3 || nx > self.max_size || ny > self.max_size {
            return Err(format!("grid {nx} x {ny} is outside 3..{} on this GPU", self.max_size));
        }
        self.wave_free();
        let prog = self.link(VERTEX, WAVE_FS)?;
        let n = nx * ny;
        let mut st = vec![0f32; n * 4];
        let mut pt = vec![0f32; n * 4];
        for i in 0..n {
            st[i * 4] = re[i] as f32;
            st[i * 4 + 1] = im[i] as f32;
            pt[i * 4] = v[i] as f32;
            pt[i * 4 + 1] = (wall[i] != 0.0) as u8 as f32;
        }
        (self.gl.pixel_storei)(0x0CF5, 4);
        let t0 = self.new_texture(0x8814, nx, ny, 0x1908, 0x1406, st.as_ptr() as *const c_void);
        let t1 = self.new_texture(0x8814, nx, ny, 0x1908, 0x1406, st.as_ptr() as *const c_void);
        let pot = self.new_texture(0x8814, nx, ny, 0x1908, 0x1406, pt.as_ptr() as *const c_void);
        let (mut f0, mut f1) = (0, 0);
        (self.gl.gen_framebuffers)(1, &mut f0);
        (self.gl.gen_framebuffers)(1, &mut f1);
        self.attach(f0, t0).map_err(|_| "this GPU cannot render to float textures".to_string())?;
        self.attach(f1, t1)?;
        self.wave = Some(WaveRes { prog, tex: [t0, t1], fbo: [f0, f1], pot, n: (nx, ny), dx, dt, cur: 0, wall: wall.iter().map(|w| *w != 0.0).collect(), cache: None });
        Ok(())
    }

    unsafe fn wave_step(&mut self, steps: usize) -> Result<(), String> {
        let Some(w) = self.wave.as_ref() else { return Err("wave_init() has not been called".into()) };
        let (prog, tex, fbo, pot, n, dx, dt, mut cur) = (w.prog, w.tex, w.fbo, w.pot, w.n, w.dx, w.dt, w.cur);
        let gl = &self.gl;
        (gl.disable)(0x0BE2);
        (gl.bind_vertex_array)(self.vao);
        (gl.viewport)(0, 0, n.0 as i32, n.1 as i32);
        (gl.use_program)(prog);
        (gl.uniform2f)(self.uni(prog, "u_n"), n.0 as f32, n.1 as f32);
        (gl.uniform1f_mode)(self.uni(prog, "u_dt"), dt as f32);
        (gl.uniform1f_mode)(self.uni(prog, "u_inv_dx2"), (1.0 / (dx * dx)) as f32);
        (gl.uniform1i)(self.uni(prog, "u_state"), 0);
        (gl.uniform1i)(self.uni(prog, "u_pot"), 1);
        (gl.active_texture)(0x84C1);
        (gl.bind_texture)(0x0DE1, pot);
        let u_pass = self.uni(prog, "u_pass");
        for k in 0..steps * 2 {
            let dst = 1 - cur;
            (gl.bind_framebuffer)(0x8D40, fbo[dst]);
            (gl.active_texture)(0x84C0);
            (gl.bind_texture)(0x0DE1, tex[cur]);
            (gl.uniform1i)(u_pass, (k % 2) as i32);
            (gl.draw_arrays)(0x0004, 0, 3);
            cur = dst;
        }
        (gl.active_texture)(0x84C0);
        let w = self.wave.as_mut().unwrap();
        w.cur = cur;
        w.cache = None;
        self.jobs += 1;
        Ok(())
    }

    unsafe fn wave_read(&mut self) -> Result<(), String> {
        let Some(w) = self.wave.as_ref() else { return Err("wave_init() has not been called".into()) };
        if w.cache.is_some() {
            return Ok(());
        }
        let (n, f) = (w.n, w.fbo[w.cur]);
        let gl = &self.gl;
        (gl.bind_framebuffer)(0x8D40, f);
        let mut px = vec![0f32; n.0 * n.1 * 4];
        (gl.pixel_storei)(0x0D05, 4);
        (gl.read_pixels)(0, 0, n.0 as i32, n.1 as i32, 0x1908, 0x1406, px.as_mut_ptr() as *mut c_void);
        (gl.finish)();
        let re = px.chunks_exact(4).map(|c| c[0]).collect();
        let im = px.chunks_exact(4).map(|c| c[1]).collect();
        self.wave.as_mut().unwrap().cache = Some((re, im));
        Ok(())
    }
}

/// Start (or restart) the GPU wave solver. `re`, `im`, `v`, `wall` are row-major `nx * ny` grids;
/// cells with `wall != 0` keep their value (hard walls) and the outermost ring is fixed.
/// `Ok(false)` means there is no usable GPU (the caller keeps simulating on the CPU).
#[allow(clippy::too_many_arguments)]
pub fn wave_init(nx: usize, ny: usize, re: &[f64], im: &[f64], v: &[f64], wall: &[f64], dx: f64, dt: f64) -> Result<bool, String> {
    match with_gpu(|g| unsafe { g.wave_init(nx, ny, re, im, v, wall, dx, dt) }) {
        None => Ok(false),
        Some(r) => r.map(|_| true),
    }
}

/// Advance the GPU wave solver by `steps` leapfrog steps (each = one update of re and of im).
pub fn wave_step(steps: usize) -> Result<(), String> {
    with_gpu(|g| unsafe { g.wave_step(steps) }).unwrap_or_else(|| Err("no GPU".into()))
}

/// Probability density `re^2 + im^2` per cell (NaN on wall cells), the grid size and the total
/// probability `sum * dx^2` over the non-wall cells.
pub fn wave_density() -> Result<(Vec<f64>, usize, usize, f64), String> {
    with_gpu(|g| unsafe {
        g.wave_read()?;
        let w = g.wave.as_ref().unwrap();
        let (re, im) = w.cache.as_ref().unwrap();
        let mut total = 0.0;
        let d: Vec<f64> = (0..re.len())
            .map(|i| {
                if w.wall[i] {
                    f64::NAN
                } else {
                    let v = re[i] as f64 * re[i] as f64 + im[i] as f64 * im[i] as f64;
                    total += v;
                    v
                }
            })
            .collect();
        Ok((d, w.n.0, w.n.1, total * w.dx * w.dx))
    })
    .unwrap_or_else(|| Err("no GPU".into()))
}

/// The current `(re, im)` grids, row-major.
pub fn wave_get() -> Result<(Vec<f32>, Vec<f32>), String> {
    with_gpu(|g| unsafe {
        g.wave_read()?;
        Ok(g.wave.as_ref().unwrap().cache.clone().unwrap())
    })
    .unwrap_or_else(|| Err("no GPU".into()))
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
    with_gpu(|g| match unsafe { g.eval(&expr, map, w, h, off, step, false) } {
        Ok(v) => v,
        Err(e) => {
            eprintln!("note: GPU evaluation failed ({e}); using the CPU");
            None
        }
    })
    .flatten()
}

/// Evaluate `prog(t)` at `t = t0 + i * dt` for `i in 0..n` (one variable, e.g. a parametric curve).
pub fn eval_linear(prog: &Program, t0: f64, dt: f64, n: usize) -> Option<Vec<f32>> {
    let expr = prog.to_glsl(&["x", "y"])?;
    let map = Map::new(crate::scene::View { xmin: 0.0, xmax: 1.0, ymin: 0.0, ymax: 1.0 }, 1.0, 1.0, false, false);
    with_gpu(|g| match unsafe { g.eval(&expr, &map, n, 1, (t0, 0.0), (dt, 0.0), true) } {
        Ok(v) => v,
        Err(e) => {
            eprintln!("note: GPU evaluation failed ({e}); using the CPU");
            None
        }
    })
    .flatten()
}

/// Draw a whole layout on the GPU (anti-aliased lines, dots, translucent fills, text) and read the
/// picture back. `None` means "use the CPU rasteriser".
pub fn paint(plan: &Plan) -> Option<Canvas> {
    with_gpu(|g| match unsafe { g.paint(plan) } {
        Ok(c) => c,
        Err(e) => {
            eprintln!("note: GPU drawing failed ({e}); using the CPU");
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

    /// Whole pictures: lines, translucent lines, dots, fills, text, grids, dark and log scenes.
    #[test]
    fn gpu_rasteriser_matches_cpu_rasteriser() {
        if !available() {
            return;
        }
        let scenes = [
            "plot sin(x), \"red\", 3; plot x^2/5, \"blue\", 6, 0.4; points([[1,1],[2,3],[-3,-2]], \"green\", 4); line(-4, -4, 4, 3, \"orange\", 2);",
            "x < 1, \"red\", 0.3; y > x^2 - 3, \"royalblue\", 0.5; text(0, 0, \"Hello GPU\", 28, \"black\", \"center\"); hud(10, 10, \"hud text\", 16);",
            "background(\"#101820\"); grid(\"polar\"); parametric(|t| 3*cos(3*t), |t| 3*sin(2*t), 0, 2*pi, \"gold\", 4, 0.7); implicit x^2 + y^2 = 9, \"white\";",
            "grid(\"log\"); view(0.1, 1000, 0.1, 100000); plot x^2, \"red\"; plot 10*x, \"green\", 2, 0.5;",
        ];
        for (k, src) in scenes.iter().enumerate() {
            let mut it = Interp::new();
            it.run(src).unwrap();
            let v = it.scene.view.unwrap_or(V);
            let plan = layout(&mut it, v, 240, 160);
            let cpu = paint(&plan);
            let gpu = super::paint(&plan).expect("gpu paint");
            let diff = cpu.px.iter().zip(gpu.px.iter()).filter(|(a, b)| (**a as i32 - **b as i32).abs() > 24).count();
            assert!(diff * 100 < cpu.px.len(), "scene {k}: {diff} of {} bytes differ noticeably", cpu.px.len());
        }
    }

    #[test]
    fn gpu_parametric_sampling_matches_the_cpu() {
        if !available() {
            return;
        }
        let mut it = Interp::new();
        it.run("parametric(|t| cos(t) * t, |t| sin(t) * t, 0, 10, \"red\");").unwrap();
        if let Some(crate::scene::Item::Param { fx, t1, .. }) = it.scene.items.first() {
            if let Callable::Fast(p) = fx {
                let n = 500;
                let dt = t1 / (n - 1) as f64;
                let g = eval_linear(p, 0.0, dt, n).expect("gpu");
                for i in 0..n {
                    let c = p.eval(&[dt * i as f64]);
                    assert!((c - g[i] as f64).abs() < 1e-4 * c.abs().max(1.0), "i={i}: {c} vs {}", g[i]);
                }
            } else {
                panic!("not compiled");
            }
        }
    }

    /// The GPU leapfrog solver must follow the same scheme as a straightforward CPU version.
    #[test]
    fn gpu_wave_solver_matches_the_cpu_scheme() {
        if !available() {
            eprintln!("(no GPU / software GL here: GPU test skipped)");
            return;
        }
        let (n, dx, dt, steps) = (24usize, 0.5f64, 0.02f64, 30usize);
        let gx = |i: usize| -6.0 + i as f64 * dx;
        let (mut re, mut im, mut v, mut wall) = (vec![0.0; n * n], vec![0.0; n * n], vec![0.0; n * n], vec![0.0; n * n]);
        for j in 0..n {
            for i in 0..n {
                let k = j * n + i;
                let (x, y) = (gx(i) + 1.5, gx(j));
                let g = (-(x * x + y * y) / 2.0).exp();
                re[k] = g * (1.5 * gx(i)).cos();
                im[k] = g * (1.5 * gx(i)).sin();
                v[k] = if (gx(i) - 2.0).abs() < 0.4 && gx(j).abs() > 1.0 { 3.0 } else { 0.0 };
                if i == 0 || j == 0 || i == n - 1 || j == n - 1 || gx(i).abs() > 5.0 {
                    wall[k] = 1.0;
                }
            }
        }
        let (r0, i0) = (re.clone(), im.clone());
        // CPU reference
        let at = |a: &[f64], k: usize, off: isize| a[(k as isize + off) as usize];
        for _ in 0..steps {
            for pass in 0..2 {
                let src = if pass == 0 { im.clone() } else { re.clone() };
                for j in 1..n - 1 {
                    for i in 1..n - 1 {
                        let k = j * n + i;
                        if wall[k] != 0.0 {
                            continue;
                        }
                        let lap = (at(&src, k, -1) + at(&src, k, 1) + at(&src, k, -(n as isize)) + at(&src, k, n as isize) - 4.0 * src[k]) / (dx * dx);
                        if pass == 0 {
                            re[k] += dt * (-0.5 * lap + v[k] * im[k]);
                        } else {
                            im[k] -= dt * (-0.5 * lap + v[k] * re[k]);
                        }
                    }
                }
            }
        }
        if !wave_init(n, n, &r0, &i0, &v, &wall, dx, dt).unwrap() {
            return;
        }
        wave_step(steps).unwrap();
        let (dens, nx, ny, total) = wave_density().unwrap();
        assert_eq!((nx, ny), (n, n));
        let mut worst: f64 = 0.0;
        let mut cpu_total = 0.0;
        for k in 0..n * n {
            if wall[k] != 0.0 {
                assert!(dens[k].is_nan(), "walls are NaN in the density");
            } else {
                let c = re[k] * re[k] + im[k] * im[k];
                cpu_total += c;
                worst = worst.max((dens[k] - c).abs());
            }
        }
        assert!(worst < 1e-4, "GPU and CPU densities differ by {worst}");
        assert!((total - cpu_total * dx * dx).abs() < 1e-3 * total.max(1e-9), "totals {total} vs {}", cpu_total * dx * dx);
    }
}
