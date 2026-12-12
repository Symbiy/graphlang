use crate::ast::{Expr, Stmt};
use crate::fast::{self, Lookup, Op, Program, F1S, F2S};
use crate::interp::{bcast, key_of, norm_index, to_f, values_eq, Interp, Res, Value};
use crate::scene::{Callable, Color, Item, View, Anchor, GridKind, SliderDef, Style};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

const OTHERS: &[&str] = &[
    "print", "len", "push", "pop", "insert", "remove", "range", "map", "filter", "reduce", "sum", "prod",
    "sort", "reverse", "slice", "contains", "join", "zip", "linspace", "concat", "fill", "keys",
    "values", "has", "str", "num", "split", "trim", "upper", "lower", "replace", "starts_with",
    "ends_with", "chars", "read_file", "write_file", "append_file", "exists", "lines", "list_dir",
    "remove_file", "input", "time", "random", "randint", "normal", "seed", "exit", "type", "assert", "min", "max", "log", "plot",
    "wave_init", "wave_step", "wave_get", "wave_image", "wave_norm", "points", "polygon", "image", "image_flat", "line", "parametric", "implicit", "view", "title", "size", "grid", "lock_view", "rgb", "rgba", "hsl", "text", "hud", "region", "background", "gpu", "gpu_info", "ticks", "axes", "slider", "ticker", "stop_ticker", "sim_time",
    "mouse_x", "mouse_y", "mouse_pos", "mouse_pixel", "mouse_inside", "mouse_down", "mouse_pressed", "mouse_released", "mouse_wheel", "key_down", "key_pressed", "key_released", "keys_down",
    "format", "find", "count", "repeat", "pad_left", "pad_right", "ord", "chr",
];

pub fn find(name: &str) -> Option<&'static str> {
    if let Some(i) = fast::f1_index(name) {
        return Some(F1S[i].0);
    }
    if let Some(i) = fast::f2_index(name) {
        return Some(F2S[i].0);
    }
    OTHERS.iter().find(|n| **n == name).copied()
}

pub fn range_params(a: &[f64]) -> Res<(f64, f64, f64)> {
    let (s, e, st) = match a.len() {
        1 => (0.0, a[0], 1.0),
        2 => (a[0], a[1], 1.0),
        3 => (a[0], a[1], a[2]),
        _ => return Err("range expects 1 to 3 arguments".into()),
    };
    if st == 0.0 || !st.is_finite() {
        return Err("range step must be non-zero".into());
    }
    Ok((s, if st > 0.0 { e } else { e }, st))
}

/// Next uniform number in [0, 1) from the interpreter's xorshift generator.
fn next_unit(it: &mut Interp) -> f64 {
    let mut x = it.rng;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    it.rng = x;
    (x >> 11) as f64 / (1u64 << 53) as f64
}

fn arity(a: &[Value], min: usize, max: usize, name: &str) -> Res<()> {
    if a.len() < min || a.len() > max {
        let exp = if min == max { format!("{min}") } else { format!("{min}-{max}") };
        return Err(format!("{name} expects {exp} argument(s), got {}", a.len()));
    }
    Ok(())
}

fn num(a: &[Value], i: usize, name: &str) -> Res<f64> {
    match a.get(i) {
        Some(v) => to_f(v).map_err(|e| format!("{name}: argument {}: {e}", i + 1)),
        None => Err(format!("{name}: missing argument {}", i + 1)),
    }
}

fn string(a: &[Value], i: usize, name: &str) -> Res<String> {
    match a.get(i) {
        Some(Value::Str(s)) => Ok(s.to_string()),
        Some(v) => Err(format!("{name}: argument {} must be a string, got {}", i + 1, v.type_name())),
        None => Err(format!("{name}: missing argument {}", i + 1)),
    }
}

fn list(a: &[Value], i: usize, name: &str) -> Res<Rc<RefCell<Vec<Value>>>> {
    match a.get(i) {
        Some(Value::List(l)) => Ok(l.clone()),
        Some(v) => Err(format!("{name}: argument {} must be a list, got {}", i + 1, v.type_name())),
        None => Err(format!("{name}: missing argument {}", i + 1)),
    }
}

fn map_unary(v: &Value, f: fast::F1) -> Res<Value> {
    match v {
        Value::List(l) => {
            let r: Res<Vec<Value>> = l.borrow().iter().map(|x| map_unary(x, f)).collect();
            Ok(Value::list(r?))
        }
        other => Ok(Value::Num(f(to_f(other)?))),
    }
}

fn flatten_nums(a: &[Value], out: &mut Vec<f64>) -> Res<()> {
    for v in a {
        match v {
            Value::List(l) => flatten_nums(&l.borrow(), out)?,
            other => out.push(to_f(other)?),
        }
    }
    Ok(())
}

fn set_color(st: &mut Style, v: &Value, name: &str) -> Res<()> {
    match v {
        Value::Nil => Ok(()),
        Value::Str(s) => {
            let (c, al) = Color::parse_alpha(s).ok_or(format!("{name}: unknown color '{s}'"))?;
            st.color = Some(c);
            if let Some(al) = al {
                st.alpha = al;
            }
            Ok(())
        }
        other => Err(format!("{name}: color must be a string or rgb(...), got {}", other.type_name())),
    }
}

/// Style arguments starting at `a[i]`: a colour (name, "#rrggbb", rgb(..), rgba(..)) or a map
/// `{color, width, alpha}`, then positionally `width, alpha` for lines (`fill`: just `alpha`).
fn style_args(a: &[Value], i: usize, name: &str, fill: bool) -> Res<Style> {
    let mut st = Style::default();
    match a.get(i) {
        Some(Value::Map(m)) => {
            for (k, v) in m.borrow().iter() {
                match k.as_str() {
                    "color" | "colour" => set_color(&mut st, v, name)?,
                    "width" | "size" | "thickness" => st.width = Some(to_f(v).map_err(|e| format!("{name}: width: {e}"))?),
                    "alpha" | "opacity" => st.alpha = to_f(v).map_err(|e| format!("{name}: alpha: {e}"))?.clamp(0.0, 1.0),
                    other => return Err(format!("{name}: unknown style key '{other}' (use color, width, alpha)")),
                }
            }
        }
        Some(v) => set_color(&mut st, v, name)?,
        None => {}
    }
    let (wi, ai) = if fill { (usize::MAX, i + 1) } else { (i + 1, i + 2) };
    if let Some(v) = a.get(wi).filter(|v| !matches!(v, Value::Nil)) {
        st.width = Some(to_f(v).map_err(|e| format!("{name}: width: {e}"))?);
    }
    if let Some(v) = a.get(ai).filter(|v| !matches!(v, Value::Nil)) {
        st.alpha = to_f(v).map_err(|e| format!("{name}: alpha: {e}"))?.clamp(0.0, 1.0);
    }
    if matches!(st.width, Some(w) if !(w > 0.0)) {
        return Err(format!("{name}: width must be positive"));
    }
    Ok(st)
}

