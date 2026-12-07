use crate::ast::*;
use crate::lexer::{lex, Tok, Token};
use std::rc::Rc;

type Res<T> = Result<T, String>;

const KEYWORDS: &[&str] = &[
    "let", "fn", "if", "else", "while", "for", "in", "return", "break", "continue", "plot", "import",
    "true", "false", "nil", "and", "or", "not",
];

pub fn parse(src: &str) -> Res<Vec<Stmt>> {
    let mut p = Parser { t: lex(src)?, p: 0 };
    let mut out = Vec::new();
    while *p.peek() != Tok::Eof {
        out.push(p.stmt()?);
    }
    Ok(out)
}

struct Parser {
    t: Vec<Token>,
    p: usize,
}

impl Parser {
    fn peek(&self) -> &Tok {
        &self.t[self.p].tok
    }
    fn peek_at(&self, n: usize) -> &Tok {
        &self.t[(self.p + n).min(self.t.len() - 1)].tok
    }
    fn line(&self) -> usize {
        self.t[self.p].line
    }
    fn bump(&mut self) -> Tok {
        let t = self.t[self.p].tok.clone();
        if self.p < self.t.len() - 1 {
            self.p += 1;
        }
        t
    }
    fn is_p(&self, s: &str) -> bool {
        matches!(self.peek(), Tok::P(x) if *x == s)
    }
    fn eat_p(&mut self, s: &str) -> bool {
        if self.is_p(s) {
            self.bump();
            true
        } else {
            false
        }
    }
    fn expect_p(&mut self, s: &str) -> Res<()> {
        if self.eat_p(s) {
            Ok(())
        } else {
            Err(format!("line {}: expected '{}', found {}", self.line(), s, self.describe()))
        }
    }
    fn describe(&self) -> String {
        match self.peek() {
            Tok::Num(n) => format!("number {n}"),
            Tok::Str(_) => "string".into(),
            Tok::Ident(i) => format!("'{i}'"),
            Tok::P(p) => format!("'{p}'"),
            Tok::Eof => "end of input".into(),
        }
    }
    fn is_kw(&self, s: &str) -> bool {
        matches!(self.peek(), Tok::Ident(x) if x == s)
    }
    fn eat_kw(&mut self, s: &str) -> bool {
        if self.is_kw(s) {
            self.bump();
            true
        } else {
            false
        }
    }
    fn ident(&mut self) -> Res<String> {
        match self.peek().clone() {
            Tok::Ident(n) if !KEYWORDS.contains(&n.as_str()) => {
                self.bump();
                Ok(n)
            }
            _ => Err(format!("line {}: expected a name, found {}", self.line(), self.describe())),
        }
    }

    fn block(&mut self) -> Res<Vec<Stmt>> {
        self.expect_p("{")?;
        let mut out = Vec::new();
        while !self.is_p("}") {
            if *self.peek() == Tok::Eof {
                return Err(format!("line {}: missing '}}'", self.line()));
            }
            out.push(self.stmt()?);
        }
        self.expect_p("}")?;
        Ok(out)
    }

    fn end_stmt(&mut self) -> Res<()> {
        if self.eat_p(";") || self.is_p("}") || *self.peek() == Tok::Eof {
            Ok(())
        } else {
            Err(format!("line {}: expected ';', found {}", self.line(), self.describe()))
        }
    }

    fn params(&mut self, close: &str) -> Res<Vec<String>> {
        let mut ps = Vec::new();
        while !self.is_p(close) {
            ps.push(self.ident()?);
            if !self.eat_p(",") {
                break;
            }
        }
        self.expect_p(close)?;
        Ok(ps)
    }

