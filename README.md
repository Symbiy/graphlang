# GEPACS

**GEPACS** (Graphical Engine for Physical and Computational Simulations) is a Desmos-inspired programming language where graphing is built in. Write real programs (functions, closures, loops, maps, file I/O) and plot from them. Written in Rust.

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
| Styling: colours by name / `#rgb` / `#rrggbb` / `rgb()` / `rgba()` / `hsl()`, line width, opacity, `background(color)` | working, tested |
| Inequality fills: `x < 2, "red", 0.3;` (later fills on top), chained `-1 < x < 1`, `&&` / `||` / `and` / `or` / `not` | working, tested |
| Grids: cartesian, polar, log / semi-log (real log axes), none; hide axes or tick labels per axis | working, tested |
| `text(x, y, s, size, color)` in graph coordinates, `hud(px, py, s, ...)` fixed on screen | working, tested |
| Sliders: `let a = slider(0, 10, 2);` draggable, re-runs the program (in the editor and in exported executables) | working, tested |
| Mouse and keyboard input for programs: `mouse_x()`, `mouse_down()`, `key_down("w")`, `key_pressed("space")`, ... (see **Mouse and keyboard**) | working, tested (also on a real X server) |
| Numeric keypad `*` `+` `-` `/` `.` and digits type in the editor | working |
| `lock_view(true)`: window cannot pan/zoom, the view stays as the program set it | working, tested |
| Plot compiler: pure-math functions compile to bytecode and evaluate in parallel on all cores | working (~33M evals/s on 2 cores vs ~3.4M/s interpreted) |
| Plot kinds: `plot`, `parametric`, `implicit`, `points`, `line` | working |
| SVG and PNG output (`gl run file.gl --svg a.svg --png a.png`) | working |
| `gl build file.gl -o app` standalone executable: bundles the program into a copy of the runtime; running it opens a graph-only window | working |
| GLSL / WGSL transpilers for the fast path (`Program::to_glsl`, `to_wgsl`) | working, tested |
| Interactive window, written from scratch (raw X11 protocol over the socket, zero crates): drag to pan, scroll/+/- to zoom, arrows, `r` reset, `q`/Esc quit, resize, tick labels | working on X11 / XWayland (tested on a real X server) |
| Code editor pane with live preview (`gl edit file.gl`): typing re-runs the program and updates the graph; syntax colours, line numbers, auto-indent, errors and `print` output shown below the code | working |
| Native Wayland backend | not built yet (Ubuntu's Wayland session runs the X11 window through XWayland) |
| GPU (opt-in) through EGL + OpenGL ES 3, loaded at run time with no crates: evaluates fills, implicit and parametric curves, and draws the whole picture (anti-aliased lines, translucent strokes, dots, fills, text); falls back to the CPU | working; confirmed on an RTX 3050 laptop GPU; `gl bench file.gl` times CPU vs GPU |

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
- **GPU.** Opt in with `gpu(true);` in the program, `gl run file.gl --gpu`, `gl edit file.gl --gpu` or `GEPACS_GPU=1` (`gpu(false)` / `--no-gpu` force it off). `gpu_info()` returns the renderer name, or why the GPU is unavailable. What runs there: the per-pixel evaluation of inequality fills, the grid evaluation of implicit curves and the sampling of parametric curves (both 4x denser than on the CPU, so they come out smoother), for any expression the compiler turns into bytecode (no loops, lists or user-function calls); and the **drawing itself**: anti-aliased lines (the same coverage formula as the CPU drawer), translucent strokes (one shape, no darker joints), dots, fills and text all go through OpenGL, and only the finished picture is read back for the window. `gl bench file.gl` prints milliseconds per frame on the CPU and on the GPU. `plot f(x)` curves are still sampled on the CPU (a couple of thousand points: a GPU round trip would cost more than it saves). It needs `libEGL.so.1` and `libGLESv2.so.2` (Mesa or the NVIDIA driver; both are on a normal Ubuntu desktop). The GPU computes in 32-bit floats, the CPU path in 64-bit, so results agree to about 6 digits and a boundary can land a pixel differently. If anything fails (no libraries, no context, a driver that rejects a shader) that job silently uses the CPU and one note is printed to the terminal. 
- **Styling.** Every drawing function takes a style after its data: `plot f, color, width, opacity;` `points(list, color, size, opacity)`, `line(x0,y0,x1,y1, color, width, opacity)`, `parametric(fx, fy, t0, t1, color, width, opacity)`, `implicit(f, color, width, opacity)`. A colour is a name (`"red"`, `"royalblue"`, `"gray"`, ... ), `"#f80"`, `"#ff8800"`, `"#ff880080"` (with alpha), or `rgb(255, 136, 0)`, `rgba(255, 136, 0, 0.5)`, `hsl(30, 1, 0.5)` (hue 0..360, saturation and lightness 0..1). Instead of positional values you can pass a map: `plot sin(x), {color: "red", width: 4, alpha: 0.5};`. Width is in pixels (default 2.2), opacity runs from 0 (invisible) to 1.
- **Inequalities.** A statement that is an inequality in `x` and/or `y` fills the region where it is true: `x < 2;`  `y > x^2, "blue", 0.3;`  `x^2 + y^2 < 9 && y > 0, rgba(0,160,80,0.4);`. After the condition come colour and opacity (0..1, default 1). Chains work: `-1 < x < 1`. Combine conditions with `&&`/`and`, `||`/`or`, `!`/`not`. Fills are painted in the order written, so a later fill covers an earlier one and a translucent fill blends with what is underneath. `plot y < x^2;` and `region(|x, y| x < 2, "red", 0.3);` are the same thing. (A compiled condition is evaluated for every pixel; one that needs loops or lists is sampled in 4x4 blocks.)
- **Background and grid.** `background("black")` (grid, axes and default colours adapt to dark backgrounds). `grid(true | false)`, `grid("polar")` (rings and 15 degree rays), `grid("log")` (both axes logarithmic: decade and minor lines, powers of ten labelled), `grid("logx")`, `grid("logy")`, `grid("cartesian")`, `grid("none")`. On log axes the view must be positive and pan/zoom work in log space. `ticks(false)` hides all tick labels, `ticks("x", false)` or `ticks("y", false)` just one axis, `axes(false)` hides the axis lines and labels.
- **Text.** `text(x, y, "hello", size, color, anchor)` places text at a graph position; `hud(px, py, "...", size, color, anchor)` places it in pixels from the window's top-left (negative values count from the right / bottom, handy with `anchor` `"right"`). `size` is the height in pixels (default 14), `anchor` is `"left"` (default), `"center"` or `"right"`; or pass a map `{size: 20, color: "red", anchor: "center", alpha: 0.5}`. Build strings with `+`, `str()` and `format("{.2}", v)`. The text is ASCII only for now.
- **Polygons.** `polygon([[0,0],[4,0],[0,3]], "crimson", 0.4, 2);` draws a closed polygon: points, colour, fill opacity (default 0.4, `0` = outline only), line width. The interior uses the even-odd rule. The importable module `examples/lib/polygon.gl` (`import "lib/polygon" as poly;`) adds `regular`, `rect`, `star`, `translate`, `scale`, `rotate`, `area`, `perimeter`, `centroid`, `inside` and `draw`; see `examples/polygons.gl`.
- **Heat maps.** `image(rows, x0, y0, x1, y1, [cmap], [lo], [hi], [alpha], [smooth])` draws a grid of numbers (a list of rows, row 0 at the bottom `y0`) as colours over the rectangle. `image_flat(values, nx, x0, y0, x1, y1, ...)` takes one flat list with `nx` values per row. Colour maps: `viridis` (default), `inferno`, `hot`, `gray`, `blues`, `coolwarm`; values go from `lo` to `hi` (default their min and max); `nan` cells are transparent; `smooth` (default true) blends between cells. Heat maps are drawn by the CPU rasteriser even with `gpu(true)`. See `examples/wavefunction.gl`.
- **GPU wave solver.** `wave_init(re, im, V, wall, nx, dx, dt)` hands a 2D wavefunction to the GPU (all grids are flat row-major lists, `nx` values per row; `wall != 0` cells are held fixed, so they act as hard walls, and so does the outermost ring) and returns `true`, or `false` when there is no usable GPU. `wave_step(n)` then advances i dpsi/dt = -1/2 laplacian(psi) + V psi (hbar = m = 1) by `n` leapfrog steps entirely on the GPU (keep `dt` below `2 / (4/dx^2 + max V)`). `wave_image(x0, y0, x1, y1, [cmap], [lo], [hi], [alpha], [smooth])` draws |psi|^2 as a heat map, `wave_norm()` returns the total probability and `wave_get()` returns `[re, im]` as lists. A 200 x 200 grid with 15 steps per frame runs far faster than real time. See `examples/wavefunction.gl`, which falls back to a slow CPU version when `wave_init` returns `false`.
- **Sliders.** `let a = slider(min, max, start, step);` (start defaults to min, step to continuous) defines the variable `a` and draws a slider at the bottom-left of the graph. Dragging it re-runs the program with the new value; the value is remembered while you edit the code. While a `ticker` is running a slider just updates the variable in place (the simulation keeps its state), so use the variable inside `step` for things that should react live; plots drawn outside `step` are only redrawn when there is no ticker. `slider("a", 0, 10)` is the long form. Exported executables get the sliders too.
- **Mouse and keyboard.** A program can read the pointer and the keys, normally inside a `ticker` step. Pointer: `mouse_x()`, `mouse_y()` and `mouse_pos()` give graph coordinates (log axes included), `mouse_pixel()` gives pixels from the graph's top-left corner, `mouse_inside()` says whether the pointer is over the graph. Buttons are `1` / `"left"`, `2` / `"middle"`, `3` / `"right"` (default left): `mouse_down(b)` is true while held, `mouse_pressed(b)` / `mouse_released(b)` are true for exactly one tick after the event (no click is ever missed or counted twice), and `mouse_wheel()` is the number of notches scrolled since the last tick (+ up, - down). Keys are named: `"a"`..`"z"`, `"0"`..`"9"`, punctuation as itself, `"space"`, `"enter"`, `"escape"`, `"tab"`, `"backspace"`, `"delete"`, `"up"` `"down"` `"left"` `"right"`, `"home"`, `"end"`, `"pageup"`, `"pagedown"`, `"shift"`, `"ctrl"`, `"alt"`, `"f1"`..`"f12"` (case-insensitive; `"esc"` and `"return"` also work). `key_down(k)` is true while held, `key_pressed(k)` / `key_released(k)` for one tick, and `keys_down()` lists everything held. Key auto-repeat is filtered out, and everything is released when the window loses focus. Without a ticker, a program that reads input is simply redrawn whenever the mouse or keys change, so `plot y = mouse_x() * x;` follows the pointer. Once a program reads the keyboard the window's own single-key shortcuts (`q`, Space, arrows, `+`/`-`, `r`) are switched off so they cannot fight the program (Esc, F6 and the mouse still work); use `lock_view(true)` as well if dragging and the wheel should not pan and zoom. In `gl edit`, click the graph first: the keyboard goes to the editor until the graph has focus. See `examples/input.gl`.
- **Scope.** There is one global scope for the program; each function call, `if`/`while`/`for` block and module gets its own inner scope. `let x = ...` always creates a new variable in the current scope (shadowing outer ones); `x = ...`, `x += ...` change the nearest existing `x`, so a function can update globals: `fn step(dt) { t += dt; }` changes the global `t`. Loop variables belong to the loop. A module only sees constants (`pi`, `e`, ...) and its own names.
- **Live values.** `print` inside a ticker's `step` shows the current value every frame (the output line under the code in the editor, the terminal otherwise); a `print` at the top level runs once. To show a changing value on the graph use `hud(...)` or `text(...)` inside `step`.
- `2x^2` means `2*(x^2)` (implicit multiplication after a number literal).
- Arithmetic broadcasts over lists, including nested ones: `sqrt([[1,4],[9]])`.
- Random numbers: `random()` in [0, 1), `random(n)` in [0, n), `random(a, b)` in [a, b), `randint(n)` / `randint(a, b)` whole numbers (both ends included), `normal(mean, sd)` (bell curve, defaults 0 and 1), `seed(n)` for repeatable runs (otherwise seeded from the clock). They run in the interpreter, so use them in programs and tickers, not inside a plotted formula.
- `log(x)` is natural log, `log(x, base)` takes a base.
- Plot lambdas capture the *current* numeric value of outer variables at the time `plot` runs.
- Functions that use loops, lists or other non-math features still plot, through the slower interpreter path.

## The editor (`gl edit [file.gl]`)

| Key | Action |
|---|---|
| typing, Enter, Backspace, Delete, Tab, arrows, Home/End, PgUp/PgDn | edit text (Enter auto-indents, `}` dedents) |
| click in the code pane | place cursor; mouse wheel scrolls the code |
| mouse wheel over the editor; drag the scrollbars; horizontal wheel | scroll (the view only jumps back to the cursor when the cursor moves) |
| drag the divider between editor and graph | resize the editor pane (and the graph with it) |
| Ctrl+Z / Ctrl+Y (or Ctrl+Shift+Z) | undo / redo (typing is grouped word by word; 500 steps) |
| Ctrl+C / Ctrl+X / Ctrl+V | copy / cut / paste (system clipboard) |
| click and drag; double-click a word; Shift+arrows/Home/End/PgUp/PgDn; Ctrl+A | select text (typing, Enter, Backspace or Delete replaces/removes it; plain Left/Right collapse it) |
| click in the graph, then drag / scroll / `+` `-` / arrows / `r` | pan, zoom, reset the view |
| Ctrl+Enter or F5 | run the program for real |
| F6 | pause / resume a running simulation (Space does it when the graph has focus) |
| numeric keypad | `*` `+` `-` `/` `.` and digits type like the main keys |
| drag a slider | change its value |
| Ctrl+S | save |
| Ctrl+Q or closing the window | quit (no unsaved-changes prompt yet) |

While you type, the program re-runs in a **safe preview**: `write_file`, `append_file`, `remove_file`, `input` and `exit` are refused and each run has a 1 second limit, so a half-typed `while true {}` cannot freeze the window or touch your files. Ctrl+Enter runs without those limits. If a keystroke breaks the program, the error is shown and the last working graph stays on screen.

Clipboard: Ctrl+C / Ctrl+X / Ctrl+V (also Ctrl+Insert, Shift+Insert, Shift+Delete) work with other applications through the X11 selection protocol. Without a clipboard manager running, text you copied from GEPACS disappears when the GEPACS window closes (an X11 property: the owner serves the text).

Not in the editor yet: undo/redo, find, a prompt for unsaved changes.

## Roadmap

1. More on the GPU: keep the fill masks on the GPU instead of reading them back, and draw sliders and badges there too.
2. Native Wayland backend; editor clipboard (X11 selections) and undo.
3. Tables, regression, undo/redo in the editor, non-ASCII text.

## Testing the window

```sh
xvfb-run -a cargo test --release        # includes a live X server round trip
```