/// text(x, y, s, [size | {size,color,alpha,anchor}], [color], [anchor]) and the screen-fixed hud(...)
fn text_item(it: &mut Interp, a: &[Value], name: &str, screen: bool) -> Res<()> {
    arity(a, 3, 6, name)?;
    let (x, y) = (num(a, 0, name)?, num(a, 1, name)?);
    let s = a[2].display();
    let mut size = 14.0;
    let mut st = Style::default();
    let mut anchor = Anchor::Left;
    let parse_anchor = |v: &Value| -> Res<Anchor> {
        match v {
            Value::Str(t) if &**t == "left" => Ok(Anchor::Left),
            Value::Str(t) if &**t == "center" || &**t == "middle" => Ok(Anchor::Center),
            Value::Str(t) if &**t == "right" => Ok(Anchor::Right),
            _ => Err(format!("{name}: anchor must be \"left\", \"center\" or \"right\"")),
        }
    };
    match a.get(3) {
        Some(Value::Map(m)) => {
            for (k, v) in m.borrow().iter() {
                match k.as_str() {
                    "size" | "font_size" => size = to_f(v).map_err(|e| format!("{name}: size: {e}"))?,
                    "color" | "colour" => set_color(&mut st, v, name)?,
                    "alpha" | "opacity" => st.alpha = to_f(v).map_err(|e| format!("{name}: alpha: {e}"))?.clamp(0.0, 1.0),
                    "anchor" | "align" => anchor = parse_anchor(v)?,
                    other => return Err(format!("{name}: unknown key '{other}' (use size, color, alpha, anchor)")),
                }
            }
        }
        Some(Value::Nil) | None => {}
        Some(v) => size = to_f(v).map_err(|e| format!("{name}: size: {e}"))?,
    }
    if let Some(v) = a.get(4) {
        set_color(&mut st, v, name)?;
    }
    if let Some(v) = a.get(5) {
        anchor = parse_anchor(v)?;
    }
    if !(size > 0.0 && size <= 2000.0) {
        return Err(format!("{name}: size must be between 0 and 2000"));
    }
    it.scene.items.push(Item::Text { x, y, s, size, color: st.color, alpha: st.alpha, anchor, screen });
    Ok(())
}

fn hsl_to_color(h: f64, s: f64, l: f64) -> Color {
    let (s, l) = (s.clamp(0.0, 1.0), l.clamp(0.0, 1.0));
    let h = h.rem_euclid(360.0) / 60.0;
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let (r, g, b) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    let q = |v: f64| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    Color(q(r), q(g), q(b))
}

fn env_lookup(env: &crate::interp::EnvRef, n: &str) -> Lookup {
    match env.get(n) {
        Some(Value::Num(v)) => Lookup::Num(v),
        Some(Value::Bool(b)) => Lookup::Num(b as u8 as f64),
        Some(_) => Lookup::Other,
        None => Lookup::Missing,
    }
}

fn free_vars(e: &Expr, out: &mut Vec<String>) {
    match e {
        Expr::Var(n) => out.push(n.clone()),
        Expr::Unary(_, x) => free_vars(x, out),
        Expr::Binary(_, a, b) | Expr::Index(a, b) => {
            free_vars(a, out);
            free_vars(b, out);
        }
        Expr::Call(f, args) => {
            if !matches!(&**f, Expr::Var(_)) {
                free_vars(f, out);
            }
            for a in args {
                free_vars(a, out);
            }
        }
        Expr::List(v) => v.iter().for_each(|x| free_vars(x, out)),
        _ => {}
    }
}

fn flat_nums(items: &[Value]) -> Option<Vec<f64>> {
    items.iter().map(|v| if let Value::Num(n) = v { Some(*n) } else { None }).collect()
}

/// Like `make_callable`, but a function of x that mentions a list of numbers (`|x| a*x` with
/// `a = [1,2,3]`) expands into one fast curve per list element, like Desmos. Anything the fast
/// compiler cannot handle falls back to a single interpreted callable that may return a list
/// (which is then drawn as several curves).
pub fn make_callables(v: &Value, nvars: usize, what: &str) -> Res<Vec<Callable>> {
    if let (1, Value::Func(c)) = (nvars, v) {
        if let (1, [Stmt::Return(Some(e))]) = (c.def.params.len(), &c.def.body[..]) {
            let mut names = Vec::new();
            free_vars(e, &mut names);
            names.retain(|n| *n != c.def.params[0]);
            names.sort();
            names.dedup();
            let lists: Vec<(String, Vec<f64>)> = names
                .into_iter()
                .filter_map(|n| match c.env.get(&n) {
                    Some(Value::List(l)) => flat_nums(&l.borrow()).map(|nums| (n, nums)),
                    _ => None,
                })
                .collect();
            if !lists.is_empty() {
                let len = lists[0].1.len();
                if lists.iter().any(|(_, v)| v.len() != len) {
                    return Err(format!("{what}: the lists used in the expression have different lengths"));
                }
                let params: Vec<&str> = c.def.params.iter().map(|s| s.as_str()).collect();
                let mut out = Vec::new();
                let mut ok = true;
                for k in 0..len {
                    let look = |n: &str| match lists.iter().find(|(m, _)| m == n) {
                        Some((_, vals)) => Lookup::Num(vals[k]),
                        None => env_lookup(&c.env, n),
                    };
                    match fast::compile(e, &params, &look) {
                        Some(p) => out.push(Callable::Fast(p)),
                        None => {
                            ok = false;
                            break;
                        }
                    }
                }
                if ok {
                    return Ok(out);
                }
            }
        }
    }
    Ok(vec![make_callable(v, nvars, what)?])
}

