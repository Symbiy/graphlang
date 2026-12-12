use crate::ast::*;
use crate::builtins;
use crate::fast;
use crate::parser;
use crate::scene::Scene;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

pub type Res<T> = Result<T, String>;
pub type EnvRef = Rc<Env>;

#[derive(Clone)]
pub enum Value {
    Nil,
    Num(f64),
    Bool(bool),
    Str(Rc<str>),
    List(Rc<RefCell<Vec<Value>>>),
    Map(Rc<RefCell<BTreeMap<String, Value>>>),
    Func(Rc<Closure>),
    Builtin(&'static str),
}

pub struct Closure {
    pub def: Rc<LambdaDef>,
    pub env: EnvRef,
}

pub struct Env {
    vars: RefCell<HashMap<String, Value>>,
    parent: Option<EnvRef>,
}

impl Env {
    pub fn new(parent: Option<EnvRef>) -> EnvRef {
        Rc::new(Env { vars: RefCell::new(HashMap::new()), parent })
    }
    pub fn get(&self, n: &str) -> Option<Value> {
        if let Some(v) = self.vars.borrow().get(n) {
            return Some(v.clone());
        }
        self.parent.as_ref().and_then(|p| p.get(n))
    }
    /// This scope's own bindings (used to build a module's export map).
    pub fn snapshot(&self) -> BTreeMap<String, Value> {
        self.vars.borrow().iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }
    pub fn define(&self, n: &str, v: Value) {
        self.vars.borrow_mut().insert(n.to_string(), v);
    }
    pub fn assign(&self, n: &str, v: Value) -> bool {
        if let Some(slot) = self.vars.borrow_mut().get_mut(n) {
            *slot = v;
            return true;
        }
        match &self.parent {
            Some(p) => p.assign(n, v),
            None => false,
        }
    }
}

pub fn fmt_num(v: f64) -> String {
    if v.is_nan() {
        "nan".into()
    } else if v.is_infinite() {
        if v > 0.0 { "inf".into() } else { "-inf".into() }
    } else if v == v.trunc() && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

impl Value {
    pub fn list(v: Vec<Value>) -> Value {
        Value::List(Rc::new(RefCell::new(v)))
    }
    pub fn str(s: impl AsRef<str>) -> Value {
        Value::Str(Rc::from(s.as_ref()))
    }
    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Nil => "nil",
            Value::Num(_) => "number",
            Value::Bool(_) => "bool",
            Value::Str(_) => "string",
            Value::List(_) => "list",
            Value::Map(_) => "map",
            Value::Func(_) | Value::Builtin(_) => "function",
        }
    }
    pub fn truthy(&self) -> bool {
        !matches!(self, Value::Nil | Value::Bool(false)) && !matches!(self, Value::Num(n) if *n == 0.0)
    }
    pub fn display(&self) -> String {
        match self {
            Value::Str(s) => s.to_string(),
            other => other.repr(),
        }
    }
    pub fn repr(&self) -> String {
        match self {
            Value::Nil => "nil".into(),
            Value::Num(n) => fmt_num(*n),
            Value::Bool(b) => b.to_string(),
            Value::Str(s) => format!("{:?}", s),
            Value::List(l) => {
                let parts: Vec<String> = l.borrow().iter().map(|v| v.repr()).collect();
                format!("[{}]", parts.join(", "))
            }
            Value::Map(m) => {
                let parts: Vec<String> =
                    m.borrow().iter().map(|(k, v)| format!("{:?}: {}", k, v.repr())).collect();
                format!("{{{}}}", parts.join(", "))
            }
            Value::Func(c) => format!("<fn {}>", c.def.name),
            Value::Builtin(n) => format!("<builtin {n}>"),
        }
    }
}

pub fn values_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Nil, Value::Nil) => true,
        (Value::Num(x), Value::Num(y)) => x == y,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Str(x), Value::Str(y)) => x == y,
        (Value::List(x), Value::List(y)) => {
            Rc::ptr_eq(x, y) || {
                let (x, y) = (x.borrow(), y.borrow());
                x.len() == y.len() && x.iter().zip(y.iter()).all(|(p, q)| values_eq(p, q))
            }
        }
        (Value::Map(x), Value::Map(y)) => Rc::ptr_eq(x, y),
        (Value::Func(x), Value::Func(y)) => Rc::ptr_eq(x, y),
        (Value::Builtin(x), Value::Builtin(y)) => x == y,
        _ => false,
    }
}

pub fn to_f(v: &Value) -> Res<f64> {
    match v {
        Value::Num(n) => Ok(*n),
        Value::Bool(b) => Ok(*b as u8 as f64),
        other => Err(format!("expected a number, got {}", other.type_name())),
    }
}

/// Element-wise operation with Desmos-style list broadcasting (works for nested lists).
pub fn bcast(a: &Value, b: &Value, f: &dyn Fn(f64, f64) -> f64) -> Res<Value> {
    match (a, b) {
        (Value::List(x), Value::List(y)) => {
            let (x, y) = (x.borrow(), y.borrow());
            if x.len() != y.len() {
                return Err(format!("list length mismatch ({} vs {})", x.len(), y.len()));
            }
            let r: Res<Vec<Value>> = x.iter().zip(y.iter()).map(|(p, q)| bcast(p, q, f)).collect();
            Ok(Value::list(r?))
        }
        (Value::List(x), _) => {
            let r: Res<Vec<Value>> = x.borrow().iter().map(|p| bcast(p, b, f)).collect();
            Ok(Value::list(r?))
        }
        (_, Value::List(y)) => {
            let r: Res<Vec<Value>> = y.borrow().iter().map(|q| bcast(a, q, f)).collect();
            Ok(Value::list(r?))
        }
        _ => Ok(Value::Num(f(to_f(a)?, to_f(b)?))),
    }
}

fn arith(op: BinOp, a: &Value, b: &Value) -> Res<Value> {
    if op == BinOp::Add && (matches!(a, Value::Str(_)) || matches!(b, Value::Str(_))) {
        return Ok(Value::str(format!("{}{}", a.display(), b.display())));
    }
    bcast(a, b, &|x, y| fast::apply_bin(op, x, y))
}

fn compare(op: BinOp, a: &Value, b: &Value) -> Res<Value> {
    use std::cmp::Ordering::*;
    let ord = match (a, b) {
        (Value::Num(x), Value::Num(y)) => x.partial_cmp(y),
        (Value::Str(x), Value::Str(y)) => Some(x.cmp(y)),
        _ => return Err(format!("cannot compare {} with {}", a.type_name(), b.type_name())),
    };
    let r = match (op, ord) {
        (_, None) => false,
        (BinOp::Lt, Some(o)) => o == Less,
        (BinOp::Le, Some(o)) => o != Greater,
        (BinOp::Gt, Some(o)) => o == Greater,
        (BinOp::Ge, Some(o)) => o != Less,
        _ => false,
    };
    Ok(Value::Bool(r))
}

pub fn norm_index(idx: &Value, len: usize) -> Res<usize> {
    let f = to_f(idx).map_err(|_| "index must be a number".to_string())?;
    if f.fract() != 0.0 {
        return Err(format!("index {f} is not an integer"));
    }
    let mut i = f as i64;
    if i < 0 {
        i += len as i64;
    }
    if i < 0 || i as usize >= len {
        return Err(format!("index {} out of range (length {len})", fmt_num(f)));
    }
    Ok(i as usize)
}

