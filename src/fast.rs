//! Fast path for plotting: pure-math expressions are compiled to a tiny stack
//! bytecode that is `Sync`, so thousands of samples evaluate in parallel
//! across threads, with no interpreter overhead. The same bytecode can be
//! transpiled to WGSL (see `Program::to_wgsl`) for GPU evaluation.
use crate::ast::{BinOp, Expr, UnOp};

pub type F1 = fn(f64) -> f64;
pub type F2 = fn(f64, f64) -> f64;

fn sign(x: f64) -> f64 {
    if x == 0.0 { 0.0 } else { x.signum() }
}
fn modf(a: f64, b: f64) -> f64 {
    if b == 0.0 { f64::NAN } else { a - b * (a / b).floor() }
}
fn logb(x: f64, b: f64) -> f64 {
    x.ln() / b.ln()
}

/// name, evaluator, WGSL template (None = no GPU equivalent)
pub const F1S: &[(&str, F1, Option<&str>)] = &[
    ("sin", f64::sin as F1, Some("sin({0})")),
    ("cos", f64::cos as F1, Some("cos({0})")),
    ("tan", f64::tan as F1, Some("tan({0})")),
    ("asin", f64::asin as F1, Some("asin({0})")),
    ("acos", f64::acos as F1, Some("acos({0})")),
    ("atan", f64::atan as F1, Some("atan({0})")),
    ("sinh", f64::sinh as F1, Some("sinh({0})")),
    ("cosh", f64::cosh as F1, Some("cosh({0})")),
    ("tanh", f64::tanh as F1, Some("tanh({0})")),
    ("exp", f64::exp as F1, Some("exp({0})")),
    ("ln", f64::ln as F1, Some("log({0})")),
    ("log2", f64::log2 as F1, Some("log2({0})")),
    ("log10", f64::log10 as F1, Some("(log({0}) * 0.4342944819)")),
    ("sqrt", f64::sqrt as F1, Some("sqrt({0})")),
    ("cbrt", f64::cbrt as F1, None),
    ("abs", f64::abs as F1, Some("abs({0})")),
    ("floor", f64::floor as F1, Some("floor({0})")),
    ("ceil", f64::ceil as F1, Some("ceil({0})")),
    ("round", f64::round as F1, Some("round({0})")),
    ("trunc", f64::trunc as F1, Some("trunc({0})")),
    ("sign", sign as F1, Some("sign({0})")),
    ("radians", f64::to_radians as F1, Some("radians({0})")),
    ("degrees", f64::to_degrees as F1, Some("degrees({0})")),
];

pub const F2S: &[(&str, F2, Option<&str>)] = &[
    ("atan2", f64::atan2 as F2, Some("atan2({0}, {1})")),
    ("pow", f64::powf as F2, Some("pow({0}, {1})")),
    ("hypot", f64::hypot as F2, Some("length(vec2<f32>({0}, {1}))")),
    ("min", f64::min as F2, Some("min({0}, {1})")),
    ("max", f64::max as F2, Some("max({0}, {1})")),
    ("mod", modf as F2, Some("({0} - {1} * floor({0} / {1}))")),
    ("log", logb as F2, Some("(log({0}) / log({1}))")),
];

pub fn f1_index(name: &str) -> Option<usize> {
    F1S.iter().position(|(n, _, _)| *n == name)
}
pub fn f2_index(name: &str) -> Option<usize> {
    F2S.iter().position(|(n, _, _)| *n == name)
}