pub fn make_callable(v: &Value, nvars: usize, what: &str) -> Res<Callable> {
    match v {
        Value::Func(c) => {
            if c.def.params.len() != nvars {
                return Err(format!(
                    "{what}: function must take {nvars} parameter(s), but takes {}",
                    c.def.params.len()
                ));
            }
            if let [Stmt::Return(Some(e))] = &c.def.body[..] {
                let params: Vec<&str> = c.def.params.iter().map(|s| s.as_str()).collect();
                let env = c.env.clone();
                let look = move |n: &str| env_lookup(&env, n);
                if let Some(p) = fast::compile(e, &params, &look) {
                    return Ok(Callable::Fast(p));
                }
            }
            Ok(Callable::Slow(v.clone()))
        }
        Value::Builtin(n) if nvars == 1 => match fast::f1_index(n) {
            Some(i) => Ok(Callable::Fast(Program { ops: vec![Op::Var(0), Op::F1(i)], nvars: 1, depth: 1 })),
            None => Err(format!("{what}: '{n}' cannot be plotted")),
        },
        _ => Err(format!("{what}: expected a function, got {}", v.type_name())),
    }
}

fn pairs(v: &Value, name: &str) -> Res<Vec<(f64, f64)>> {
    let Value::List(l) = v else { return Err(format!("{name}: expected a list of [x, y] pairs")) };
    let mut out = Vec::new();
    for p in l.borrow().iter() {
        match p {
            Value::List(xy) if xy.borrow().len() == 2 => {
                let xy = xy.borrow();
                out.push((to_f(&xy[0])?, to_f(&xy[1])?));
            }
            _ => return Err(format!("{name}: every point must be a [x, y] list")),
        }
    }
    Ok(out)
}

fn sort_key_cmp(a: &Value, b: &Value) -> Res<std::cmp::Ordering> {
    match (a, b) {
        (Value::Num(x), Value::Num(y)) => Ok(x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal)),
        (Value::Str(x), Value::Str(y)) => Ok(x.cmp(y)),
        _ => Err("sort: values must be all numbers or all strings".into()),
    }
}

