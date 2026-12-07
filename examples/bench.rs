//! cargo run --release --example bench
use graphlang::{builtins::make_callable, fast::par_map, interp::Interp, scene::Callable};
use std::time::Instant;

fn main() {
    let mut it = Interp::new();
    it.run("let f = |x| sin(x) * cos(2*x) + x^2 / (1 + abs(x)); let slow = |x| len([x]) + sin(x);").unwrap();
    let f = it.globals.get("f").unwrap();
    let slow = it.globals.get("slow").unwrap();
    let n = 10_000_000usize;
    if let Ok(Callable::Fast(p)) = make_callable(&f, 1, "bench") {
        let t = Instant::now();
        let ys = par_map(n, |i| p.eval(&[i as f64 * 1e-6]));
        let dt = t.elapsed().as_secs_f64();
        println!("compiled + parallel: {n} evals in {:.3}s ({:.1} M/s), checksum {:.3}", dt, n as f64 / dt / 1e6, ys.iter().sum::<f64>());
    }
    let m = 300_000usize;
    let t = Instant::now();
    let mut s = 0.0;
    for i in 0..m {
        s += it.call_f64(&slow, &[i as f64 * 1e-6]);
    }
    let dt = t.elapsed().as_secs_f64();
    println!("interpreter fallback: {m} evals in {:.3}s ({:.2} M/s), checksum {:.3}", dt, m as f64 / dt / 1e6, s);
    println!("cores: {}", std::thread::available_parallelism().map(|x| x.get()).unwrap_or(1));
}
