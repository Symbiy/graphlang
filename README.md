# GraphLang

A Desmos-inspired programming language where graphing is built in. Write real programs (functions, closures, loops, maps, file I/O) and plot from them. Written in Rust.

## Status

| Piece | State |
|---|---|
| Language (lexer, parser, interpreter, closures, recursion, maps, strings) | working, tested |
| Lists of lists, no size caps, Desmos-style broadcasting (`[1,2]*2`) | working, tested |
| File handling (`read_file`, `write_file`, `append_file`, `lines`, `exists`, `list_dir`, `remove_file`) | working, tested |
| Plot compiler: pure-math functions compile to bytecode and evaluate in parallel on all cores | working (~33M evals/s on 2 cores vs ~3.4M/s interpreted) |
| Plot kinds: `plot`, `parametric`, `implicit`, `points`, `line` | working |
| SVG and PNG output (`gl run file.gl --svg a.svg --png a.png`) | working |
| `gl build file.gl -o app` standalone executable (bundles the program into a copy of the runtime) | working; opens a window once the GUI backend lands, until then writes the graph to a file |
| WGSL transpiler for the fast path (`Program::to_wgsl`) | working, tested; not yet wired to a GPU |
| Interactive window with pan/zoom, editor pane | **not built yet** (needs `winit` + `wgpu`/`egui`) |
| GPU evaluation (`wgpu` compute/fragment shaders) | **not built yet** |

## Quick start

```sh
cargo build --release
./target/release/gl run examples/basic.gl --png out.png
./target/release/gl build examples/basic.gl -o mygraph   # standalone executable
./target/release/gl repl
cargo test --release
cargo run --release --example bench
```

## The language

```
let a = 2;
plot a*sin(x), "red";                       // `plot expr` graphs y = expr(x); optional color name or "#rrggbb"
plot(|x| x^2 / 10);                          // lambdas: |args| expr
parametric(|t| cos(t), |t| sin(t), 0, 2*pi);
implicit(|x, y| x^2 + y^2 - 4);              // curve where f(x, y) = 0
points([[1, 2], [3, 4]], "orange");
line(0, 0, 5, 5);
view(-10, 10, -6, 6);  title("demo");  size(1200, 800);  grid(true);

fn fib(n) { if n < 2 { return n; } return fib(n-1) + fib(n-2); }
let table = map(fib, range(20));             // lists of lists, unbounded
write_file("fib.txt", join(table, "\n"));
```

- Types: number, bool, string, list, map, function, nil. Statements end with `;` (optional before `}`).
- `2x^2` means `2*(x^2)` (implicit multiplication after a number literal).
- Arithmetic broadcasts over lists, including nested ones: `sqrt([[1,4],[9]])`.
- `log(x)` is natural log, `log(x, base)` takes a base.
- Plot lambdas capture the *current* numeric value of outer variables at the time `plot` runs.
- Functions that use loops, lists or other non-math features still plot, through the slower interpreter path.

## Roadmap

1. Window frontend (`winit` + `wgpu`): pan/zoom re-tessellates with `render::tessellate`; a code pane beside the graph.
2. GPU path: feed `Program::to_wgsl` into a compute/fragment shader; fall back to the CPU path when no GPU is present.
3. Packed executables show only the graph window (the packer and app-mode entry point already exist).
4. Sliders, tables, regression, text labels in PNG output.