    fn stmt(&mut self) -> Res<Stmt> {
        if self.eat_kw("import") {
            let line = self.line();
            let path = match self.bump() {
                Tok::Str(p) => p,
                _ => return Err(format!("line {line}: import expects a quoted file name, e.g. import \"utils\" as u;")),
            };
            let alias = if matches!(self.peek(), Tok::Ident(a) if a == "as") {
                self.bump();
                self.ident()?
            } else {
                let stem = std::path::Path::new(&path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                let ok = !stem.is_empty() && !stem.chars().next().unwrap().is_ascii_digit() && stem.chars().all(|c| c.is_alphanumeric() || c == '_');
                if !ok || KEYWORDS.contains(&stem.as_str()) {
                    return Err(format!("line {line}: '{path}' is not a valid name, write: import \"{path}\" as name;"));
                }
                stem
            };
            self.end_stmt()?;
            return Ok(Stmt::Import { path, alias });
        }
        if self.eat_kw("let") {
            let n = self.ident()?;
            self.expect_p("=")?;
            let mut e = self.expr()?;
            self.end_stmt()?;
            // `let a = slider(min, max, ...)` names the slider after the variable
            if let Expr::Call(f, args) = &mut e {
                if matches!(&**f, Expr::Var(v) if v == "slider") && !matches!(args.first(), Some(Expr::Str(_))) {
                    args.insert(0, Expr::Str(n.clone()));
                }
            }
            return Ok(Stmt::Let(n, e));
        }
        if self.is_kw("fn") && matches!(self.peek_at(1), Tok::Ident(_)) {
            self.bump();
            let name = self.ident()?;
            self.expect_p("(")?;
            let params = self.params(")")?;
            let body = self.block()?;
            return Ok(Stmt::Fn(Rc::new(LambdaDef { name, params, body })));
        }
        if self.eat_kw("if") {
            let mut arms = Vec::new();
            let c = self.expr()?;
            arms.push((c, self.block()?));
            let mut els = None;
            while self.eat_kw("else") {
                if self.eat_kw("if") {
                    let c = self.expr()?;
                    arms.push((c, self.block()?));
                } else {
                    els = Some(self.block()?);
                    break;
                }
            }
            return Ok(Stmt::If(arms, els));
        }
        if self.eat_kw("while") {
            let c = self.expr()?;
            return Ok(Stmt::While(c, self.block()?));
        }
        if self.eat_kw("for") {
            let v = self.ident()?;
            if !self.eat_kw("in") {
                return Err(format!("line {}: expected 'in'", self.line()));
            }
            let it = self.expr()?;
            return Ok(Stmt::For(v, it, self.block()?));
        }
        if self.eat_kw("return") {
            let e = if self.is_p(";") || self.is_p("}") || *self.peek() == Tok::Eof {
                None
            } else {
                Some(self.expr()?)
            };
            self.end_stmt()?;
            return Ok(Stmt::Return(e));
        }
        if self.eat_kw("break") {
            self.end_stmt()?;
            return Ok(Stmt::Break);
        }
        if self.eat_kw("continue") {
            self.end_stmt()?;
            return Ok(Stmt::Continue);
        }
        if self.eat_kw("plot") {
            return self.plot_stmt(false);
        }
        // `implicit x^2 = y^x;` (statement form; `implicit(...)` with parentheses stays a normal call)
        if self.is_kw("implicit") && !matches!(self.peek_at(1), Tok::P("(")) {
            self.bump();
            return self.plot_stmt(true);
        }
        let e = self.expr()?;
        if is_condition(&e) && mentions_xy(&e) && matches!(self.peek(), Tok::P(",") | Tok::P(";") | Tok::P("}") | Tok::Eof) {
            // `x < 2;`  /  `y > x^2 && x < 3, "blue", 0.3;`  fills the region where it holds
            let mut args = vec![Self::lambda(vec!["x", "y"], "<region>", e)];
            while self.eat_p(",") {
                args.push(self.expr()?);
            }
            self.end_stmt()?;
            return Ok(Stmt::Expr(Expr::Call(Box::new(Expr::Var("region".into())), args)));
        }
        for (tok, op) in [("+=", BinOp::Add), ("-=", BinOp::Sub), ("*=", BinOp::Mul), ("/=", BinOp::Div)] {
            if self.eat_p(tok) {
                let rhs = self.expr()?;
                self.end_stmt()?;
                let v = Expr::Binary(op, Box::new(e.clone()), Box::new(rhs));
                return Ok(Stmt::Assign(e, v));
            }
        }
        if self.eat_p("=") {
            let rhs = self.expr()?;
            self.end_stmt()?;
            if !matches!(e, Expr::Var(_) | Expr::Index(..)) {
                // a bare equation such as `x^2 = y^x;` is an implicit curve
                let diff = Expr::Binary(BinOp::Sub, Box::new(e), Box::new(rhs));
                let f = Self::lambda(vec!["x", "y"], "<implicit>", diff);
                return Ok(Stmt::Expr(Expr::Call(Box::new(Expr::Var("implicit".into())), vec![f])));
            }
            return Ok(Stmt::Assign(e, rhs));
        }
        self.end_stmt()?;
        Ok(Stmt::Expr(e))
    }

    fn lambda(params: Vec<&str>, name: &str, body: Expr) -> Expr {
        Expr::Lambda(Rc::new(LambdaDef {
            name: name.into(),
            params: params.into_iter().map(String::from).collect(),
            body: vec![Stmt::Return(Some(body))],
        }))
    }

    /// `plot e1, y = e2, lhs = rhs;` and `implicit lhs = rhs;`
    /// * `plot expr`            graphs y = expr(x)
    /// * `plot y = expr`        same
    /// * `plot lhs = rhs`       any other equation becomes an implicit curve lhs - rhs = 0
    /// * `implicit lhs [= rhs]` implicit curve (rhs defaults to 0)
    /// Is the next element of a `plot` list a style argument (colour / map / number) rather than
    /// another expression to plot? Numbers only count once a colour or map has been given.
    fn style_next(&self, started: bool) -> bool {
        match self.peek() {
            Tok::Str(_) | Tok::P("{") => true,
            Tok::Ident(n) if matches!(n.as_str(), "rgb" | "rgba" | "hsl") => matches!(self.peek_at(1), Tok::P("(")),
            Tok::Ident(n) if n == "nil" => started,
            Tok::Num(_) => started && Self::ends_item(self.peek_at(1)),
            Tok::P("-") => started && matches!(self.peek_at(1), Tok::Num(_)) && Self::ends_item(self.peek_at(2)),
            _ => false,
        }
    }

    /// A bare number is a style argument only when nothing continues it (`2` yes, `2*x` no).
    fn ends_item(t: &Tok) -> bool {
        matches!(t, Tok::P(",") | Tok::P(";") | Tok::P("}") | Tok::Eof)
    }

    fn plot_stmt(&mut self, force_implicit: bool) -> Res<Stmt> {
        let mut calls = Vec::new();
        loop {
            let e = self.expr()?;
            let rhs = if self.eat_p("=") { Some(self.expr()?) } else { None };
            let mut style = Vec::new();
            while self.is_p(",") {
                self.bump();
                if !self.style_next(!style.is_empty()) {
                    // not a style: it starts the next plot, so un-eat the comma
                    self.p -= 1;
                    break;
                }
                style.push(self.expr()?);
                if style.len() >= 3 {
                    break;
                }
            }
            let call = |name: &str, f: Expr| {
                let mut args = vec![f];
                args.extend(style.clone());
                Stmt::Expr(Expr::Call(Box::new(Expr::Var(name.into())), args))
            };
            let stmt = match (rhs, force_implicit) {
                (Some(r), false) if matches!(&e, Expr::Var(n) if n == "y") => call("plot", Self::lambda(vec!["x"], "<plot>", r)),
                (Some(r), _) => {
                    let diff = Expr::Binary(BinOp::Sub, Box::new(e), Box::new(r));
                    call("implicit", Self::lambda(vec!["x", "y"], "<implicit>", diff))
                }
                (None, true) => call("implicit", Self::lambda(vec!["x", "y"], "<implicit>", e)),
                (None, false) if is_condition(&e) && mentions_xy(&e) => call("region", Self::lambda(vec!["x", "y"], "<region>", e)),
                (None, false) => match e {
                    Expr::Lambda(_) => call("plot", e),
                    other => call("plot", Self::lambda(vec!["x"], "<plot>", other)),
                },
            };
            calls.push(stmt);
            if !self.eat_p(",") {
                break;
            }
        }
        self.end_stmt()?;
        if calls.len() == 1 {
            return Ok(calls.pop().unwrap());
        }
        Ok(Stmt::If(vec![(Expr::Bool(true), calls)], None))
    }

    pub fn expr(&mut self) -> Res<Expr> {
        self.bin(1)
    }

    fn binop(&self) -> Option<(BinOp, u8)> {
        if let Tok::Ident(n) = self.peek() {
            return match n.as_str() {
                "or" => Some((BinOp::Or, 1)),
                "and" => Some((BinOp::And, 2)),
                _ => None,
            };
        }
        let Tok::P(p) = self.peek() else { return None };
        Some(match *p {
            "||" => (BinOp::Or, 1),
            "&&" => (BinOp::And, 2),
            "==" => (BinOp::Eq, 3),
            "!=" => (BinOp::Ne, 3),
            "<" => (BinOp::Lt, 4),
            "<=" => (BinOp::Le, 4),
            ">" => (BinOp::Gt, 4),
            ">=" => (BinOp::Ge, 4),
            "+" => (BinOp::Add, 5),
            "-" => (BinOp::Sub, 5),
            "*" => (BinOp::Mul, 6),
            "/" => (BinOp::Div, 6),
            "%" => (BinOp::Mod, 6),
            _ => return None,
        })
    }

    fn bin(&mut self, min: u8) -> Res<Expr> {
        let mut lhs = self.unary()?;
        while let Some((op, pr)) = self.binop() {
            if pr < min {
                break;
            }
            self.bump();
            let rhs = self.bin(pr + 1)?;
            if pr == 4 {
                // chained comparison: `0 < x < 2` means `0 < x && x < 2`
                let mut prev = rhs.clone();
                let mut acc = Expr::Binary(op, Box::new(lhs), Box::new(rhs));
                while let Some((op2, 4)) = self.binop() {
                    self.bump();
                    let r2 = self.bin(5)?;
                    let link = Expr::Binary(op2, Box::new(prev), Box::new(r2.clone()));
                    acc = Expr::Binary(BinOp::And, Box::new(acc), Box::new(link));
                    prev = r2;
                }
                lhs = acc;
            } else {
                lhs = Expr::Binary(op, Box::new(lhs), Box::new(rhs));
            }
        }
        Ok(lhs)
    }

    fn unary(&mut self) -> Res<Expr> {
        if self.eat_p("-") {
            return Ok(Expr::Unary(UnOp::Neg, Box::new(self.unary()?)));
        }
        if self.eat_p("!") || self.eat_kw("not") {
            return Ok(Expr::Unary(UnOp::Not, Box::new(self.unary()?)));
        }
        self.power()
    }

    fn implicit_next(&self) -> bool {
        match self.peek() {
            Tok::Ident(n) => !KEYWORDS.contains(&n.as_str()),
            Tok::P("(") => true,
            _ => false,
        }
    }

    fn power(&mut self) -> Res<Expr> {
        let base = self.postfix()?;
        // Desmos-style implicit multiplication: `2x^2` means 2*(x^2).
        if matches!(base, Expr::Num(_)) && self.implicit_next() {
            let rhs = self.power()?;
            return Ok(Expr::Binary(BinOp::Mul, Box::new(base), Box::new(rhs)));
        }
        if self.eat_p("^") {
            let rhs = self.unary()?;
            return Ok(Expr::Binary(BinOp::Pow, Box::new(base), Box::new(rhs)));
        }
        Ok(base)
    }

    fn postfix(&mut self) -> Res<Expr> {
        let mut e = self.primary()?;
        loop {
            if self.eat_p("(") {
                let mut args = Vec::new();
                while !self.is_p(")") {
                    args.push(self.expr()?);
                    if !self.eat_p(",") {
                        break;
                    }
                }
                self.expect_p(")")?;
                e = Expr::Call(Box::new(e), args);
            } else if self.eat_p("[") {
                let i = self.expr()?;
                self.expect_p("]")?;
                e = Expr::Index(Box::new(e), Box::new(i));
            } else if self.eat_p(".") {
                // a.b is shorthand for a["b"] (maps and modules)
                let line = self.line();
                match self.bump() {
                    Tok::Ident(name) => e = Expr::Index(Box::new(e), Box::new(Expr::Str(name))),
                    _ => return Err(format!("line {line}: expected a name after '.'")),
                }
            } else {
                return Ok(e);
            }
        }
    }

    fn primary(&mut self) -> Res<Expr> {
        let line = self.line();
        match self.peek().clone() {
            Tok::Num(n) => {
                self.bump();
                Ok(Expr::Num(n))
            }
            Tok::Str(s) => {
                self.bump();
                Ok(Expr::Str(s))
            }
            Tok::Ident(n) => match n.as_str() {
                "true" => {
                    self.bump();
                    Ok(Expr::Bool(true))
                }
                "false" => {
                    self.bump();
                    Ok(Expr::Bool(false))
                }
                "nil" => {
                    self.bump();
                    Ok(Expr::Nil)
                }
                "fn" => {
                    self.bump();
                    self.expect_p("(")?;
                    let params = self.params(")")?;
                    let body = self.block()?;
                    Ok(Expr::Lambda(Rc::new(LambdaDef { name: "<fn>".into(), params, body })))
                }
                _ if KEYWORDS.contains(&n.as_str()) => {
                    Err(format!("line {line}: unexpected keyword '{n}'"))
                }
                _ => {
                    self.bump();
                    Ok(Expr::Var(n))
                }
            },
            Tok::P("(") => {
                self.bump();
                let e = self.expr()?;
                self.expect_p(")")?;
                Ok(e)
            }
            Tok::P("[") => {
                self.bump();
                let mut items = Vec::new();
                while !self.is_p("]") {
                    items.push(self.expr()?);
                    if !self.eat_p(",") {
                        break;
                    }
                }
                self.expect_p("]")?;
                Ok(Expr::List(items))
            }
            Tok::P("{") => {
                self.bump();
                let mut pairs = Vec::new();
                while !self.is_p("}") {
                    let key = match (self.peek().clone(), self.peek_at(1).clone()) {
                        (Tok::Ident(k), Tok::P(":")) => {
                            self.bump();
                            Expr::Str(k)
                        }
                        _ => self.expr()?,
                    };
                    self.expect_p(":")?;
                    pairs.push((key, self.expr()?));
                    if !self.eat_p(",") {
                        break;
                    }
                }
                self.expect_p("}")?;
                Ok(Expr::Map(pairs))
            }
            Tok::P("|") | Tok::P("||") => {
                let params = if self.eat_p("||") {
                    Vec::new()
                } else {
                    self.bump();
                    self.params("|")?
                };
                let mut body = self.expr()?;
                if self.eat_p("=") {
                    // |x, y| lhs = rhs  means  lhs - rhs  (equation form, handy for implicit curves)
                    let rhs = self.expr()?;
                    body = Expr::Binary(BinOp::Sub, Box::new(body), Box::new(rhs));
                }
                Ok(Expr::Lambda(Rc::new(LambdaDef {
                    name: "<lambda>".into(),
                    params,
                    body: vec![Stmt::Return(Some(body))],
                })))
            }
            _ => Err(format!("line {line}: unexpected {}", self.describe())),
        }
    }
}

/// Does the expression (top level) test an inequality: `x < 2`, `a > b && c <= d`, `!(x < 1)`?
fn is_condition(e: &Expr) -> bool {
    match e {
        Expr::Binary(BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge, ..) => true,
        Expr::Binary(BinOp::And | BinOp::Or, a, b) => is_condition(a) && is_condition(b),
        Expr::Unary(UnOp::Not, a) => is_condition(a),
        _ => false,
    }
}

/// Does the expression mention the plot variables `x` or `y`?
fn mentions_xy(e: &Expr) -> bool {
    match e {
        Expr::Var(n) => n == "x" || n == "y",
        Expr::Unary(_, a) => mentions_xy(a),
        Expr::Binary(_, a, b) | Expr::Index(a, b) => mentions_xy(a) || mentions_xy(b),
        Expr::Call(f, args) => (!matches!(&**f, Expr::Var(_)) && mentions_xy(f)) || args.iter().any(mentions_xy),
        Expr::List(v) => v.iter().any(mentions_xy),
        _ => false,
    }
}