pub fn apply_bin(op: BinOp, l: f64, r: f64) -> f64 {
    let b = |c: bool| if c { 1.0 } else { 0.0 };
    match op {
        BinOp::Add => l + r,
        BinOp::Sub => l - r,
        BinOp::Mul => l * r,
        BinOp::Div => l / r,
        BinOp::Mod => modf(l, r),
        BinOp::Pow => if r == 2.0 { l * l } else { l.powf(r) },
        BinOp::Eq => b(l == r),
        BinOp::Ne => b(l != r),
        BinOp::Lt => b(l < r),
        BinOp::Le => b(l <= r),
        BinOp::Gt => b(l > r),
        BinOp::Ge => b(l >= r),
        BinOp::And => b(l != 0.0 && r != 0.0),
        BinOp::Or => b(l != 0.0 || r != 0.0),
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Op {
    Const(f64),
    Var(usize),
    Bin(BinOp),
    Neg,
    Not,
    F1(usize),
    F2(usize),
}

#[derive(Debug, Clone)]
pub struct Program {
    pub ops: Vec<Op>,
    pub nvars: usize,
    pub depth: usize,
}

const MAXD: usize = 64;

impl Program {
    #[inline]
    pub fn eval(&self, vars: &[f64]) -> f64 {
        let mut st = [0.0f64; MAXD];
        let mut sp = 0usize;
        for op in &self.ops {
            match *op {
                Op::Const(v) => {
                    st[sp] = v;
                    sp += 1;
                }
                Op::Var(i) => {
                    st[sp] = vars[i];
                    sp += 1;
                }
                Op::Bin(b) => {
                    sp -= 1;
                    st[sp - 1] = apply_bin(b, st[sp - 1], st[sp]);
                }
                Op::Neg => st[sp - 1] = -st[sp - 1],
                Op::Not => st[sp - 1] = if st[sp - 1] == 0.0 { 1.0 } else { 0.0 },
                Op::F1(i) => st[sp - 1] = (F1S[i].1)(st[sp - 1]),
                Op::F2(i) => {
                    sp -= 1;
                    st[sp - 1] = (F2S[i].1)(st[sp - 1], st[sp]);
                }
            }
        }
        st[0]
    }

    /// Transpile to a WGSL f32 expression (None if something has no GPU form).
    pub fn to_wgsl(&self, var_names: &[&str]) -> Option<String> {
        let mut st: Vec<String> = Vec::new();
        for op in &self.ops {
            match *op {
                Op::Const(v) => {
                    if !v.is_finite() {
                        return None;
                    }
                    st.push(format!("{:?}", v as f32));
                }
                Op::Var(i) => st.push(var_names.get(i)?.to_string()),
                Op::Neg => {
                    let a = st.pop()?;
                    st.push(format!("(-{a})"));
                }
                Op::Not => {
                    let a = st.pop()?;
                    st.push(format!("select(0.0, 1.0, {a} == 0.0)"));
                }
                Op::F1(i) => {
                    let a = st.pop()?;
                    st.push(F1S[i].2?.replace("{0}", &a));
                }
                Op::F2(i) => {
                    let b = st.pop()?;
                    let a = st.pop()?;
                    st.push(F2S[i].2?.replace("{0}", &a).replace("{1}", &b));
                }
                Op::Bin(bop) => {
                    let b = st.pop()?;
                    let a = st.pop()?;
                    let s = match bop {
                        BinOp::Add => format!("({a} + {b})"),
                        BinOp::Sub => format!("({a} - {b})"),
                        BinOp::Mul => format!("({a} * {b})"),
                        BinOp::Div => format!("({a} / {b})"),
                        BinOp::Mod => format!("({a} - {b} * floor({a} / {b}))"),
                        BinOp::Pow => format!("pow({a}, {b})"),
                        BinOp::Eq => format!("select(0.0, 1.0, {a} == {b})"),
                        BinOp::Ne => format!("select(0.0, 1.0, {a} != {b})"),
                        BinOp::Lt => format!("select(0.0, 1.0, {a} < {b})"),
                        BinOp::Le => format!("select(0.0, 1.0, {a} <= {b})"),
                        BinOp::Gt => format!("select(0.0, 1.0, {a} > {b})"),
                        BinOp::Ge => format!("select(0.0, 1.0, {a} >= {b})"),
                        BinOp::And => format!("select(0.0, 1.0, ({a} != 0.0 && {b} != 0.0))"),
                        BinOp::Or => format!("select(0.0, 1.0, ({a} != 0.0 || {b} != 0.0))"),
                    };
                    st.push(s);
                }
            }
        }
        if st.len() == 1 { st.pop() } else { None }
    }
}

impl Program {
    /// Transpile to a GLSL ES 3.00 float expression. Needs the helper `gpow` (see `gpu.rs`),
    /// because GLSL's `pow` is undefined for negative bases (`x^2` must work for x < 0).
    pub fn to_glsl(&self, var_names: &[&str]) -> Option<String> {
        let mut st: Vec<String> = Vec::new();
        for op in &self.ops {
            match *op {
                Op::Const(v) => {
                    if !v.is_finite() {
                        return None;
                    }
                    st.push(format!("({:?})", v as f32));
                }
                Op::Var(i) => st.push(var_names.get(i)?.to_string()),
                Op::Neg => {
                    let a = st.pop()?;
                    st.push(format!("(-({a}))"));
                }
                Op::Not => {
                    let a = st.pop()?;
                    st.push(format!("(({a}) == 0.0 ? 1.0 : 0.0)"));
                }
                Op::F1(i) => {
                    let a = st.pop()?;
                    st.push(F1S[i].2?.replace("{0}", &a));
                }
                Op::F2(i) => {
                    let b = st.pop()?;
                    let a = st.pop()?;
                    let t = F2S[i].2?.replace("atan2(", "atan(").replace("vec2<f32>(", "vec2(").replace("pow(", "gpow(");
                    st.push(t.replace("{0}", &a).replace("{1}", &b));
                }
                Op::Bin(bop) => {
                    let b = st.pop()?;
                    let a = st.pop()?;
                    let cmp = |o: &str| format!("(({a}) {o} ({b}) ? 1.0 : 0.0)");
                    let s = match bop {
                        BinOp::Add => format!("({a} + {b})"),
                        BinOp::Sub => format!("({a} - {b})"),
                        BinOp::Mul => format!("({a} * {b})"),
                        BinOp::Div => format!("({a} / {b})"),
                        BinOp::Mod => format!("({a} - {b} * floor({a} / {b}))"),
                        BinOp::Pow => format!("gpow({a}, {b})"),
                        BinOp::Eq => cmp("=="),
                        BinOp::Ne => cmp("!="),
                        BinOp::Lt => cmp("<"),
                        BinOp::Le => cmp("<="),
                        BinOp::Gt => cmp(">"),
                        BinOp::Ge => cmp(">="),
                        BinOp::And => format!("((({a}) != 0.0 && ({b}) != 0.0) ? 1.0 : 0.0)"),
                        BinOp::Or => format!("((({a}) != 0.0 || ({b}) != 0.0) ? 1.0 : 0.0)"),
                    };
                    st.push(s);
                }
            }
        }
        if st.len() == 1 { st.pop() } else { None }
    }
}

pub enum Lookup {
    Num(f64),
    Other,
    Missing,
}

struct C<'a> {
    ops: Vec<Op>,
    vars: &'a [&'a str],
    look: &'a dyn Fn(&str) -> Lookup,
    depth: usize,
    max: usize,
}