pub fn key_of(v: &Value) -> Res<String> {
    match v {
        Value::Str(s) => Ok(s.to_string()),
        Value::Num(n) => Ok(fmt_num(*n)),
        other => Err(format!("map keys must be strings or numbers, got {}", other.type_name())),
    }
}

pub enum Flow {
    Normal,
    Return(Value),
    Break,
    Continue,
}

const MAX_DEPTH: usize = 20_000;

pub struct Interp {
    /// Constants (pi, e, ...) shared by the main program and every module.
    pub prelude: EnvRef,
    pub globals: EnvRef,
    pub scene: Scene,
    pub capture: Option<String>,
    pub rng: u64,
    pub callback_err: Option<String>,
    /// When false (live editor preview) file writes/removal, input() and exit() are refused.
    pub allow_side_effects: bool,
    /// Optional wall-clock limit, checked in loops and calls (live preview must never hang the UI).
    pub deadline: Option<std::time::Instant>,
    /// Directory that relative `import` paths are resolved against.
    pub base_dir: PathBuf,
    /// In-memory files (used by packed executables) consulted before the disk.
    pub virtual_files: HashMap<String, String>,
    /// Simulation loop registered with `ticker(step, hz)`: (step function, ticks per second).
    pub ticker: Option<(Value, f64)>,
    /// Number of scene items produced by the main program; items beyond this belong to the
    /// current simulation frame and are discarded before each tick.
    pub static_items: usize,
    /// Simulation time in seconds (sum of the dt values passed to the step function).
    pub sim_time: f64,
    /// Sliders declared by `slider(...)`, and the values the window remembers for them.
    pub sliders: Vec<crate::scene::SliderDef>,
    pub slider_values: HashMap<String, f64>,
    /// Mouse and keyboard state the window hands to the program (read by `mouse_x()`, `key_down()`, ...).
    pub input: crate::input::Input,
    modules: HashMap<String, Value>,
    importing: Vec<String>,
    depth: usize,
}

/// Lexically normalise a path (resolve `.` and `..`) into a `/`-separated key.
pub fn normalize_path(p: &Path) -> String {
    let abs = p.is_absolute();
    let mut parts: Vec<String> = Vec::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                if matches!(parts.last(), Some(l) if l != "..") {
                    parts.pop();
                } else if !abs {
                    parts.push("..".into());
                }
            }
            Component::Normal(s) => parts.push(s.to_string_lossy().into_owned()),
            _ => {}
        }
    }
    let j = parts.join("/");
    if abs { format!("/{j}") } else { j }
}

impl Default for Interp {
    fn default() -> Self {
        Self::new()
    }
}

impl Interp {
    pub fn new() -> Self {
        let prelude = Env::new(None);
        use std::f64::consts::*;
        for (n, v) in [("pi", PI), ("π", PI), ("e", E), ("tau", TAU), ("inf", f64::INFINITY), ("nan", f64::NAN)] {
            prelude.define(n, Value::Num(v));
        }
        let g = Env::new(Some(prelude.clone()));
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(88172645463325252);
        Interp {
            prelude,
            globals: g,
            scene: Scene::default(),
            capture: None,
            rng: seed | 1,
            callback_err: None,
            allow_side_effects: true,
            deadline: None,
            base_dir: PathBuf::new(),
            virtual_files: HashMap::new(),
            modules: HashMap::new(),
            ticker: None,
            static_items: usize::MAX,
            sim_time: 0.0,
            sliders: Vec::new(),
            slider_values: HashMap::new(),
            input: Default::default(),
            importing: Vec::new(),
            depth: 0,
        }
    }

    pub fn check_deadline(&self) -> Res<()> {
        match self.deadline {
            Some(d) if std::time::Instant::now() > d => {
                Err("time limit exceeded in live preview (press Ctrl+Enter to run without a limit)".into())
            }
            _ => Ok(()),
        }
    }

    fn import_module(&mut self, rel: &str) -> Res<Value> {
        let mut name = rel.to_string();
        if Path::new(&name).extension().is_none() {
            name.push_str(".gl");
        }
        let key = normalize_path(&self.base_dir.join(&name));
        if let Some(m) = self.modules.get(&key) {
            return Ok(m.clone());
        }
        if self.importing.contains(&key) {
            return Err(format!("circular import of '{rel}'"));
        }
        let src = match self.virtual_files.get(&key) {
            Some(s) => s.clone(),
            None => std::fs::read_to_string(&key).map_err(|e| format!("import '{rel}': cannot read {key}: {e}"))?,
        };
        let prog = parser::parse(&src).map_err(|e| format!("in module '{rel}': {e}"))?;
        let menv = Env::new(Some(self.prelude.clone()));
        let dir = Path::new(&key).parent().map(PathBuf::from).unwrap_or_default();
        let saved = std::mem::replace(&mut self.base_dir, dir);
        self.importing.push(key.clone());
        let r = self.exec_block(&prog, &menv);
        self.importing.pop();
        self.base_dir = saved;
        r.map_err(|e| format!("in module '{rel}': {e}"))?;
        let m = Value::Map(Rc::new(RefCell::new(menv.snapshot())));
        self.modules.insert(key, m.clone());
        Ok(m)
    }

    pub fn out(&mut self, s: &str) {
        match &mut self.capture {
            Some(c) => {
                c.push_str(s);
                c.push('\n');
            }
            None => println!("{s}"),
        }
    }

    pub fn run(&mut self, src: &str) -> Res<()> {
        let prog = parser::parse(src)?;
        let g = self.globals.clone();
        let r = self.exec_block(&prog, &g);
        self.static_items = self.scene.items.len();
        r?;
        Ok(())
    }

    /// Advance the simulation by `dt` seconds: drop the previous frame's dynamic items and call
    /// the step function. A failing step stops the ticker and reports the error.
    pub fn tick(&mut self, dt: f64) -> Res<()> {
        let Some((f, _)) = self.ticker.clone() else { return Ok(()) };
        self.scene.items.truncate(self.static_items);
        let args = match &f {
            Value::Func(c) if c.def.params.is_empty() => vec![],
            _ => vec![Value::Num(dt)],
        };
        self.sim_time += dt;
        let r = self.call_value(&f, args);
        if let Err(e) = r {
            self.ticker = None;
            return Err(e);
        }
        Ok(())
    }

    /// REPL helper: runs source and returns the value of a trailing expression statement.
    pub fn run_repl(&mut self, src: &str) -> Res<Option<Value>> {
        let mut prog = parser::parse(src)?;
        let g = self.globals.clone();
        let last = match prog.last() {
            Some(Stmt::Expr(_)) => prog.pop(),
            _ => None,
        };
        self.exec_block(&prog, &g)?;
        if let Some(Stmt::Expr(e)) = last {
            return Ok(Some(self.eval(&e, &g)?));
        }
        Ok(None)
    }

    pub fn call_f64(&mut self, f: &Value, args: &[f64]) -> f64 {
        let a = args.iter().map(|v| Value::Num(*v)).collect();
        match self.call_value(f, a) {
            Ok(Value::Num(n)) => n,
            Ok(Value::Bool(b)) => b as u8 as f64,
            Ok(_) => f64::NAN,
            Err(e) => {
                if self.callback_err.is_none() {
                    self.callback_err = Some(e);
                }
                f64::NAN
            }
        }
    }

