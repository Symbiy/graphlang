use graphlang::{interp::Interp, pack, render};
use std::io::{BufRead, Write};
use std::path::PathBuf;

const HELP: &str = "GraphLang - a graphing programming language

USAGE:
  gl run <file.gl> [--svg out.svg] [--png out.png] [--size WxH] [--no-window]
  gl edit [file.gl]                  editor + live graph window (Ctrl+Enter run, Ctrl+S save, Ctrl+Q quit)
  gl build <file.gl> -o <output>     make a standalone executable
  gl bench <file.gl> [--frames N]    time CPU vs GPU frames
  gl repl                            interactive prompt
  gl --help";

type Rerun<'a> = &'a dyn Fn(&std::collections::HashMap<String, f64>) -> Result<Interp, String>;

fn finish(it: &mut Interp, svg: Option<PathBuf>, png: Option<PathBuf>, default_stem: &str, allow_window: bool, rerun: Option<Rerun>) -> Result<(), String> {
    if it.scene.items.is_empty() && it.ticker.is_none() {
        return Ok(());
    }
    let (mut svg, png) = (svg, png);
    if svg.is_none() && png.is_none() {
        #[cfg(unix)]
        if allow_window && graphlang::x11::Window::display_available() {
            match graphlang::gui::run(it, rerun) {
                Ok(()) => return Ok(()),
                Err(e) => eprintln!("note: could not open a window ({e}); writing the graph to a file instead"),
            }
        } else {
            eprintln!("note: no window available (is DISPLAY set?); writing the graph to a file instead");
        }
        svg = Some(PathBuf::from(format!("{default_stem}.svg")));
    }
    if let Some(p) = svg {
        std::fs::write(&p, render::render_svg(it)).map_err(|e| e.to_string())?;
        eprintln!("wrote {}", p.display());
    }
    if let Some(p) = png {
        std::fs::write(&p, render::render_png(it)).map_err(|e| e.to_string())?;
        eprintln!("wrote {}", p.display());
    }
    if let Some(e) = it.callback_err.take() {
        eprintln!("warning: error while plotting: {e}");
    }
    Ok(())
}