impl C<'_> {
    fn push(&mut self) {
        self.depth += 1;
        self.max = self.max.max(self.depth);
    }
    fn go(&mut self, e: &Expr) -> Option<()> {
        match e {
            Expr::Num(v) => {
                self.ops.push(Op::Const(*v));
                self.push();
            }
            Expr::Bool(b) => {
                self.ops.push(Op::Const(*b as u8 as f64));
                self.push();
            }
            Expr::Var(n) => {
                if let Some(i) = self.vars.iter().position(|v| v == n) {
                    self.ops.push(Op::Var(i));
                } else if let Lookup::Num(v) = (self.look)(n) {
                    self.ops.push(Op::Const(v));
                } else {
                    return None;
                }
                self.push();
            }
            Expr::Unary(op, x) => {
                self.go(x)?;
                self.ops.push(match op {
                    UnOp::Neg => Op::Neg,
                    UnOp::Not => Op::Not,
                });
            }
            Expr::Binary(op, a, b) => {
                self.go(a)?;
                self.go(b)?;
                self.ops.push(Op::Bin(*op));
                self.depth -= 1;
            }
            Expr::Call(f, args) => {
                let Expr::Var(n) = &**f else { return None };
                if self.vars.contains(&n.as_str()) || !matches!((self.look)(n), Lookup::Missing) {
                    return None;
                }
                match args.len() {
                    1 => {
                        let i = f1_index(n)?;
                        self.go(&args[0])?;
                        self.ops.push(Op::F1(i));
                    }
                    2 => {
                        let i = f2_index(n)?;
                        self.go(&args[0])?;
                        self.go(&args[1])?;
                        self.ops.push(Op::F2(i));
                        self.depth -= 1;
                    }
                    _ => return None,
                }
            }
            _ => return None,
        }
        Some(())
    }
}

/// Try to compile `e` (a function of `vars`) to bytecode. `None` means the
/// expression needs the general interpreter.
pub fn compile(e: &Expr, vars: &[&str], look: &dyn Fn(&str) -> Lookup) -> Option<Program> {
    let mut c = C { ops: Vec::new(), vars, look, depth: 0, max: 0 };
    c.go(e)?;
    if c.max > MAXD {
        return None;
    }
    Some(Program { ops: c.ops, nvars: vars.len(), depth: c.max })
}

/// Evaluate `f(0..n)` using all cores when the batch is large.
pub fn par_map<F: Fn(usize) -> f64 + Sync>(n: usize, f: F) -> Vec<f64> {
    let mut out = vec![0.0; n];
    let threads = std::thread::available_parallelism().map(|x| x.get()).unwrap_or(1);
    if n < 50_000 || threads == 1 {
        for (i, o) in out.iter_mut().enumerate() {
            *o = f(i);
        }
        return out;
    }
    let chunk = (n + threads - 1) / threads;
    std::thread::scope(|s| {
        for (ci, sl) in out.chunks_mut(chunk).enumerate() {
            let f = &f;
            s.spawn(move || {
                for (j, o) in sl.iter_mut().enumerate() {
                    *o = f(ci * chunk + j);
                }
            });
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse;
    use crate::ast::Stmt;

    fn prog(src: &str) -> Program {
        let Stmt::Expr(e) = parse(src).unwrap().remove(0) else { panic!() };
        compile(&e, &["x"], &|n| if n == "k" { Lookup::Num(3.0) } else { Lookup::Missing }).unwrap()
    }

    #[test]
    fn evaluates_like_the_math_says() {
        let p = prog("k * sin(x) + x^2 - max(x, 1)");
        let x = 0.7f64;
        assert!((p.eval(&[x]) - (3.0 * x.sin() + x * x - x.max(1.0))).abs() < 1e-12);
    }

    #[test]
    fn transpiles_to_wgsl() {
        let w = prog("sin(x) * 2 + x^3").to_wgsl(&["x"]).unwrap();
        assert_eq!(w, "((sin(x) * 2.0) + pow(x, 3.0))");
        assert!(prog("cbrt(x)").to_wgsl(&["x"]).is_none());
    }

    #[test]
    fn rejects_non_math() {
        let Stmt::Expr(e) = parse("len([x])").unwrap().remove(0) else { panic!() };
        assert!(compile(&e, &["x"], &|_| Lookup::Missing).is_none());
    }
}