    pub fn call_value(&mut self, f: &Value, args: Vec<Value>) -> Res<Value> {
        match f {
            Value::Func(c) => {
                if args.len() != c.def.params.len() {
                    return Err(format!(
                        "{} expects {} argument(s), got {}",
                        c.def.name,
                        c.def.params.len(),
                        args.len()
                    ));
                }
                self.check_deadline()?;
                if self.depth >= MAX_DEPTH {
                    return Err("stack overflow (recursion too deep)".into());
                }
                let env = Env::new(Some(c.env.clone()));
                for (p, a) in c.def.params.iter().zip(args) {
                    env.define(p, a);
                }
                let c = c.clone();
                self.depth += 1;
                let r = self.exec_block(&c.def.body, &env);
                self.depth -= 1;
                match r? {
                    Flow::Return(v) => Ok(v),
                    _ => Ok(Value::Nil),
                }
            }
            Value::Builtin(n) => builtins::call(self, n, args),
            other => Err(format!("cannot call a {}", other.type_name())),
        }
    }

    pub fn exec_block(&mut self, stmts: &[Stmt], env: &EnvRef) -> Res<Flow> {
        for s in stmts {
            match self.exec_stmt(s, env)? {
                Flow::Normal => {}
                f => return Ok(f),
            }
        }
        Ok(Flow::Normal)
    }

    fn loop_body(&mut self, body: &[Stmt], env: &EnvRef, var: &str, val: Value) -> Res<Option<Flow>> {
        self.check_deadline()?;
        let e = Env::new(Some(env.clone()));
        e.define(var, val);
        match self.exec_block(body, &e)? {
            Flow::Break => Ok(Some(Flow::Normal)),
            Flow::Return(v) => Ok(Some(Flow::Return(v))),
            _ => Ok(None),
        }
    }

    fn exec_stmt(&mut self, s: &Stmt, env: &EnvRef) -> Res<Flow> {
        match s {
            Stmt::Let(n, e) => {
                let v = self.eval(e, env)?;
                env.define(n, v);
            }
            Stmt::Fn(def) => {
                let c = Value::Func(Rc::new(Closure { def: def.clone(), env: env.clone() }));
                env.define(&def.name, c);
            }
            Stmt::Assign(target, rhs) => {
                let v = self.eval(rhs, env)?;
                match target {
                    Expr::Var(n) => {
                        if !env.assign(n, v) {
                            return Err(format!("assignment to undefined variable '{n}' (declare it with let)"));
                        }
                    }
                    Expr::Index(b, i) => {
                        let base = self.eval(b, env)?;
                        let idx = self.eval(i, env)?;
                        match base {
                            Value::List(l) => {
                                let k = norm_index(&idx, l.borrow().len())?;
                                l.borrow_mut()[k] = v;
                            }
                            Value::Map(m) => {
                                m.borrow_mut().insert(key_of(&idx)?, v);
                            }
                            other => return Err(format!("cannot index-assign into a {}", other.type_name())),
                        }
                    }
                    _ => return Err("invalid assignment target".into()),
                }
            }
            Stmt::Expr(e) => {
                self.eval(e, env)?;
            }
            Stmt::If(arms, els) => {
                for (c, b) in arms {
                    if self.eval(c, env)?.truthy() {
                        let e = Env::new(Some(env.clone()));
                        return self.exec_block(b, &e);
                    }
                }
                if let Some(b) = els {
                    let e = Env::new(Some(env.clone()));
                    return self.exec_block(b, &e);
                }
            }
            Stmt::While(c, b) => {
                while self.eval(c, env)?.truthy() {
                    self.check_deadline()?;
                    let e = Env::new(Some(env.clone()));
                    match self.exec_block(b, &e)? {
                        Flow::Break => break,
                        Flow::Return(v) => return Ok(Flow::Return(v)),
                        _ => {}
                    }
                }
            }
            Stmt::For(var, iter, body) => {
                // Lazy `range` so huge loops do not allocate.
                if let Expr::Call(c, args) = iter {
                    if matches!(&**c, Expr::Var(n) if n == "range") && env.get("range").is_none() {
                        let mut nums = Vec::new();
                        for a in args {
                            nums.push(to_f(&self.eval(a, env)?)?);
                        }
                        let (start, end, step) = builtins::range_params(&nums)?;
                        let n = ((end - start) / step).ceil().max(0.0) as u64;
                        for k in 0..n {
                            let v = Value::Num(start + k as f64 * step);
                            if let Some(f) = self.loop_body(body, env, var, v)? {
                                return Ok(f);
                            }
                        }
                        return Ok(Flow::Normal);
                    }
                }
                let it = self.eval(iter, env)?;
                let items: Vec<Value> = match &it {
                    Value::List(l) => l.borrow().clone(),
                    Value::Str(s) => s.chars().map(|c| Value::str(c.to_string())).collect(),
                    Value::Map(m) => m.borrow().keys().map(Value::str).collect(),
                    other => return Err(format!("cannot iterate over a {}", other.type_name())),
                };
                for v in items {
                    if let Some(f) = self.loop_body(body, env, var, v)? {
                        return Ok(f);
                    }
                }
            }
            Stmt::Return(e) => {
                let v = match e {
                    Some(e) => self.eval(e, env)?,
                    None => Value::Nil,
                };
                return Ok(Flow::Return(v));
            }
            Stmt::Import { path, alias } => {
                let m = self.import_module(path)?;
                env.define(alias, m);
            }
            Stmt::Break => return Ok(Flow::Break),
            Stmt::Continue => return Ok(Flow::Continue),
        }
        Ok(Flow::Normal)
    }

