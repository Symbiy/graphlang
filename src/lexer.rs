#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    Num(f64),
    Str(String),
    Ident(String),
    P(&'static str),
    Eof,
}

#[derive(Debug, Clone)]
pub struct Token {
    pub tok: Tok,
    pub line: usize,
}

const PUNCT: &[&str] = &[
    "==", "!=", "<=", ">=", "&&", "||", "+=", "-=", "*=", "/=", "+", "-", "*", "/", "%", "^", "<",
    ">", "=", "!", "(", ")", "[", "]", "{", "}", ",", ";", ":", "|", ".",
];

pub fn lex(src: &str) -> Result<Vec<Token>, String> {
    let c: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut line = 1;
    let mut out = Vec::new();
    while i < c.len() {
        let ch = c[i];
        if ch == '\n' {
            line += 1;
            i += 1;
            continue;
        }
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        if ch == '`' {
            // `comment`: everything up to the next backtick, may span lines
            let start_line = line;
            i += 1;
            loop {
                if i >= c.len() {
                    return Err(format!("line {start_line}: unterminated comment (missing closing `)"));
                }
                if c[i] == '`' {
                    i += 1;
                    break;
                }
                if c[i] == '\n' {
                    line += 1;
                }
                i += 1;
            }
            continue;
        }
        if ch == '#' || (ch == '/' && c.get(i + 1) == Some(&'/')) {
            while i < c.len() && c[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if ch.is_ascii_digit() || (ch == '.' && c.get(i + 1).map_or(false, |d| d.is_ascii_digit())) {
            let s = i;
            while i < c.len() && (c[i].is_ascii_digit() || c[i] == '.') {
                i += 1;
            }
            if i < c.len() && (c[i] == 'e' || c[i] == 'E') {
                let mut j = i + 1;
                if j < c.len() && (c[j] == '+' || c[j] == '-') {
                    j += 1;
                }
                if j < c.len() && c[j].is_ascii_digit() {
                    i = j;
                    while i < c.len() && c[i].is_ascii_digit() {
                        i += 1;
                    }
                }
            }
            let text: String = c[s..i].iter().collect();
            let v = text.parse::<f64>().map_err(|_| format!("line {line}: bad number '{text}'"))?;
            out.push(Token { tok: Tok::Num(v), line });
            continue;
        }
        if ch.is_alphabetic() || ch == '_' {
            let s = i;
            while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_') {
                i += 1;
            }
            out.push(Token { tok: Tok::Ident(c[s..i].iter().collect()), line });
            continue;
        }
        if ch == '"' {
            i += 1;
            let mut s = String::new();
            loop {
                if i >= c.len() {
                    return Err(format!("line {line}: unterminated string"));
                }
                match c[i] {
                    '"' => {
                        i += 1;
                        break;
                    }
                    '\\' => {
                        i += 1;
                        let e = *c.get(i).ok_or(format!("line {line}: bad escape"))?;
                        s.push(match e {
                            'n' => '\n',
                            't' => '\t',
                            'r' => '\r',
                            '0' => '\0',
                            other => other,
                        });
                        i += 1;
                    }
                    '\n' => {
                        line += 1;
                        s.push('\n');
                        i += 1;
                    }
                    other => {
                        s.push(other);
                        i += 1;
                    }
                }
            }
            out.push(Token { tok: Tok::Str(s), line });
            continue;
        }
        let mut matched = false;
        for p in PUNCT {
            let pc: Vec<char> = p.chars().collect();
            if c[i..].starts_with(&pc) {
                out.push(Token { tok: Tok::P(p), line });
                i += pc.len();
                matched = true;
                break;
            }
        }
        if !matched {
            return Err(format!("line {line}: unexpected character '{ch}'"));
        }
    }
    out.push(Token { tok: Tok::Eof, line });
    Ok(out)
}