fn real_main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // GPU evaluation is opt-in: --gpu / GRAPHLANG_GPU=1 here, or gpu(true) in the program
    let env_on = matches!(std::env::var("GRAPHLANG_GPU").as_deref(), Ok("1" | "true" | "on" | "yes"));
    graphlang::gpu::set_global((env_on || args.iter().any(|a| a == "--gpu")) && !args.iter().any(|a| a == "--no-gpu"));

    // App mode: this executable carries its own program.
    if let Some(bundle) = pack::embedded() {
        let (main_src, files) = (bundle.main, bundle.files);
        let make = |vals: &std::collections::HashMap<String, f64>| -> Result<Interp, String> {
            let mut it = Interp::new();
            it.virtual_files = files.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            it.slider_values = vals.clone();
            it.run(&main_src)?;
            Ok(it)
        };
        let mut it = make(&Default::default())?;
        let stem = std::env::current_exe().ok().and_then(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned())).unwrap_or("graph".into());
        return finish(&mut it, None, None, &stem, true, Some(&make));
    }

    let opt = |flag: &str| args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).cloned();
    match args.first().map(|s| s.as_str()) {
        Some("run") => {
            let file = args.get(1).ok_or("usage: gl run <file.gl>")?;
            let src = std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
            let size = match opt("--size") {
                Some(sz) => {
                    let (w, h) = sz.split_once('x').ok_or("--size expects WxH")?;
                    Some((w.parse::<u32>().map_err(|_| "bad width")?, h.parse::<u32>().map_err(|_| "bad height")?))
                }
                None => None,
            };
            let base = std::path::Path::new(file).parent().map(PathBuf::from).unwrap_or_default();
            let make = |vals: &std::collections::HashMap<String, f64>| -> Result<Interp, String> {
                let mut it = Interp::new();
                if let Some((w, h)) = size {
                    it.scene.width = w;
                    it.scene.height = h;
                }
                it.base_dir = base.clone();
                it.slider_values = vals.clone();
                it.run(&src)?;
                Ok(it)
            };
            let mut it = make(&Default::default())?;
            if let Some(n) = opt("--steps") {
                // fast-forward a simulation before showing/exporting it
                let n: usize = n.parse().map_err(|_| "--steps expects a whole number")?;
                let dt = match opt("--dt") {
                    Some(d) => d.parse::<f64>().map_err(|_| "--dt expects seconds, e.g. 0.016")?,
                    None => 1.0 / it.ticker.as_ref().map(|t| t.1).unwrap_or(60.0),
                };
                for _ in 0..n {
                    it.tick(dt)?;
                }
            }
            let stem = std::path::Path::new(file).with_extension("");
            finish(&mut it, opt("--svg").map(Into::into), opt("--png").map(Into::into), &stem.to_string_lossy(), !args.iter().any(|a| a == "--no-window"), Some(&make))
        }
        Some("bench") => {
            // gl bench file.gl [--frames N]: time full frames (sample + draw) on the CPU and on the GPU
            let file = args.get(1).ok_or("usage: gl bench <file.gl> [--frames N]")?;
            let src = std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
            let frames: usize = opt("--frames").and_then(|n| n.parse().ok()).unwrap_or(20);
            let mut it = Interp::new();
            it.base_dir = std::path::Path::new(file).parent().map(PathBuf::from).unwrap_or_default();
            it.run(&src)?;
            let (w, h) = (it.scene.width, it.scene.height);
            let view = render::default_view(&it.scene);
            println!("{file}: {} items, {w}x{h}, {frames} frames", it.scene.items.len());
            println!("GPU: {}", graphlang::gpu::info());
            let mut cpu_ms = 0.0;
            for gpu in [false, true] {
                it.scene.gpu = Some(gpu);
                let _ = render::draw_canvas(&mut it, view, w, h); // warm-up (shader compile, context)
                let t = std::time::Instant::now();
                for _ in 0..frames {
                    let _ = render::draw_canvas(&mut it, view, w, h);
                }
                let ms = t.elapsed().as_secs_f64() * 1000.0 / frames as f64;
                println!("{:>4}: {ms:8.2} ms/frame  ({:.0} fps)", if gpu { "GPU" } else { "CPU" }, 1000.0 / ms);
                if gpu {
                    println!("speed-up: {:.2}x", cpu_ms / ms);
                } else {
                    cpu_ms = ms;
                }
            }
            Ok(())
        }
        Some("build") => {
            let file = args.get(1).ok_or("usage: gl build <file.gl> -o <output>")?;
            let out = opt("-o").ok_or("missing -o <output>")?;
            let src = std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
            graphlang::parser::parse(&src)?; // fail early on syntax errors
            let files = pack::collect_modules(std::path::Path::new(file), &src)?;
            let n = files.len();
            pack::build(&src, files, std::path::Path::new(&out)).map_err(|e| e.to_string())?;
            eprintln!("built {out} (bundled {n} imported module{})", if n == 1 { "" } else { "s" });
            Ok(())
        }
        Some("edit") => {
            #[cfg(unix)]
            {
                let path = args.get(1).map(PathBuf::from);
                let text = match &path {
                    Some(p) if p.exists() => std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?,
                    _ => "title(\"My graph\");\nplot sin(x), \"red\";\n".to_string(),
                };
                if !graphlang::x11::Window::display_available() {
                    return Err("gl edit needs a display (DISPLAY is not set)".into());
                }
                return graphlang::gui::run_editor(path, text);
            }
            #[cfg(not(unix))]
            Err("gl edit is only available on Linux/Unix".into())
        }
        Some("repl") => {
            let mut it = Interp::new();
            let stdin = std::io::stdin();
            loop {
                print!(">> ");
                std::io::stdout().flush().ok();
                let mut line = String::new();
                if stdin.lock().read_line(&mut line).map_err(|e| e.to_string())? == 0 {
                    return Ok(());
                }
                match it.run_repl(&line) {
                    Ok(Some(v)) if !matches!(v, graphlang::interp::Value::Nil) => println!("{}", v.repr()),
                    Ok(_) => {}
                    Err(e) => eprintln!("error: {e}"),
                }
            }
        }
        _ => {
            println!("{HELP}");
            Ok(())
        }
    }
}

fn main() {
    // Deep recursion in user programs needs a big stack.
    let h = std::thread::Builder::new().stack_size(512 * 1024 * 1024).spawn(real_main).unwrap();
    match h.join() {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
        Err(_) => std::process::exit(101),
    }
}
