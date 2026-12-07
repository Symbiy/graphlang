# GraphLang

A Desmos-inspired programming language where graphing is built in. Write real programs (functions, closures, loops, maps, file I/O) and plot from them. Written in Rust.

## Status

| Piece | State |
|---|---|
| Language (lexer, parser, interpreter, closures, recursion, maps, strings) | working, tested |
| Lists of lists, no size caps, Desmos-style broadcasting (`[1,2]*2`) | working, tested |
| File handling (`read_file`, `write_file`, `append_file`, `lines`, `exists`, `list_dir`, `remove_file`) | working, tested |
| Modules: `import "file" as name;`, cached, circular imports detected, bundled into exported executables | working, tested |
| Strings: escapes, `+`, indexing, `format`, `find`, `count`, `repeat`, `pad_left/right`, `ord`/`chr`, `split`, `join`, `slice`, ... | working, tested |
| Comments: `` `backtick comments` `` (may span lines), `// line`, `# line` | working, tested |
| Equations: `x^2 = y^x;`, `plot x^2 + y^2 = 25;`, `implicit x = sin(y);`, `plot y = x^2;` | working, tested |
| List plots: `let a = [1,2,3,4]; plot a*x;` draws four curves (compiled, one per element); `plot [x, 2x];` also works | working, tested |
| Simulations: `ticker(step, 60)` calls `step(dt)` every frame; Space/F6 pauses; `gl run f.gl --steps N` fast-forwards for PNG/SVG | working, tested |
| `lock_view(true)`: window cannot pan/zoom, the view stays as the program set it | working, tested |
| Plot compiler: pure-math functions compile to bytecode and evaluate in parallel on all cores | working (~33M evals/s on 2 cores vs ~3.4M/s interpreted) |
| Plot kinds: `plot`, `parametric`, `implicit`, `points`, `line` | working |
| SVG and PNG output (`gl run file.gl --svg a.svg --png a.png`) | working |
| `gl build file.gl -o app` standalone executable: bundles the program into a copy of the runtime; running it opens a graph-only window | working |
| WGSL transpiler for the fast path (`Program::to_wgsl`) | working, tested; not yet wired to a GPU |
| Interactive window, written from scratch (raw X11 protocol over the socket, zero crates): drag to pan, scroll/+/- to zoom, arrows, `r` reset, `q`/Esc quit, resize, tick labels | working on X11 / XWayland (tested on a real X server) |
| Code editor pane with live preview (`gl edit file.gl`): typing re-runs the program and updates the graph; syntax colours, line numbers, auto-indent, errors and `print` output shown below the code | working |
| Native Wayland backend | not built yet (Ubuntu's Wayland session runs the X11 window through XWayland) |
| GPU evaluation | **not built yet** (rendering is CPU, multithreaded) |

## Quick start

```sh
cargo build --release
./target/release/gl edit examples/basic.gl            # editor + live graph
./target/release/gl run examples/basic.gl             # opens the interactive window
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
x^2 = y^x;                                   // a bare equation is an implicit curve too
let k = [1, 2, 3, 4];  plot k*x;             // a list gives one curve per element
points([[1, 2], [3, 4]], "orange");
line(0, 0, 5, 5);
view(-10, 10, -6, 6);  title("demo");  size(1200, 800);  grid(true);

fn fib(n) { if n < 2 { return n; } return fib(n-1) + fib(n-2); }
let table = map(fib, range(20));             // lists of lists, unbounded
write_file("fib.txt", join(table, "\n"));
```

- Types: number, bool, string, list, map, function, nil. Statements end with `;` (optional before `}`).
- Comments: `` `anything between backticks, even across lines` ``, plus `// to end of line` and `# to end of line`.
- Strings: `"a" + 1` concatenates; `s[0]`, `len(s)`; `format("{} is {.2}", name, 3.14159)` (`{}` any value, `{.N}` N decimals, `{{` `}}` literal braces); `find`, `count`, `repeat`, `pad_left(s, n, "0")`, `pad_right`, `ord`, `chr`, `split`, `join`, `slice`, `replace`, `upper`, `lower`, `trim`, `starts_with`, `ends_with`, `chars`.
- Maps: `{name: "x", "k": 1}`; read and write with `m["k"]` or `m.k` (and `m.a.b = 5`).
- Modules: `import "lib/mathx" as m;` runs `lib/mathx.gl` once (paths are relative to the importing file, `.gl` is added if missing) and binds its top-level names as a map: `m.square(3)`. Without `as`, the file name is used (`import "util";` gives `util`). A module sees the constants (`pi`, `e`, ...) and its own names, not yours. Plots made inside a module appear on the graph. `gl build` bundles every imported module into the executable. Imports must be statements (top level, or inside blocks/function bodies).
- `lock_view(true)` freezes the window's viewport (pan, zoom, reset and arrow keys do nothing); `view(xmin, xmax, ymin, ymax)` sets what it shows. In the editor the locked view always snaps to what the program says.
- Equations: any statement `lhs = rhs;` whose left side is not a variable or index is an implicit curve (`lhs - rhs = 0`); so are `plot lhs = rhs;`, `implicit lhs = rhs;` and `|x, y| lhs = rhs`. `plot y = expr;` is an ordinary function plot. A plain `y = 3;` stays an assignment.
- Simulations: `ticker(step, hz)` registers a function that is called `hz` times a second (default 60, max 240) with `dt`, the seconds since the last call (a step taking no parameters is fine too). Everything the step plots (`points`, `plot`, `line`, ...) lasts **one frame**; what the main program drew stays. State lives in ordinary variables, so `x += vx*dt;` works. `stop_ticker()` ends it, `sim_time()` is the simulated time, and an error in the step stops the ticker and is shown. Space (graph focus) or F6 pauses. In the editor the preview step is limited to 250 ms; editing re-runs the program from the start. `gl run sim.gl --png out.png --steps 120 [--dt 0.016]` fast-forwards for a picture. See `examples/bounce.gl` and `examples/wave.gl`.
- Lists in plots: when a plotted expression uses a list of numbers (`a*x`, `a*sin(x) + b`), it expands into one compiled curve per element; several lists must have equal length. Palette colours cycle across the curves.
- `2x^2` means `2*(x^2)` (implicit multiplication after a number literal).
- Arithmetic broadcasts over lists, including nested ones: `sqrt([[1,4],[9]])`.
- `log(x)` is natural log, `log(x, base)` takes a base.
- Plot lambdas capture the *current* numeric value of outer variables at the time `plot` runs.
- Functions that use loops, lists or other non-math features still plot, through the slower interpreter path.

## The editor (`gl edit [file.gl]`)

| Key | Action |
|---|---|
| typing, Enter, Backspace, Delete, Tab, arrows, Home/End, PgUp/PgDn | edit text (Enter auto-indents, `}` dedents) |
| click in the code pane | place cursor; mouse wheel scrolls the code |
| Ctrl+C / Ctrl+X / Ctrl+V | copy / cut / paste (system clipboard) |
| click and drag; double-click a word; Shift+arrows/Home/End/PgUp/PgDn; Ctrl+A | select text (typing, Enter, Backspace or Delete replaces/removes it; plain Left/Right collapse it) |
| click in the graph, then drag / scroll / `+` `-` / arrows / `r` | pan, zoom, reset the view |
| Ctrl+Enter or F5 | run the program for real |
| F6 | pause / resume a running simulation (Space does it when the graph has focus) |
| Ctrl+S | save |
| Ctrl+Q or closing the window | quit (no unsaved-changes prompt yet) |

While you type, the program re-runs in a **safe preview**: `write_file`, `append_file`, `remove_file`, `input` and `exit` are refused and each run has a 1 second limit, so a half-typed `while true {}` cannot freeze the window or touch your files. Ctrl+Enter runs without those limits. If a keystroke breaks the program, the error is shown and the last working graph stays on screen.

Clipboard: Ctrl+C / Ctrl+X / Ctrl+V (also Ctrl+Insert, Shift+Insert, Shift+Delete) work with other applications through the X11 selection protocol. Without a clipboard manager running, text you copied from GraphLang disappears when the GraphLang window closes (an X11 property: the owner serves the text).

Not in the editor yet: undo/redo, find, a prompt for unsaved changes.

## Roadmap

1. GPU path: Vulkan/OpenGL context without external crates is a large job; feed `Program::to_wgsl` into a shader and fall back to the CPU path when no GPU is present.
2. Native Wayland backend; editor clipboard (X11 selections) and undo.
3. Sliders, tables, regression, letters in the built-in font (only digits are drawn on axes today).

## Testing the window

```sh
xvfb-run -a cargo test --release        # includes a live X server round trip
```