fn format_impl(fmt: &str, args: &[Value]) -> Res<String> {
    let chars: Vec<char> = fmt.chars().collect();
    let (mut out, mut i, mut argi) = (String::new(), 0, 0);
    while i < chars.len() {
        match chars[i] {
            '{' => {
                if chars.get(i + 1) == Some(&'{') {
                    out.push('{');
                    i += 2;
                    continue;
                }
                let close = chars[i..].iter().position(|c| *c == '}').ok_or("format: unmatched '{'")? + i;
                let spec: String = chars[i + 1..close].iter().collect();
                let arg = args.get(argi).ok_or("format: not enough arguments for the placeholders")?;
                argi += 1;
                if spec.is_empty() {
                    out += &arg.display();
                } else if let Some(d) = spec.strip_prefix('.') {
                    let n: usize = d.parse().map_err(|_| format!("format: bad precision '{{{spec}}}'"))?;
                    out += &format!("{:.*}", n, to_f(arg)?);
                } else {
                    return Err(format!("format: unknown placeholder '{{{spec}}}' (use {{}} or {{.N}})"));
                }
                i = close + 1;
            }
            '}' => {
                if chars.get(i + 1) == Some(&'}') {
                    out.push('}');
                    i += 2;
                } else {
                    return Err("format: unmatched '}' (write }} for a literal brace)".into());
                }
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    if argi != args.len() {
        return Err("format: more arguments than placeholders".into());
    }
    Ok(out)
}

fn pad(a: &[Value], name: &str, left: bool) -> Res<Value> {
    let s = string(a, 0, name)?;
    let n = num(a, 1, name)? as usize;
    let fill = if a.len() > 2 { string(a, 2, name)? } else { " ".to_string() };
    let fc = fill.chars().next().ok_or(format!("{name}: fill must not be empty"))?;
    let len = s.chars().count();
    let padding: String = std::iter::repeat(fc).take(n.saturating_sub(len)).collect();
    Ok(Value::str(if left { format!("{padding}{s}") } else { format!("{s}{padding}") }))
}

/// Mouse button argument: 1/2/3 or "left"/"middle"/"right" (default: left).
fn mouse_button(v: Option<&Value>, name: &str) -> Res<u8> {
    match v {
        None => Ok(1),
        Some(Value::Str(t)) => match t.to_lowercase().as_str() {
            "left" => Ok(1),
            "middle" => Ok(2),
            "right" => Ok(3),
            _ => Err(format!("{name}: unknown button '{t}' (use 1/2/3 or \"left\", \"middle\", \"right\")")),
        },
        Some(v) => match to_f(v) {
            Ok(n) if n == 1.0 || n == 2.0 || n == 3.0 => Ok(n as u8),
            _ => Err(format!("{name}: button must be 1 (left), 2 (middle) or 3 (right)")),
        },
    }
}

fn side_effect(it: &Interp, name: &str) -> Res<()> {
    if it.allow_side_effects {
        Ok(())
    } else {
        Err(format!("{name} is disabled in the live preview: press Ctrl+Enter to run the program for real"))
    }
}

pub fn call(it: &mut Interp, name: &'static str, a: Vec<Value>) -> Res<Value> {
    use Value::*;
    if matches!(name, "write_file" | "append_file" | "remove_file" | "input" | "exit") {
        side_effect(it, name)?;
    }
    match name {
        "print" => {
            let s: Vec<String> = a.iter().map(|v| v.display()).collect();
            it.out(&s.join(" "));
            Ok(Nil)
        }
        "len" => {
            arity(&a, 1, 1, name)?;
            match &a[0] {
                List(l) => Ok(Num(l.borrow().len() as f64)),
                Str(s) => Ok(Num(s.chars().count() as f64)),
                Map(m) => Ok(Num(m.borrow().len() as f64)),
                v => Err(format!("len: cannot take length of a {}", v.type_name())),
            }
        }
        "push" => {
            arity(&a, 2, 2, name)?;
            list(&a, 0, name)?.borrow_mut().push(a[1].clone());
            Ok(Nil)
        }
        "pop" => {
            arity(&a, 1, 1, name)?;
            list(&a, 0, name)?.borrow_mut().pop().ok_or("pop: list is empty".into())
        }
        "insert" => {
            arity(&a, 3, 3, name)?;
            let l = list(&a, 0, name)?;
            let n = l.borrow().len();
            let i = num(&a, 1, name)? as i64;
            let i = if i < 0 { i + n as i64 } else { i };
            if i < 0 || i as usize > n {
                return Err("insert: index out of range".into());
            }
            l.borrow_mut().insert(i as usize, a[2].clone());
            Ok(Nil)
        }
        "remove" => {
            arity(&a, 2, 2, name)?;
            match &a[0] {
                List(l) => {
                    let k = norm_index(&a[1], l.borrow().len())?;
                    Ok(l.borrow_mut().remove(k))
                }
                Map(m) => Ok(m.borrow_mut().remove(&key_of(&a[1])?).unwrap_or(Nil)),
                v => Err(format!("remove: cannot remove from a {}", v.type_name())),
            }
        }
        "range" => {
            let nums: Res<Vec<f64>> = a.iter().map(to_f).collect();
            let (s, e, st) = range_params(&nums?)?;
            let n = ((e - s) / st).ceil().max(0.0) as usize;
            Ok(Value::list((0..n).map(|k| Num(s + k as f64 * st)).collect()))
        }
        "map" => {
            arity(&a, 2, 2, name)?;
            let items = list(&a, 1, name)?.borrow().clone();
            let mut out = Vec::with_capacity(items.len());
            for v in items {
                out.push(it.call_value(&a[0], vec![v])?);
            }
            Ok(Value::list(out))
        }
        "filter" => {
            arity(&a, 2, 2, name)?;
            let items = list(&a, 1, name)?.borrow().clone();
            let mut out = Vec::new();
            for v in items {
                if it.call_value(&a[0], vec![v.clone()])?.truthy() {
                    out.push(v);
                }
            }
            Ok(Value::list(out))
        }
        "reduce" => {
            arity(&a, 2, 3, name)?;
            let items = list(&a, 1, name)?.borrow().clone();
            let mut iter = items.into_iter();
            let mut acc = match a.get(2) {
                Some(v) => v.clone(),
                None => iter.next().ok_or("reduce: empty list needs an initial value")?,
            };
            for v in iter {
                acc = it.call_value(&a[0], vec![acc, v])?;
            }
            Ok(acc)
        }
        "sum" | "prod" => {
            let mut v = Vec::new();
            flatten_nums(&a, &mut v)?;
            Ok(Num(if name == "sum" { v.iter().sum() } else { v.iter().product() }))
        }
        "min" | "max" => {
            let mut v = Vec::new();
            flatten_nums(&a, &mut v)?;
            if v.is_empty() {
                return Err(format!("{name}: no values"));
            }
            let f: fn(f64, f64) -> f64 = if name == "min" { f64::min } else { f64::max };
            Ok(Num(v.iter().copied().fold(v[0], f)))
        }
        "log" => {
            arity(&a, 1, 2, name)?;
            if a.len() == 1 {
                map_unary(&a[0], f64::ln)
            } else {
                bcast(&a[0], &a[1], &|x, b| x.ln() / b.ln())
            }
        }
        "sort" => {
            arity(&a, 1, 2, name)?;
            let items = list(&a, 0, name)?.borrow().clone();
            let keys: Vec<Value> = match a.get(1) {
                Some(f) => {
                    let mut ks = Vec::new();
                    for v in &items {
                        ks.push(it.call_value(f, vec![v.clone()])?);
                    }
                    ks
                }
                None => items.clone(),
            };
            let mut idx: Vec<usize> = (0..items.len()).collect();
            let mut err = None;
            idx.sort_by(|&x, &y| match sort_key_cmp(&keys[x], &keys[y]) {
                Ok(o) => o,
                Err(e) => {
                    err = Some(e);
                    std::cmp::Ordering::Equal
                }
            });
            if let Some(e) = err {
                return Err(e);
            }
            Ok(Value::list(idx.into_iter().map(|i| items[i].clone()).collect()))
        }
        "reverse" => {
            arity(&a, 1, 1, name)?;
            match &a[0] {
                List(l) => Ok(Value::list(l.borrow().iter().rev().cloned().collect())),
                Str(s) => Ok(Value::str(s.chars().rev().collect::<String>())),
                v => Err(format!("reverse: cannot reverse a {}", v.type_name())),
            }
        }
        "slice" => {
            arity(&a, 2, 3, name)?;
            let len = match &a[0] {
                List(l) => l.borrow().len(),
                Str(s) => s.chars().count(),
                v => return Err(format!("slice: cannot slice a {}", v.type_name())),
            } as i64;
            let fix = |x: f64| -> usize {
                let i = x as i64;
                (if i < 0 { i + len } else { i }).clamp(0, len) as usize
            };
            let s = fix(num(&a, 1, name)?);
            let e = if a.len() == 3 { fix(num(&a, 2, name)?) } else { len as usize };
            let e = e.max(s);
            match &a[0] {
                List(l) => Ok(Value::list(l.borrow()[s..e].to_vec())),
                Str(st) => Ok(Value::str(st.chars().skip(s).take(e - s).collect::<String>())),
                _ => unreachable!(),
            }
        }
        "contains" => {
            arity(&a, 2, 2, name)?;
            match &a[0] {
                List(l) => Ok(Bool(l.borrow().iter().any(|v| values_eq(v, &a[1])))),
                Str(s) => Ok(Bool(s.contains(&string(&a, 1, name)?))),
                Map(m) => Ok(Bool(m.borrow().contains_key(&key_of(&a[1])?))),
                v => Err(format!("contains: cannot search a {}", v.type_name())),
            }
        }
        "join" => {
            arity(&a, 1, 2, name)?;
            let sep = if a.len() == 2 { string(&a, 1, name)? } else { String::new() };
            let parts: Vec<String> = list(&a, 0, name)?.borrow().iter().map(|v| v.display()).collect();
            Ok(Value::str(parts.join(&sep)))
        }
        "zip" => {
            arity(&a, 2, 2, name)?;
            let (x, y) = (list(&a, 0, name)?, list(&a, 1, name)?);
            let r = x.borrow().iter().zip(y.borrow().iter()).map(|(p, q)| Value::list(vec![p.clone(), q.clone()])).collect();
            Ok(Value::list(r))
        }
        "linspace" => {
            arity(&a, 3, 3, name)?;
            let (s, e, n) = (num(&a, 0, name)?, num(&a, 1, name)?, num(&a, 2, name)? as usize);
            Ok(Value::list(
                (0..n).map(|i| Num(if n == 1 { s } else { s + (e - s) * i as f64 / (n - 1) as f64 })).collect(),
            ))
        }
        "concat" => {
            let mut out = Vec::new();
            for i in 0..a.len() {
                out.extend(list(&a, i, name)?.borrow().iter().cloned());
            }
            Ok(Value::list(out))
        }
        "fill" => {
            arity(&a, 2, 2, name)?;
            let n = num(&a, 0, name)? as usize;
            Ok(Value::list(vec![a[1].clone(); n]))
        }
        "keys" | "values" => {
            arity(&a, 1, 1, name)?;
            match &a[0] {
                Map(m) => Ok(Value::list(if name == "keys" {
                    m.borrow().keys().map(Value::str).collect()
                } else {
                    m.borrow().values().cloned().collect()
                })),
                v => Err(format!("{name}: expected a map, got {}", v.type_name())),
            }
        }
        "has" => {
            arity(&a, 2, 2, name)?;
            match &a[0] {
                Map(m) => Ok(Bool(m.borrow().contains_key(&key_of(&a[1])?))),
                v => Err(format!("has: expected a map, got {}", v.type_name())),
            }
        }
        "str" => {
            arity(&a, 1, 1, name)?;
            Ok(Value::str(a[0].display()))
        }
        "num" => {
            arity(&a, 1, 1, name)?;
            match &a[0] {
                Str(s) => Ok(Num(s.trim().parse::<f64>().unwrap_or(f64::NAN))),
                v => Ok(Num(to_f(v)?)),
            }
        }
        "split" => {
            arity(&a, 2, 2, name)?;
            let (s, sep) = (string(&a, 0, name)?, string(&a, 1, name)?);
            Ok(Value::list(s.split(sep.as_str()).map(Value::str).collect()))
        }
        "format" => {
            if a.is_empty() {
                return Err("format expects a format string".into());
            }
            Ok(Value::str(format_impl(&string(&a, 0, name)?, &a[1..])?))
        }
        "find" => {
            arity(&a, 2, 2, name)?;
            let (s, sub) = (string(&a, 0, name)?, string(&a, 1, name)?);
            Ok(Num(s.find(&sub).map(|b| s[..b].chars().count() as f64).unwrap_or(-1.0)))
        }
        "count" => {
            arity(&a, 2, 2, name)?;
            let (s, sub) = (string(&a, 0, name)?, string(&a, 1, name)?);
            if sub.is_empty() {
                return Err("count: substring must not be empty".into());
            }
            Ok(Num(s.matches(&sub).count() as f64))
        }
        "repeat" => {
            arity(&a, 2, 2, name)?;
            Ok(Value::str(string(&a, 0, name)?.repeat(num(&a, 1, name)?.max(0.0) as usize)))
        }
        "pad_left" | "pad_right" => {
            arity(&a, 2, 3, name)?;
            pad(&a, name, name == "pad_left")
        }
        "ord" => {
            let s = string(&a, 0, name)?;
            s.chars().next().map(|c| Num(c as u32 as f64)).ok_or("ord: empty string".into())
        }
        "chr" => {
            let n = num(&a, 0, name)?;
            char::from_u32(n as u32).map(|c| Value::str(c.to_string())).ok_or(format!("chr: {n} is not a valid character code"))
        }
        "ticker" => {
            arity(&a, 1, 2, name)?;
            if !matches!(a[0], Value::Func(_) | Value::Builtin(_)) {
                return Err("ticker: first argument must be a function, e.g. ticker(step, 60)".into());
            }
            let hz = if a.len() == 2 { num(&a, 1, name)? } else { 60.0 };
            if !(hz > 0.0) {
                return Err("ticker: rate must be positive".into());
            }
            it.ticker = Some((a[0].clone(), hz.min(240.0)));
            Ok(Nil)
        }
        "stop_ticker" => {
            arity(&a, 0, 0, name)?;
            it.ticker = None;
            Ok(Nil)
        }
        "mouse_x" | "mouse_y" | "mouse_pos" | "mouse_pixel" | "mouse_inside" | "mouse_wheel" => {
            arity(&a, 0, 0, name)?;
            it.input.used_mouse = true;
            let m = &it.input;
            Ok(match name {
                "mouse_x" => Num(m.mouse.0),
                "mouse_y" => Num(m.mouse.1),
                "mouse_pos" => Value::list(vec![Num(m.mouse.0), Num(m.mouse.1)]),
                "mouse_pixel" => Value::list(vec![Num(m.mouse_px.0), Num(m.mouse_px.1)]),
                "mouse_inside" => Bool(m.inside),
                _ => Num(m.wheel),
            })
        }
        "mouse_down" | "mouse_pressed" | "mouse_released" => {
            arity(&a, 0, 1, name)?;
            it.input.used_mouse = true;
            let bit = 1u8 << (mouse_button(a.first(), name)? - 1);
            let m = &it.input;
            Ok(Bool(match name {
                "mouse_down" => m.buttons,
                "mouse_pressed" => m.b_pressed,
                _ => m.b_released,
            } & bit
                != 0))
        }
        "key_down" | "key_pressed" | "key_released" => {
            arity(&a, 1, 1, name)?;
            it.input.used_keys = true;
            let k = crate::input::canonical_key(&string(&a, 0, name)?);
            let m = &it.input;
            Ok(Bool(match name {
                "key_down" => m.keys.contains(&k),
                "key_pressed" => m.pressed.contains(&k),
                _ => m.released.contains(&k),
            }))
        }
        "keys_down" => {
            arity(&a, 0, 0, name)?;
            it.input.used_keys = true;
            let mut ks: Vec<&String> = it.input.keys.iter().collect();
            ks.sort();
            Ok(Value::list(ks.into_iter().map(|k| Value::str(k.as_str())).collect()))
        }
        "sim_time" => {
            arity(&a, 0, 0, name)?;
            Ok(Num(it.sim_time))
        }
        "lock_view" => {
            arity(&a, 1, 1, name)?;
            it.scene.lock_view = a[0].truthy();
            Ok(Nil)
        }
        "trim" => Ok(Value::str(string(&a, 0, name)?.trim())),
        "upper" => Ok(Value::str(string(&a, 0, name)?.to_uppercase())),
        "lower" => Ok(Value::str(string(&a, 0, name)?.to_lowercase())),
        "replace" => {
            arity(&a, 3, 3, name)?;
            Ok(Value::str(string(&a, 0, name)?.replace(&string(&a, 1, name)?, &string(&a, 2, name)?)))
        }
        "starts_with" => Ok(Bool(string(&a, 0, name)?.starts_with(&string(&a, 1, name)?))),
        "ends_with" => Ok(Bool(string(&a, 0, name)?.ends_with(&string(&a, 1, name)?))),
        "chars" => Ok(Value::list(string(&a, 0, name)?.chars().map(|c| Value::str(c.to_string())).collect())),
        "read_file" => {
            let p = string(&a, 0, name)?;
            std::fs::read_to_string(&p).map(Value::str).map_err(|e| format!("read_file '{p}': {e}"))
        }
        "write_file" | "append_file" => {
            arity(&a, 2, 2, name)?;
            let (p, c) = (string(&a, 0, name)?, a[1].display());
            let r = if name == "write_file" {
                std::fs::write(&p, c)
            } else {
                use std::io::Write;
                std::fs::OpenOptions::new().create(true).append(true).open(&p).and_then(|mut f| f.write_all(c.as_bytes()))
            };
            r.map(|_| Nil).map_err(|e| format!("{name} '{p}': {e}"))
        }
        "exists" => Ok(Bool(std::path::Path::new(&string(&a, 0, name)?).exists())),
        "lines" => {
            let p = string(&a, 0, name)?;
            let t = std::fs::read_to_string(&p).map_err(|e| format!("lines '{p}': {e}"))?;
            Ok(Value::list(t.lines().map(Value::str).collect()))
        }
        "list_dir" => {
            let p = string(&a, 0, name)?;
            let rd = std::fs::read_dir(&p).map_err(|e| format!("list_dir '{p}': {e}"))?;
            let mut names: Vec<String> = rd.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
            names.sort();
            Ok(Value::list(names.into_iter().map(Value::str).collect()))
        }
        "remove_file" => {
            let p = string(&a, 0, name)?;
            std::fs::remove_file(&p).map(|_| Nil).map_err(|e| format!("remove_file '{p}': {e}"))
        }
        "input" => {
            if let Some(p) = a.first() {
                print!("{}", p.display());
                use std::io::Write;
                let _ = std::io::stdout().flush();
            }
            let mut s = String::new();
            std::io::stdin().read_line(&mut s).map_err(|e| e.to_string())?;
            Ok(Value::str(s.trim_end_matches(['\n', '\r'])))
        }
        "time" => Ok(Num(std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0))),
        "random" => {
            arity(&a, 0, 2, name)?;
            let u = next_unit(it);
            Ok(Num(match a.len() {
                0 => u,
                1 => u * num(&a, 0, name)?,
                _ => {
                    let (lo, hi) = (num(&a, 0, name)?, num(&a, 1, name)?);
                    lo + u * (hi - lo)
                }
            }))
        }
        "randint" => {
            arity(&a, 1, 2, name)?;
            let (lo, hi) = if a.len() == 1 { (0.0, num(&a, 0, name)?) } else { (num(&a, 0, name)?, num(&a, 1, name)?) };
            let (lo, hi) = (lo.ceil(), hi.floor());
            if hi < lo {
                return Err("randint: empty range".into());
            }
            Ok(Num((lo + (next_unit(it) * (hi - lo + 1.0)).floor()).min(hi)))
        }
        "normal" => {
            arity(&a, 0, 2, name)?;
            let (mu, sigma) = (if a.is_empty() { 0.0 } else { num(&a, 0, name)? }, if a.len() < 2 { 1.0 } else { num(&a, 1, name)? });
            let (u1, u2) = (1.0 - next_unit(it), next_unit(it));
            Ok(Num(mu + sigma * (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()))
        }
        "seed" => {
            arity(&a, 1, 1, name)?;
            // splitmix64 scramble so small seeds (1, 2, 3...) give unrelated sequences
            let mut z = (num(&a, 0, name)? as i64 as u64).wrapping_add(0x9E3779B97F4A7C15);
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
            it.rng = (z ^ (z >> 31)) | 1;
            Ok(Nil)
        }
        "exit" if it.capture.is_some() => Err("exit() is ignored while running inside the editor".into()),
        "exit" => std::process::exit(if a.is_empty() { 0 } else { num(&a, 0, name)? as i32 }),
        "type" => {
            arity(&a, 1, 1, name)?;
            Ok(Value::str(a[0].type_name()))
        }
        "assert" => {
            arity(&a, 1, 2, name)?;
            if a[0].truthy() {
                Ok(Nil)
            } else {
                Err(format!("assertion failed{}", a.get(1).map(|m| format!(": {}", m.display())).unwrap_or_default()))
            }
        }
        // ---- graphing ----
        "plot" => {
            arity(&a, 1, 4, name)?;
            let fs = make_callables(&a[0], 1, "plot")?;
            let style = style_args(&a, 1, name, false)?;
            for f in fs {
                it.scene.items.push(Item::Func { f, style });
            }
            Ok(Nil)
        }
        "points" => {
            arity(&a, 1, 4, name)?;
            let pts = pairs(&a[0], name)?;
            let style = style_args(&a, 1, name, false)?;
            it.scene.items.push(Item::Points { pts, style });
            Ok(Nil)
        }
        "image" | "image_flat" => {
            // image(rows, x0, y0, x1, y1, [cmap], [lo], [hi], [alpha], [smooth])
            // image_flat(values, nx, x0, y0, x1, y1, ...): one flat list, nx values per row
            let flat = name == "image_flat";
            let o = if flat { 2 } else { 1 };
            arity(&a, o + 4, o + 9, name)?;
            let (mut vals, nx, ny);
            if flat {
                vals = Vec::new();
                flatten_nums(&[a[0].clone()], &mut vals).map_err(|e| format!("{name}: {e}"))?;
                let n = num(&a, 1, name)?;
                if n < 1.0 || n.fract() != 0.0 || vals.len() % (n as usize) != 0 {
                    return Err(format!("{name}: nx must divide the number of values ({})", vals.len()));
                }
                nx = n as usize;
                ny = vals.len() / nx;
            } else {
                let Value::List(rows) = &a[0] else { return Err(format!("{name}: expected a list of rows (lists of numbers)")) };
                let rows = rows.borrow();
                ny = rows.len();
                vals = Vec::new();
                let mut w = 0;
                for (r, row) in rows.iter().enumerate() {
                    let Value::List(row) = row else { return Err(format!("{name}: row {r} is not a list")) };
                    let row = row.borrow();
                    if r == 0 {
                        w = row.len();
                    } else if row.len() != w {
                        return Err(format!("{name}: all rows must have the same length"));
                    }
                    for v in row.iter() {
                        vals.push(to_f(v).map_err(|e| format!("{name}: {e}"))?);
                    }
                }
                nx = w;
            }
            if nx == 0 || ny == 0 {
                return Err(format!("{name}: the grid is empty"));
            }
            let (x0, y0, x1, y1) = (num(&a, o, name)?, num(&a, o + 1, name)?, num(&a, o + 2, name)?, num(&a, o + 3, name)?);
            let given = |i: usize| a.get(i).filter(|v| !matches!(v, Value::Nil));
            let cmap = match given(o + 4) {
                Some(Value::Str(s)) => s.to_string(),
                Some(_) => return Err(format!("{name}: colour map must be a name")),
                None => "viridis".to_string(),
            };
            if !crate::scene::colormap_known(&cmap) {
                return Err(format!("{name}: unknown colour map '{cmap}' (viridis, inferno, hot, gray, blues, coolwarm)"));
            }
            let opt = |i: usize| -> Res<Option<f64>> { given(i).map(|v| to_f(v).map_err(|e| format!("{name}: {e}"))).transpose() };
            let (lo, hi) = (opt(o + 5)?, opt(o + 6)?);
            let alpha = opt(o + 7)?.unwrap_or(1.0).clamp(0.0, 1.0);
            let smooth = given(o + 8).map_or(true, |v| v.truthy());
            it.scene.items.push(Item::Image { vals, nx, ny, x0, y0, x1, y1, cmap, lo, hi, alpha, smooth });
            Ok(Nil)
        }
        "polygon" => {
            // polygon(points, [color], [fill_alpha = 0.4], [width])
            arity(&a, 1, 4, name)?;
            let pts = pairs(&a[0], name)?;
            let mut style = style_args(&a[..a.len().min(2)], 1, name, true)?;
            let fill = match a.get(2) {
                Some(v) if !matches!(v, Value::Nil) => to_f(v).map_err(|e| format!("{name}: fill: {e}"))?.clamp(0.0, 1.0),
                _ => 0.4,
            };
            if let Some(v) = a.get(3).filter(|v| !matches!(v, Value::Nil)) {
                let w = to_f(v).map_err(|e| format!("{name}: width: {e}"))?;
                if !(w > 0.0) {
                    return Err(format!("{name}: width must be positive"));
                }
                style.width = Some(w);
            }
            it.scene.items.push(Item::Polygon { pts, fill, style });
            Ok(Nil)
        }
        "line" => {
            arity(&a, 4, 7, name)?;
            let (x0, y0, x1, y1) = (num(&a, 0, name)?, num(&a, 1, name)?, num(&a, 2, name)?, num(&a, 3, name)?);
            let style = style_args(&a, 4, name, false)?;
            it.scene.items.push(Item::Segment { a: (x0, y0), b: (x1, y1), style });
            Ok(Nil)
        }
        "parametric" => {
            arity(&a, 4, 7, name)?;
            let fx = make_callable(&a[0], 1, "parametric")?;
            let fy = make_callable(&a[1], 1, "parametric")?;
            let (t0, t1) = (num(&a, 2, name)?, num(&a, 3, name)?);
            let style = style_args(&a, 4, name, false)?;
            it.scene.items.push(Item::Param { fx, fy, t0, t1, style });
            Ok(Nil)
        }
        "implicit" => {
            arity(&a, 1, 4, name)?;
            let f = make_callable(&a[0], 2, "implicit")?;
            let style = style_args(&a, 1, name, false)?;
            it.scene.items.push(Item::Implicit { f, style });
            Ok(Nil)
        }
        "region" => {
            arity(&a, 1, 3, name)?;
            let f = make_callable(&a[0], 2, "region")?;
            let style = style_args(&a, 1, name, true)?;
            it.scene.items.push(Item::Region { f, style });
            Ok(Nil)
        }
        "text" => {
            text_item(it, &a, name, false)?;
            Ok(Nil)
        }
        "hud" => {
            text_item(it, &a, name, true)?;
            Ok(Nil)
        }
        "rgb" | "rgba" => {
            let want = if name == "rgb" { 3 } else { 4 };
            arity(&a, want, want, name)?;
            let ch = |i: usize| num(&a, i, name).map(|v| v.round().clamp(0.0, 255.0) as u8);
            let (r, g, b) = (ch(0)?, ch(1)?, ch(2)?);
            if want == 3 {
                Ok(Value::str(Color(r, g, b).hex()))
            } else {
                Ok(Value::str(format!("rgba({r},{g},{b},{})", num(&a, 3, name)?.clamp(0.0, 1.0))))
            }
        }
        "hsl" => {
            arity(&a, 3, 3, name)?;
            Ok(Value::str(hsl_to_color(num(&a, 0, name)?, num(&a, 1, name)?, num(&a, 2, name)?).hex()))
        }
        "gpu" => {
            arity(&a, 1, 1, name)?;
            it.scene.gpu = Some(a[0].truthy());
            Ok(Nil)
        }
        "wave_init" => {
            // wave_init(re, im, V, wall, nx, dx, dt) -> true on the GPU, false when there is none
            arity(&a, 7, 7, name)?;
            let grid = |i: usize| -> Res<Vec<f64>> {
                let mut v = Vec::new();
                flatten_nums(&[a[i].clone()], &mut v).map_err(|e| format!("{name}: argument {}: {e}", i + 1))?;
                Ok(v)
            };
            let (re, im, v, wall) = (grid(0)?, grid(1)?, grid(2)?, grid(3)?);
            let nxf = num(&a, 4, name)?;
            let (dx, dt) = (num(&a, 5, name)?, num(&a, 6, name)?);
            if nxf < 3.0 || nxf.fract() != 0.0 || re.is_empty() || re.len() % (nxf as usize) != 0 {
                return Err(format!("{name}: nx must divide the grid size ({})", re.len()));
            }
            let nx = nxf as usize;
            if [im.len(), v.len(), wall.len()].iter().any(|l| *l != re.len()) {
                return Err(format!("{name}: re, im, V and wall must all have {} values", re.len()));
            }
            if !(dx > 0.0 && dt > 0.0) {
                return Err(format!("{name}: dx and dt must be positive"));
            }
            let ok = crate::gpu::wave_init(nx, re.len() / nx, &re, &im, &v, &wall, dx, dt).map_err(|e| format!("{name}: {e}"))?;
            Ok(Value::Bool(ok))
        }
        "wave_step" => {
            arity(&a, 0, 1, name)?;
            let n = if a.is_empty() { 1.0 } else { num(&a, 0, name)? };
            if n < 0.0 || n.fract() != 0.0 {
                return Err(format!("{name}: the number of steps must be a whole number"));
            }
            crate::gpu::wave_step(n as usize).map_err(|e| format!("{name}: {e}"))?;
            Ok(Nil)
        }
        "wave_get" => {
            // wave_get() -> [re, im]: the current wavefunction as two flat lists (row-major)
            arity(&a, 0, 0, name)?;
            let (re, im) = crate::gpu::wave_get().map_err(|e| format!("{name}: {e}"))?;
            let l = |v: Vec<f32>| Value::list(v.into_iter().map(|x| Value::Num(x as f64)).collect());
            Ok(Value::list(vec![l(re), l(im)]))
        }
        "wave_norm" => {
            arity(&a, 0, 0, name)?;
            let (_, _, _, total) = crate::gpu::wave_density().map_err(|e| format!("{name}: {e}"))?;
            Ok(Value::Num(total))
        }
        "wave_image" => {
            // wave_image(x0, y0, x1, y1, [cmap], [lo], [hi], [alpha], [smooth]): heat map of |psi|^2
            arity(&a, 4, 9, name)?;
            let (x0, y0, x1, y1) = (num(&a, 0, name)?, num(&a, 1, name)?, num(&a, 2, name)?, num(&a, 3, name)?);
            let given = |i: usize| a.get(i).filter(|v| !matches!(v, Value::Nil));
            let cmap = match given(4) {
                Some(Value::Str(s)) => s.to_string(),
                Some(_) => return Err(format!("{name}: colour map must be a name")),
                None => "inferno".to_string(),
            };
            if !crate::scene::colormap_known(&cmap) {
                return Err(format!("{name}: unknown colour map '{cmap}'"));
            }
            let opt = |i: usize| -> Res<Option<f64>> { given(i).map(|v| to_f(v).map_err(|e| format!("{name}: {e}"))).transpose() };
            let (lo, hi) = (opt(5)?, opt(6)?);
            let alpha = opt(7)?.unwrap_or(1.0).clamp(0.0, 1.0);
            let smooth = given(8).map_or(true, |v| v.truthy());
            let (vals, nx, ny, _) = crate::gpu::wave_density().map_err(|e| format!("{name}: {e}"))?;
            it.scene.items.push(Item::Image { vals, nx, ny, x0, y0, x1, y1, cmap, lo, hi, alpha, smooth });
            Ok(Nil)
        }
        "gpu_info" => {
            arity(&a, 0, 0, name)?;
            let on = it.scene.gpu.unwrap_or_else(crate::gpu::global);
            if !on {
                return Ok(Value::str("off (use gpu(true), --gpu or GEPACS_GPU=1 to enable)"));
            }
            Ok(Value::str(format!("on: {}", crate::gpu::info())))
        }
        "background" => {
            arity(&a, 1, 1, name)?;
            let mut st = Style::default();
            set_color(&mut st, &a[0], name)?;
            it.scene.background = st.color.ok_or("background: expected a colour")?;
            Ok(Nil)
        }
        "ticks" => {
            arity(&a, 1, 2, name)?;
            let (which, on) = if a.len() == 1 { ("both".to_string(), a[0].truthy()) } else { (string(&a, 0, name)?, a[1].truthy()) };
            match which.as_str() {
                "x" => it.scene.show_xticks = on,
                "y" => it.scene.show_yticks = on,
                "both" | "xy" => {
                    it.scene.show_xticks = on;
                    it.scene.show_yticks = on;
                }
                other => return Err(format!("ticks: expected \"x\", \"y\" or \"both\", got '{other}'")),
            }
            Ok(Nil)
        }
        "axes" => {
            arity(&a, 1, 1, name)?;
            it.scene.show_axes = a[0].truthy();
            Ok(Nil)
        }
        "slider" => {
            arity(&a, 3, 5, name)?;
            let n = string(&a, 0, name)?;
            let (min, max) = (num(&a, 1, name)?, num(&a, 2, name)?);
            if !(min < max) {
                return Err("slider: need min < max".into());
            }
            let def = if a.len() >= 4 { num(&a, 3, name)? } else { min };
            let step = if a.len() == 5 { num(&a, 4, name)? } else { 0.0 };
            if !(step >= 0.0) {
                return Err("slider: step must not be negative".into());
            }
            let mut v = it.slider_values.get(&n).copied().unwrap_or(def).clamp(min, max);
            if step > 0.0 {
                v = (min + ((v - min) / step).round() * step).clamp(min, max);
            }
            let d = SliderDef { name: n.clone(), min, max, value: v, step };
            match it.sliders.iter_mut().find(|s| s.name == n) {
                Some(s) => *s = d,
                None => it.sliders.push(d),
            }
            it.globals.define(&n, Num(v));
            Ok(Num(v))
        }
        "view" => {
            arity(&a, 4, 4, name)?;
            let v = View { xmin: num(&a, 0, name)?, xmax: num(&a, 1, name)?, ymin: num(&a, 2, name)?, ymax: num(&a, 3, name)? };
            if !(v.xmin < v.xmax && v.ymin < v.ymax) {
                return Err("view: need xmin < xmax and ymin < ymax".into());
            }
            it.scene.view = Some(v);
            Ok(Nil)
        }
        "title" => {
            it.scene.title = string(&a, 0, name)?;
            Ok(Nil)
        }
        "size" => {
            arity(&a, 2, 2, name)?;
            it.scene.width = (num(&a, 0, name)? as u32).clamp(64, 8192);
            it.scene.height = (num(&a, 1, name)? as u32).clamp(64, 8192);
            Ok(Nil)
        }
        "grid" => {
            arity(&a, 1, 1, name)?;
            match &a[0] {
                Value::Str(m) => {
                    let (kind, xl, yl) = match &**m {
                        "cartesian" | "rect" | "on" => (GridKind::Cartesian, false, false),
                        "none" | "off" => (GridKind::None, it.scene.xlog, it.scene.ylog),
                        "polar" => (GridKind::Polar, false, false),
                        "log" | "loglog" => (GridKind::Cartesian, true, true),
                        "logx" | "semilogx" => (GridKind::Cartesian, true, false),
                        "logy" | "semilogy" => (GridKind::Cartesian, false, true),
                        other => return Err(format!("grid: unknown mode '{other}' (use true, false, \"cartesian\", \"polar\", \"log\", \"logx\", \"logy\", \"none\")")),
                    };
                    it.scene.grid = kind;
                    it.scene.xlog = xl;
                    it.scene.ylog = yl;
                }
                v => {
                    it.scene.grid = if v.truthy() { GridKind::Cartesian } else { GridKind::None };
                }
            }
            Ok(Nil)
        }
        _ => {
            if let Some(i) = fast::f1_index(name) {
                arity(&a, 1, 1, name)?;
                return map_unary(&a[0], F1S[i].1);
            }
            if let Some(i) = fast::f2_index(name) {
                arity(&a, 2, 2, name)?;
                let f = F2S[i].1;
                return bcast(&a[0], &a[1], &f);
            }
            Err(format!("unknown builtin '{name}'"))
        }
    }
}

#[allow(dead_code)]
fn _unused(_: BTreeMap<String, Value>) {}