    pub fn eval(&mut self, e: &Expr, env: &EnvRef) -> Res<Value> {
        match e {
            Expr::Num(n) => Ok(Value::Num(*n)),
            Expr::Str(s) => Ok(Value::str(s)),
            Expr::Bool(b) => Ok(Value::Bool(*b)),
            Expr::Nil => Ok(Value::Nil),
            Expr::Var(n) => {
                if let Some(v) = env.get(n) {
                    return Ok(v);
                }
                if let Some(b) = builtins::find(n) {
                    return Ok(Value::Builtin(b));
                }
                Err(format!("undefined variable '{n}'"))
            }
            Expr::List(items) => {
                let mut v = Vec::with_capacity(items.len());
                for i in items {
                    v.push(self.eval(i, env)?);
                }
                Ok(Value::list(v))
            }
            Expr::Map(pairs) => {
                let mut m = BTreeMap::new();
                for (k, v) in pairs {
                    let k = key_of(&self.eval(k, env)?)?;
                    m.insert(k, self.eval(v, env)?);
                }
                Ok(Value::Map(Rc::new(RefCell::new(m))))
            }
            Expr::Unary(op, x) => {
                let v = self.eval(x, env)?;
                match op {
                    UnOp::Not => Ok(Value::Bool(!v.truthy())),
                    UnOp::Neg => bcast(&v, &Value::Num(0.0), &|a, _| -a),
                }
            }
            Expr::Binary(op, a, b) => {
                match op {
                    BinOp::And => {
                        let l = self.eval(a, env)?;
                        if !l.truthy() {
                            return Ok(Value::Bool(false));
                        }
                        return Ok(Value::Bool(self.eval(b, env)?.truthy()));
                    }
                    BinOp::Or => {
                        let l = self.eval(a, env)?;
                        if l.truthy() {
                            return Ok(Value::Bool(true));
                        }
                        return Ok(Value::Bool(self.eval(b, env)?.truthy()));
                    }
                    _ => {}
                }
                let l = self.eval(a, env)?;
                let r = self.eval(b, env)?;
                match op {
                    BinOp::Eq => Ok(Value::Bool(values_eq(&l, &r))),
                    BinOp::Ne => Ok(Value::Bool(!values_eq(&l, &r))),
                    BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => compare(*op, &l, &r),
                    _ => arith(*op, &l, &r),
                }
            }
            Expr::Index(b, i) => {
                let base = self.eval(b, env)?;
                let idx = self.eval(i, env)?;
                match &base {
                    Value::List(l) => {
                        let l = l.borrow();
                        Ok(l[norm_index(&idx, l.len())?].clone())
                    }
                    Value::Str(s) => {
                        let chars: Vec<char> = s.chars().collect();
                        Ok(Value::str(chars[norm_index(&idx, chars.len())?].to_string()))
                    }
                    Value::Map(m) => {
                        let k = key_of(&idx)?;
                        Ok(m.borrow().get(&k).cloned().unwrap_or(Value::Nil))
                    }
                    other => Err(format!("cannot index a {}", other.type_name())),
                }
            }
            Expr::Call(f, args) => {
                let fv = self.eval(f, env)?;
                let mut av = Vec::with_capacity(args.len());
                for a in args {
                    av.push(self.eval(a, env)?);
                }
                self.call_value(&fv, av)
            }
            Expr::Lambda(def) => Ok(Value::Func(Rc::new(Closure { def: def.clone(), env: env.clone() }))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(src: &str) -> String {
        let src = src.to_string();
        // Same large stack the real binary uses, so deep recursion hits our limit, not the OS's.
        std::thread::Builder::new()
            .stack_size(512 * 1024 * 1024)
            .spawn(move || {
                let mut it = Interp::new();
                it.capture = Some(String::new());
                if let Err(e) = it.run(&src) {
                    return format!("ERR: {e}");
                }
                it.capture.unwrap().trim_end().to_string()
            })
            .unwrap()
            .join()
            .unwrap()
    }

    #[test]
    fn arithmetic_and_precedence() {
        assert_eq!(run("print(1 + 2 * 3 ^ 2);"), "19");
        assert_eq!(run("print(-2 ^ 2);"), "-4");
        assert_eq!(run("let x = 3; print(2x^2);"), "18");
        assert_eq!(run("print(7 % 3, -7 % 3);"), "1 2");
    }

    #[test]
    fn nested_lists_unbounded() {
        assert_eq!(run("let a = [[1,2],[3,[4,5]]]; print(a[1][1][0], len(a));"), "4 2");
        assert_eq!(run("let m = []; for i in range(0, 100000) { push(m, [i, [i]]); } print(len(m), m[99999][1][0]);"), "100000 99999");
        assert_eq!(run("let a = [[0,0],[0,0]]; a[1][0] = 7; print(a);"), "[[0, 0], [7, 0]]");
    }

    #[test]
    fn broadcasting() {
        assert_eq!(run("print([1,2,3] * 2 + [10,20,30]);"), "[12, 24, 36]");
        assert_eq!(run("print(sqrt([4, 9, [16]]));"), "[2, 3, [4]]");
    }

    #[test]
    fn closures_and_recursion() {
        assert_eq!(run("fn fib(n) { if n < 2 { return n; } return fib(n-1) + fib(n-2); } print(fib(20));"), "6765");
        assert_eq!(run("fn mk(k) { return |x| x + k; } let f = mk(5); print(f(1), map(f, [1,2]));"), "6 [6, 7]");
        assert_eq!(run("fn counter() { let c = 0; return fn() { c += 1; return c; }; } let n = counter(); n(); print(n());"), "2");
    }

    #[test]
    fn control_flow_and_maps() {
        assert_eq!(run("let s = 0; for i in range(10) { if i == 3 { continue; } if i == 6 { break; } s += i; } print(s);"), "12");
        assert_eq!(run("let m = {a: 1, \"b\": [2]}; m[\"c\"] = 3; print(keys(m), m[\"b\"][0]);"), "[\"a\", \"b\", \"c\"] 2");
        assert_eq!(run("let i = 0; while i < 5 { i += 2; } print(i);"), "6");
    }

    #[test]
    fn strings() {
        assert_eq!(run("print(\"a\" + 1 + \"b\", upper(\"hi\"), split(\"a,b\", \",\"));"), "a1b HI [\"a\", \"b\"]");
    }

    #[test]
    fn file_io() {
        let p = std::env::temp_dir().join("gepacs_test_io.txt");
        let src = format!(
            "write_file(\"{0}\", \"x\\ny\"); append_file(\"{0}\", \"\\nz\"); print(lines(\"{0}\"), exists(\"{0}\")); remove_file(\"{0}\"); print(exists(\"{0}\"));",
            p.display()
        );
        assert_eq!(run(&src), "[\"x\", \"y\", \"z\"] true\nfalse");
    }

    #[test]
    fn errors_are_reported() {
        assert!(run("print(undefined_thing);").starts_with("ERR: undefined variable"));
        assert!(run("let a = [1]; print(a[5]);").contains("out of range"));
        assert!(run("fn f(n) { return f(n+1); } f(0);").contains("stack overflow"));
        assert!(run("let = 3;").starts_with("ERR: line 1"));
    }

    #[test]
    fn plot_statement_and_fast_path() {
        let mut it = Interp::new();
        it.run("let a = 2; plot a*sin(x)+x^2, cos(x); plot(|x| abs(x)); plot(|x| len([x]));").unwrap();
        let kinds: Vec<bool> = it
            .scene
            .items
            .iter()
            .map(|i| matches!(i, crate::scene::Item::Func { f: crate::scene::Callable::Fast(_), .. }))
            .collect();
        assert_eq!(kinds, vec![true, true, true, false]);
    }

    #[test]
    fn live_preview_guards() {
        let mut it = Interp::new();
        it.capture = Some(String::new());
        it.allow_side_effects = false;
        let e = it.run("write_file(\"/tmp/should_not_exist_gl.txt\", \"x\");").unwrap_err();
        assert!(e.contains("Ctrl+Enter"));
        assert!(!std::path::Path::new("/tmp/should_not_exist_gl.txt").exists());
        let mut it = Interp::new();
        it.deadline = Some(std::time::Instant::now() + std::time::Duration::from_millis(50));
        let e = it.run("while true { }").unwrap_err();
        assert!(e.contains("time limit"));
        // deep recursion needs the big stack the real binary uses
        std::thread::Builder::new()
            .stack_size(512 * 1024 * 1024)
            .spawn(|| {
                let mut it = Interp::new();
                it.deadline = Some(std::time::Instant::now() + std::time::Duration::from_millis(50));
                assert!(it.run("fn f(n) { return f(n + 1); } f(0);").is_err());
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn backtick_comments_and_dot_access() {
        assert_eq!(run("print(1); `a comment\nover two lines` print(2); // line\nprint(3); # also\nprint(4);"), "1\n2\n3\n4");
        assert!(run("print(1); `never closed").contains("unterminated comment"));
        assert_eq!(run("let s = \"a`b\"; print(s);"), "a`b");
        assert_eq!(run("let m = {a: {b: 5}}; m.a.b = 6; m.c = [1, 2]; print(m.a.b, len(m.a), m.c[1]); print(1.5 + .5);"), "6 1 2\n2");
    }

    #[test]
    fn string_functions() {
        assert_eq!(run("print(format(\"{} + {.2} = {}  {{ok}}\", 1, 2.5, \"x\"));"), "1 + 2.50 = x  {ok}");
        assert!(run("print(format(\"{}\"));").contains("not enough"));
        assert_eq!(run("print(find(\"hello\", \"ll\"), find(\"hello\", \"z\"), count(\"banana\", \"an\"), repeat(\"ab\", 3));"), "2 -1 2 ababab");
        assert_eq!(run("print(pad_left(\"7\", 3, \"0\") + \"|\" + pad_right(\"ab\", 4) + \"|\", ord(\"A\"), chr(98), reverse(\"abc\"), slice(\"abcdef\", 1, -1));"), "007|ab  | 65 b cba bcde");
    }

    fn run_in(dir: &std::path::Path, src: &str) -> String {
        let (dir, src) = (dir.to_path_buf(), src.to_string());
        std::thread::Builder::new()
            .stack_size(64 * 1024 * 1024)
            .spawn(move || {
                let mut it = Interp::new();
                it.capture = Some(String::new());
                it.base_dir = dir;
                match it.run(&src) {
                    Ok(()) => it.capture.unwrap().trim_end().to_string(),
                    Err(e) => format!("ERR: {e}"),
                }
            })
            .unwrap()
            .join()
            .unwrap()
    }

    #[test]
    fn imports() {
        let dir = std::env::temp_dir().join(format!("gepacs_import_test_{}", std::process::id()));
        std::fs::create_dir_all(dir.join("lib")).unwrap();
        std::fs::write(dir.join("util.gl"), "print(\"loading util\");\nlet k = 21;\nfn double(x) { return x * 2 + zero(); }\nfn zero() { return 0; }\nlet hidden_call = double(1);").unwrap();
        std::fs::write(dir.join("lib/deep.gl"), "import \"../util\" as u;\nfn quad(x) { return u.double(u.double(x)); }").unwrap();
        std::fs::write(dir.join("a.gl"), "import \"b\" as b;").unwrap();
        std::fs::write(dir.join("b.gl"), "import \"a\" as a;").unwrap();
        // module sees pi, runs once, is cached, keeps its own scope
        assert_eq!(
            run_in(&dir, "import \"util\" as u; import \"util\"; import \"lib/deep\" as d; print(u.double(u.k), util.k, d.quad(5), round(pi * 100) / 100);"),
            "loading util\n42 21 20 3.14"
        );
        // names in the module are not leaked into the importer
        assert!(run_in(&dir, "import \"util\" as u; print(k);").contains("undefined variable 'k'"));
        assert!(run_in(&dir, "import \"a\" as a;").contains("circular import"));
        assert!(run_in(&dir, "import \"nope\" as n;").contains("cannot read"));
        assert!(run_in(&dir, "import 5;").contains("quoted file name"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn scene_of(src: &str) -> Interp {
        let mut it = Interp::new();
        it.run(src).unwrap();
        it
    }

    #[test]
    fn equations_in_plot_and_implicit() {
        use crate::scene::{Callable, Item};
        // statement forms and lambda form all become implicit curves; `plot y = ...` stays a function plot
        let it = scene_of("x^2 = y^x; implicit x^2 = y^x; plot x^2 + y^2 = 25; implicit(|x, y| x^2 = y^x); implicit x - y; plot y = x^2;");
        let kinds: Vec<&str> = it.scene.items.iter().map(|i| match i {
            Item::Implicit { f: Callable::Fast(_), .. } => "implicit-fast",
            Item::Func { f: Callable::Fast(_), .. } => "func-fast",
            _ => "other",
        }).collect();
        assert_eq!(kinds, vec!["implicit-fast", "implicit-fast", "implicit-fast", "implicit-fast", "implicit-fast", "func-fast"]);
    }

    #[test]
    fn implicit_equation_actually_draws() {
        let mut it = scene_of("implicit x^2 = y^x; view(-5, 5, -5, 5);");
        let v = it.scene.view.unwrap();
        let cmds = crate::render::tessellate(&mut it, v, 800, 600);
        let segs: usize = cmds.iter().map(|c| if let crate::render::Prim::Segs { segs: s, .. } = c { s.len() } else { 0 }).sum();
        assert!(segs > 100, "expected a drawn curve, got {segs} segments");
    }

    #[test]
    fn list_valued_plots_draw_one_curve_per_element() {
        use crate::scene::{Callable, Item};
        // a*x with a = [1,2,3,4]: four fast curves, each with its own constant
        let it = scene_of("let a = [1, 2, 3, 4]; plot a*x;");
        assert_eq!(it.scene.items.len(), 4);
        assert!(it.scene.items.iter().all(|i| matches!(i, Item::Func { f: Callable::Fast(_), .. })));
        let mut it = it;
        let v = crate::scene::View { xmin: -1.0, xmax: 1.0, ymin: -5.0, ymax: 5.0 };
        let cmds = crate::render::tessellate(&mut it, v, 100, 100);
        let ends: Vec<f64> = cmds.iter().filter_map(|c| if let crate::render::Prim::Line { pts: p, .. } = c { Some(crate::render::Map::new(v, 100.0, 100.0, false, false).wy(p.last().unwrap().1)) } else { None }).collect();
        assert_eq!(ends.len(), 4);
        for (i, e) in ends.iter().enumerate() {
            assert!((e - (i as f64 + 1.0)).abs() < 1e-9, "curve {i} ends at {e}");
        }
        // expressions around the list work too, mismatched lengths are reported
        assert_eq!(scene_of("let a = [1, 2]; let b = [3, 4]; plot a*sin(x) + b;").scene.items.len(), 2);
        let mut bad = Interp::new();
        assert!(bad.run("let a = [1, 2]; let b = [1, 2, 3]; plot a*x + b;").unwrap_err().contains("different lengths"));
        // a list literal in the body falls back to the interpreter and still draws two curves
        let mut it = scene_of("plot [x, 2*x];");
        assert_eq!(it.scene.items.len(), 1);
        let cmds = crate::render::tessellate(&mut it, v, 100, 100);
        assert_eq!(cmds.iter().filter(|c| matches!(c, crate::render::Prim::Line { .. })).count(), 2);
    }
}

#[cfg(test)]
mod ticker_tests {
    use super::*;

    #[test]
    fn ticker_advances_state_and_resets_dynamic_items() {
        let mut it = Interp::new();
        it.run("let n = 0; plot x; fn step(dt) { n += 1; points([[n, n]], \"red\"); } ticker(step, 30);").unwrap();
        assert_eq!(it.static_items, 1);
        for _ in 0..5 {
            it.tick(0.5).unwrap();
        }
        assert_eq!(it.scene.items.len(), 2, "only the latest frame's items are kept");
        assert_eq!(it.globals.get("n").map(|v| matches!(v, Value::Num(n) if n == 5.0)), Some(true));
        assert!((it.sim_time - 2.5).abs() < 1e-12);
    }

    #[test]
    fn ticker_accepts_zero_arg_step_and_stops_on_error() {
        let mut it = Interp::new();
        it.run("let n = 0; ticker(fn() { n += 1; }, 10);").unwrap();
        it.tick(0.1).unwrap();
        assert!(it.ticker.is_some());
        it.run("ticker(fn(dt) { return missing_var; }, 10);").unwrap();
        assert!(it.tick(0.1).is_err());
        assert!(it.ticker.is_none(), "a failing step stops the simulation");
        assert!(Interp::new().run("ticker(5);").is_err());
        let mut it = Interp::new();
        it.run("ticker(fn(dt) { stop_ticker(); }, 10);").unwrap();
        it.tick(0.1).unwrap();
        assert!(it.ticker.is_none());
    }
}

#[cfg(test)]
mod style_tests {
    use super::*;
    use crate::render::{layout, paint, Prim};
    use crate::scene::{Color, Item, View};

    fn run(src: &str) -> Interp {
        let mut it = Interp::new();
        it.run(src).unwrap();
        it
    }
    fn pixel(cv: &crate::render::Canvas, x: usize, y: usize) -> (u8, u8, u8) {
        let i = (y * cv.w + x) * 3;
        (cv.px[i], cv.px[i + 1], cv.px[i + 2])
    }
    const V: View = View { xmin: -5.0, xmax: 5.0, ymin: -5.0, ymax: 5.0 };

    #[test]
    fn plot_statement_takes_color_width_alpha() {
        let it = run("plot sin(x), \"red\", 4, 0.5; plot x, rgb(10, 20, 30); plot x^2, {color: \"#00ff00\", width: 3};");
        let st: Vec<_> = it.scene.items.iter().map(|i| if let Item::Func { style, .. } = i { *style } else { panic!() }).collect();
        assert_eq!(st.len(), 3);
        assert_eq!((st[0].color, st[0].width, st[0].alpha), (Some(Color(199, 68, 64)), Some(4.0), 0.5));
        assert_eq!(st[1].color, Some(Color(10, 20, 30)));
        assert_eq!((st[2].color, st[2].width), (Some(Color(0, 255, 0)), Some(3.0)));
        // two plots in one statement are still two plots (a number after a function is a function)
        assert_eq!(run("plot x, 2*x;").scene.items.len(), 2);
        assert_eq!(run("plot x, \"red\", 2, 2*x;").scene.items.len(), 2);
    }

    #[test]
    fn rgba_hsl_and_hex_variants() {
        let mut it = Interp::new();
        assert_eq!(it.run_repl("rgb(255, 128, 0)").unwrap().unwrap().display(), "#ff8000");
        assert_eq!(it.run_repl("rgba(1, 2, 3, 0.25)").unwrap().unwrap().display(), "rgba(1,2,3,0.25)");
        assert_eq!(it.run_repl("hsl(0, 1, 0.5)").unwrap().unwrap().display(), "#ff0000");
        assert_eq!(Color::parse_alpha("#f80"), Some((Color(255, 136, 0), None)));
        let (c, a) = Color::parse_alpha("#ff000080").unwrap();
        assert_eq!(c, Color(255, 0, 0));
        assert!((a.unwrap() - 128.0 / 255.0).abs() < 1e-9);
        let it = run("plot x, rgba(0, 0, 255, 0.4);");
        if let Item::Func { style, .. } = &it.scene.items[0] {
            assert_eq!((style.color, style.alpha), (Some(Color(0, 0, 255)), 0.4));
        }
        assert!(Interp::new().run("plot x, \"nonsense\";").is_err());
    }

    #[test]
    fn inequality_fills_region_and_later_fills_are_on_top() {
        let mut it = run("x < 2, \"red\", 1; y > 0 && x > -1, \"blue\", 1; background(\"white\");");
        assert_eq!(it.scene.items.len(), 2);
        assert!(matches!(it.scene.items[0], Item::Region { .. }));
        let cv = paint(&layout(&mut it, V, 100, 100));
        // world (0,-3): only x<2 -> red.  (0,3): both -> blue (written later, on top)
        assert_eq!(pixel(&cv, 50, 80), (199, 68, 64));
        assert_eq!(pixel(&cv, 50, 20), (45, 112, 179));
        // world (4,-3): neither -> background
        assert_eq!(pixel(&cv, 85, 85), (255, 255, 255));
        // chained comparison + opacity blends with what is below
        let mut it = run("-1 < x < 1, \"black\", 0.5;");
        let cv = paint(&layout(&mut it, V, 100, 100));
        let c = pixel(&cv, 55, 75);
        assert!(c.0 > 100 && c.0 < 160, "half-transparent black over white, got {c:?}");
        assert_eq!(pixel(&cv, 85, 75), (255, 255, 255));
    }

    #[test]
    fn regions_work_with_slow_conditions_and_the_keyword_forms() {
        let mut it = run("fn inside(x, y) { return x*x + y*y < 9; } region(inside, \"green\", 1); not x > 0 and y > 0, \"gray\", 0.5;");
        assert_eq!(it.scene.items.len(), 2);
        let cv = paint(&layout(&mut it, V, 100, 100));
        assert_eq!(pixel(&cv, 50, 60), (56, 140, 70));
    }

    #[test]
    fn background_grid_modes_ticks_and_text() {
        let mut it = run("background(\"black\"); grid(\"none\"); axes(false);");
        let cv = paint(&layout(&mut it, V, 60, 60));
        assert!(cv.px.iter().all(|b| *b == 0), "black background, nothing else");
        let mut it = run("grid(\"polar\");");
        let n = layout(&mut it, V, 200, 200).prims.iter().filter(|p| matches!(p, Prim::Line { .. })).count();
        assert!(n >= 5, "polar rings are drawn ({n})");
        assert!(matches!(layout(&mut run("grid(\"log\");"), View { xmin: 1.0, xmax: 1000.0, ymin: 1.0, ymax: 1000.0 }, 200, 200).prims[0], Prim::Segs { .. }));
        // ticks(false) removes the labels, ticks("y", false) only the y ones
        let texts = |src: &str| layout(&mut run(src), V, 300, 300).prims.iter().filter(|p| matches!(p, Prim::Text { .. })).count();
        let all = texts("plot x;");
        assert!(all > 4);
        assert_eq!(texts("ticks(false);"), 0);
        assert!(texts("ticks(\"y\", false);") < all && texts("ticks(\"y\", false);") > 0);
        // text and hud become Text prims; world text moves with the view, hud does not
        let mut it = run("text(1, 2, \"hi\", 20, \"red\"); hud(10, 10, \"hud\", {size: 16, anchor: \"left\"});");
        let p = layout(&mut it, V, 100, 100).prims;
        let texts: Vec<_> = p.iter().filter_map(|p| if let Prim::Text { s, x, y, .. } = p { Some((s.clone(), *x, *y)) } else { None }).collect();
        assert!(texts.iter().any(|(s, x, y)| s == "hi" && (*x - 60.0).abs() < 1e-9 && (*y - 30.0).abs() < 1e-9));
        assert!(texts.iter().any(|(s, x, _)| s == "hud" && *x == 10.0));
        assert!(Interp::new().run("grid(\"bogus\");").is_err());
        assert!(Interp::new().run("text(0, 0, \"a\", -3);").is_err());
    }

    #[test]
    fn text_is_drawn_and_log_axes_map_decades_evenly() {
        let mut it = run("axes(false); grid(false); text(0, 0, \"HELLO\", 28, \"red\", \"center\");");
        let cv = paint(&layout(&mut it, V, 200, 200));
        let reds = cv.px.chunks(3).filter(|p| p[0] > 150 && p[1] < 120).count();
        assert!(reds > 60, "text pixels drawn ({reds})");
        let m = crate::render::Map::new(View { xmin: 1.0, xmax: 1000.0, ymin: 1.0, ymax: 1000.0 }, 300.0, 300.0, true, true);
        assert!((m.px(10.0) - 100.0).abs() < 1e-9 && (m.px(100.0) - 200.0).abs() < 1e-9);
        assert!((m.wx(m.px(37.0)) - 37.0).abs() < 1e-9);
        // a power law is a straight line on log-log axes
        let mut it = run("grid(\"log\"); view(1, 1000, 1, 1000000); plot x^2;");
        let v = it.scene.view.unwrap();
        let p = layout(&mut it, v, 300, 300).prims;
        let line = p.iter().find_map(|p| if let Prim::Line { pts, .. } = p { Some(pts.clone()) } else { None }).unwrap();
        let (a, b, c) = (line[10], line[line.len() / 2], line[line.len() - 10]);
        let slope = |p: (f64, f64), q: (f64, f64)| (q.1 - p.1) / (q.0 - p.0);
        assert!((slope(a, b) - slope(b, c)).abs() < 1e-6);
    }

    #[test]
    fn sliders_define_variables_and_remember_values() {
        let mut it = Interp::new();
        it.run("let a = slider(0, 10, 2.5); let b = slider(\"b\", -1, 1); slider(\"c\", 0, 100, 50, 5);").unwrap();
        assert_eq!(it.sliders.len(), 3);
        assert_eq!(it.sliders[0].name, "a");
        assert_eq!(it.globals.get("a").map(|v| v.display()), Some("2.5".into()));
        assert_eq!(it.globals.get("b").map(|v| v.display()), Some("-1".into()));
        assert_eq!(it.globals.get("c").map(|v| v.display()), Some("50".into()));
        // remembered values win over defaults, are clamped and snapped to the step
        let mut it = Interp::new();
        it.slider_values.insert("a".into(), 99.0);
        it.slider_values.insert("c".into(), 37.0);
        it.run("let a = slider(0, 10, 2.5); slider(\"c\", 0, 100, 50, 5); plot a*x + c;").unwrap();
        assert_eq!(it.globals.get("a").map(|v| v.display()), Some("10".into()));
        assert_eq!(it.globals.get("c").map(|v| v.display()), Some("35".into()));
        assert!(Interp::new().run("slider(\"a\", 5, 1);").is_err());
    }

    #[test]
    fn keypad_keys_type_characters() {
        use crate::x11::kp_to_ascii;
        assert_eq!(kp_to_ascii(0xffaa), '*' as u32);
        assert_eq!(kp_to_ascii(0xffab), '+' as u32);
        assert_eq!(kp_to_ascii(0xffad), '-' as u32);
        assert_eq!(kp_to_ascii(0xffaf), '/' as u32);
        assert_eq!(kp_to_ascii(0xffb7), '7' as u32);
        assert_eq!(kp_to_ascii(0xff0d), 0xff0d);
    }

    #[test]
    fn scoping_rules() {
        // functions assign to the nearest enclosing variable; let creates a new local
        let mut it = Interp::new();
        it.run("let g = 1; fn bump() { g += 1; } bump(); bump(); fn shadow() { let g = 100; g += 1; return g; } let s = shadow(); if true { let g = 50; } let t = 0; for i in range(3) { t += i; }").unwrap();
        let get = |n: &str| it.globals.get(n).unwrap().display();
        assert_eq!(get("g"), "3");
        assert_eq!(get("s"), "101");
        assert_eq!(get("t"), "3");
    }

    #[test]
    fn random_family() {
        let mut it = Interp::new();
        it.run("seed(42); let a = random(); seed(42); let b = random(); seed(7); let c = random();").unwrap();
        let g = |n: &str| it.globals.get(n).unwrap().display();
        assert_eq!(g("a"), g("b"), "same seed, same numbers");
        assert_ne!(g("a"), g("c"));
        let mut it = Interp::new();
        it.run("let ok = true; let hits = [0, 0, 0, 0, 0, 0]; let sum = 0; for i in range(6000) { let r = random(10, 20); if r < 10 || r >= 20 { ok = false; } let d = randint(1, 6); hits[d - 1] += 1; sum += normal(5, 2); } let m = sum / 6000;").unwrap();
        assert_eq!(it.globals.get("ok").unwrap().display(), "true");
        let hits = it.globals.get("hits").unwrap();
        if let Value::List(l) = hits {
            for v in l.borrow().iter() {
                if let Value::Num(n) = v {
                    assert!(*n > 800.0 && *n < 1200.0, "each die face about 1000 times, got {n}");
                }
            }
        }
        if let Value::Num(m) = it.globals.get("m").unwrap() {
            assert!((m - 5.0).abs() < 0.2, "normal(5, 2) averages near 5, got {m}");
        }
        assert!(Interp::new().run("randint(5, 1);").is_err());
    }

    #[test]
    fn polygon_fills_outlines_and_validates() {
        let mut it = run("polygon([[-3, -3], [3, -3], [3, 3], [-3, 3]], \"blue\", 1, 2);");
        assert!(matches!(it.scene.items[0], Item::Polygon { fill, .. } if fill == 1.0));
        let plan = layout(&mut it, V, 100, 100);
        assert!(plan.prims.iter().any(|p| matches!(p, Prim::Fill { .. })));
        let cv = paint(&plan);
        // inside (off the grid lines) is filled blue, outside is background
        assert_eq!(pixel(&cv, 50, 44), (45, 112, 179));
        assert_ne!(pixel(&cv, 5, 44), (45, 112, 179));
        // concave star-shaped polygon: the notch stays empty
        let mut it = run("polygon([[-4,-4],[4,-4],[4,4],[0,0],[-4,4]], \"red\", 1);");
        let cv = paint(&layout(&mut it, V, 100, 100));
        assert_eq!(pixel(&cv, 15, 25), (199, 68, 64));
        assert_ne!(pixel(&cv, 55, 15), (199, 68, 64), "the notch stays empty");
        // fill 0 = outline only
        let mut it = run("polygon([[-3,-3],[3,-3],[0,3]], \"blue\", 0);");
        assert!(!layout(&mut it, V, 100, 100).prims.iter().any(|p| matches!(p, Prim::Fill { .. })));
        let mut it = Interp::new();
        assert!(it.run("polygon(5);").is_err());
        assert!(it.run("polygon([[0,0],[1,1],[1,0]], \"red\", 0.5, -1);").is_err());
    }

    #[test]
    fn polygon_module_geometry() {
        let dir = std::env::temp_dir().join("gl_polygon_mod_test");
        std::fs::create_dir_all(dir.join("lib")).unwrap();
        std::fs::copy("examples/lib/polygon.gl", dir.join("lib/polygon.gl")).unwrap();
        let mut it = Interp::new();
        it.base_dir = dir;
        it.run("import \"lib/polygon\" as poly;
            let tri = [[0, 0], [4, 0], [0, 3]];
            let ok = poly.area(tri) == 6 and poly.perimeter(tri) == 12 and poly.inside(tri, 1, 1) and not poly.inside(tri, 3, 3);
            let c = poly.centroid(tri);
            let ok2 = abs(c[0] - 4 / 3) < 1e-9 and abs(c[1] - 1) < 1e-9;
            let hex = poly.regular(6, 0, 0, 1, 0);
            let ok3 = len(hex) == 6 and abs(poly.area(hex) - 3 * sqrt(3) / 2) < 1e-9;
            let moved = poly.translate(tri, 1, 1);
            let ok4 = moved[0][0] == 1 and abs(poly.area(poly.scale(tri, 2, 0, 0)) - 24) < 1e-9 and abs(poly.area(poly.rotate(tri, 1, 2, 2)) - 6) < 1e-9;
            poly.draw(poly.star(5, 0, 0, 2, 1, 0), \"red\", 0.5);
            poly.draw_regular(5, 0, 0, 1, \"blue\");").unwrap();
        for k in ["ok", "ok2", "ok3", "ok4"] {
            assert!(it.globals.get(k).unwrap().truthy(), "{k}");
        }
        assert_eq!(it.scene.items.len(), 2);
    }

    #[test]
    fn image_heat_map() {
        // 2 x 2 grid over [-4, 4]^2, row 0 at the bottom: bottom-left is the minimum (gray: black)
        let mut it = run("image([[0, 1], [1, 0.5]], -4, -4, 4, 4, \"gray\", 0, 1, 1, false);");
        let cv = paint(&layout(&mut it, V, 100, 100));
        assert_eq!(pixel(&cv, 22, 77), (0, 0, 0), "bottom-left cell = lo");
        assert_eq!(pixel(&cv, 77, 77), (255, 255, 255), "bottom-right cell = hi");
        assert_eq!(pixel(&cv, 22, 22), (255, 255, 255), "top-left cell = hi");
        let c = pixel(&cv, 77, 22);
        assert!(c.0 > 120 && c.0 < 135, "top-right cell = 0.5 -> mid grey");
        // nan cells are transparent; flat form agrees with the nested form
        let mut it = run("image_flat([nan, 1, 1, nan], 2, -4, -4, 4, 4, \"gray\", 0, 1, 1, false);");
        let cv = paint(&layout(&mut it, V, 100, 100));
        assert_ne!(pixel(&cv, 22, 77), (0, 0, 0));
        assert_eq!(pixel(&cv, 77, 77), (255, 255, 255));
        let svg = crate::render::render_svg(&mut it);
        assert!(svg.contains("fill=\"#ffffff\""));
        // smooth sampling blends neighbours, and errors are reported
        let mut it = run("image([[0, 1]], -4, -4, 4, 4, \"gray\", 0, 1);");
        let cv = paint(&layout(&mut it, V, 100, 100));
        assert!(pixel(&cv, 50, 50).0 > 100 && pixel(&cv, 50, 50).0 < 160);
        let mut it = Interp::new();
        assert!(it.run("image([[1, 2], [3]], 0, 0, 1, 1);").is_err());
        assert!(it.run("image([[1]], 0, 0, 1, 1, \"nope\");").is_err());
        assert!(it.run("image_flat([1, 2, 3], 2, 0, 0, 1, 1);").is_err());
    }

    #[test]
    fn wave_builtins_run_on_the_gpu_when_there_is_one() {
        let mut it = Interp::new();
        it.run("let N = 40; let dx = 0.5; let dt = 0.02;
            let re = fill(N * N, 0); let im = fill(N * N, 0); let V = fill(N * N, 0); let wall = fill(N * N, 0);
            for j in range(0, N) { for i in range(0, N) {
                let x = i * dx - 10; let y = j * dx - 10; let g = exp(-(x * x + y * y) / 2);
                re[j * N + i] = g * cos(x); im[j * N + i] = g * sin(x);
            } }
            let s = 0; for n in range(0, N * N) { s += re[n] * re[n] + im[n] * im[n]; }
            let c = 1 / sqrt(s * dx * dx);
            for n in range(0, N * N) { re[n] = re[n] * c; im[n] = im[n] * c; }
            let ok = wave_init(re, im, V, wall, N, dx, dt);
            let p0 = 0; let p1 = 0; let n_re = 0;
            if ok { p0 = wave_norm(); wave_step(50); p1 = wave_norm(); wave_image(-10, -10, 10, 10, \"inferno\", 0, 0.1); n_re = len(wave_get()[0]); }")
            .unwrap();
        if !it.globals.get("ok").unwrap().truthy() {
            eprintln!("(no GPU / software GL here: wave test skipped)");
            return;
        }
        let num = |k: &str| to_f(&it.globals.get(k).unwrap()).unwrap();
        assert!((num("p0") - 1.0).abs() < 1e-6);
        assert!((num("p1") - 1.0).abs() < 2e-3, "probability is conserved: {}", num("p1"));
        assert_eq!(num("n_re"), 1600.0);
        assert!(matches!(it.scene.items.last(), Some(Item::Image { nx: 40, ny: 40, .. })));
        assert!(it.run("wave_init([1, 2], [1, 2], [1, 2], [1, 2], 3, 1, 1);").is_err(), "nx must divide the size");
        assert!(it.run("wave_init([1,2,3,4], [1,2,3,4], [1,2,3,4], [1,2,3], 2, 1, 1);").is_err(), "grids must have equal sizes");
    }
}

#[cfg(test)]
mod input_builtin_tests {
    use super::*;

    #[test]
    fn input_builtins_read_the_state_and_validate_arguments() {
        let mut it = Interp::new();
        it.input.mouse = (1.5, -2.0);
        it.input.buttons = 0b100;
        it.input.keys.insert("space".into());
        it.input.pressed.insert("up".into());
        it.run("let a = mouse_x(); let b = mouse_y(); let p = mouse_pos(); let r = mouse_down(3); let l = mouse_down();\n\
                let s = key_down(\" \"); let u = key_pressed(\"Up\"); let n = key_down(\"w\"); let ks = keys_down();").unwrap();
        let g = |n: &str| it.globals.get(n).unwrap().repr();
        assert_eq!((g("a").as_str(), g("b").as_str()), ("1.5", "-2"));
        assert_eq!(g("p"), "[1.5, -2]");
        assert_eq!((g("r").as_str(), g("l").as_str()), ("true", "false"));
        assert_eq!((g("s").as_str(), g("u").as_str(), g("n").as_str()), ("true", "true", "false"));
        assert_eq!(g("ks"), "[\"space\"]");
        assert!(it.input.used_mouse && it.input.used_keys);
        assert!(Interp::new().run("mouse_down(7);").is_err());
        assert!(Interp::new().run("key_down(5);").is_err());
        assert!(Interp::new().run("mouse_x(1);").is_err());
    }
}
