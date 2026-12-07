//! `gl build`: produce a standalone executable by appending the program (and
//! every module it imports) to a copy of this very binary. When the packed
//! binary starts it finds the payload and runs it in "app mode": no editor or
//! REPL, just the program's window.
use crate::ast::Stmt;
use crate::interp::normalize_path;
use std::collections::HashSet;
use std::io;
use std::path::Path;

const MAGIC: &[u8; 8] = b"GLPACK02";

pub struct Bundle {
    pub main: String,
    /// (module key relative to the main file's folder, source)
    pub files: Vec<(String, String)>,
}

fn put(out: &mut Vec<u8>, b: &[u8]) {
    out.extend_from_slice(&(b.len() as u64).to_le_bytes());
    out.extend_from_slice(b);
}

fn encode(b: &Bundle) -> Vec<u8> {
    let mut out = Vec::new();
    put(&mut out, b.main.as_bytes());
    out.extend_from_slice(&(b.files.len() as u64).to_le_bytes());
    for (n, c) in &b.files {
        put(&mut out, n.as_bytes());
        put(&mut out, c.as_bytes());
    }
    out
}

fn decode(data: &[u8]) -> Option<Bundle> {
    let mut pos = 0usize;
    let u64_at = |pos: &mut usize| -> Option<usize> {
        let v = u64::from_le_bytes(data.get(*pos..*pos + 8)?.try_into().ok()?);
        *pos += 8;
        usize::try_from(v).ok()
    };
    let string = |pos: &mut usize| -> Option<String> {
        let n = u64::from_le_bytes(data.get(*pos..*pos + 8)?.try_into().ok()?) as usize;
        *pos += 8;
        let s = String::from_utf8(data.get(*pos..pos.checked_add(n)?)?.to_vec()).ok()?;
        *pos += n;
        Some(s)
    };
    let main = string(&mut pos)?;
    let n = u64_at(&mut pos)?;
    let mut files = Vec::new();
    for _ in 0..n {
        let name = string(&mut pos)?;
        let content = string(&mut pos)?;
        files.push((name, content));
    }
    Some(Bundle { main, files })
}

pub fn embedded() -> Option<Bundle> {
    let exe = std::fs::read(std::env::current_exe().ok()?).ok()?;
    if exe.len() < 16 || &exe[exe.len() - 8..] != MAGIC {
        return None;
    }
    let len = u64::from_le_bytes(exe[exe.len() - 16..exe.len() - 8].try_into().ok()?) as usize;
    let start = exe.len().checked_sub(16 + len)?;
    decode(&exe[start..exe.len() - 16])
}

fn imports_of(stmts: &[Stmt], out: &mut Vec<String>) {
    for s in stmts {
        match s {
            Stmt::Import { path, .. } => out.push(path.clone()),
            Stmt::If(arms, els) => {
                for (_, b) in arms {
                    imports_of(b, out);
                }
                if let Some(b) = els {
                    imports_of(b, out);
                }
            }
            Stmt::While(_, b) | Stmt::For(_, _, b) => imports_of(b, out),
            Stmt::Fn(def) => imports_of(&def.body, out),
            _ => {}
        }
    }
}

/// Find every module the program imports (recursively), reading them from disk.
pub fn collect_modules(main_path: &Path, main_src: &str) -> Result<Vec<(String, String)>, String> {
    let root = main_path.parent().unwrap_or(Path::new("")).to_path_buf();
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut stack = vec![(String::new(), main_src.to_string())];
    while let Some((dir, src)) = stack.pop() {
        let prog = crate::parser::parse(&src)?;
        let mut imps = Vec::new();
        imports_of(&prog, &mut imps);
        for rel in imps {
            let mut name = rel.clone();
            if Path::new(&name).extension().is_none() {
                name.push_str(".gl");
            }
            let key = normalize_path(&Path::new(&dir).join(&name));
            if !seen.insert(key.clone()) {
                continue;
            }
            let disk = root.join(&key);
            let msrc = std::fs::read_to_string(&disk).map_err(|e| format!("import '{rel}': cannot read {}: {e}", disk.display()))?;
            let mdir = Path::new(&key).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            out.push((key, msrc.clone()));
            stack.push((mdir, msrc));
        }
    }
    Ok(out)
}

pub fn build(main_src: &str, files: Vec<(String, String)>, out: &Path) -> io::Result<()> {
    let mut exe = std::fs::read(std::env::current_exe()?)?;
    // If this binary is itself packed, strip the old payload first.
    if exe.len() >= 16 && &exe[exe.len() - 8..] == MAGIC {
        let len = u64::from_le_bytes(exe[exe.len() - 16..exe.len() - 8].try_into().unwrap()) as usize;
        exe.truncate(exe.len() - 16 - len);
    }
    let payload = encode(&Bundle { main: main_src.to_string(), files });
    exe.extend_from_slice(&payload);
    exe.extend_from_slice(&(payload.len() as u64).to_le_bytes());
    exe.extend_from_slice(MAGIC);
    std::fs::write(out, exe)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(out, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_roundtrip_and_rejects_garbage() {
        let b = Bundle { main: "plot x;".into(), files: vec![("lib/a.gl".into(), "let k = 1;".into()), ("b.gl".into(), "é".into())] };
        let d = decode(&encode(&b)).unwrap();
        assert_eq!(d.main, "plot x;");
        assert_eq!(d.files, b.files);
        assert!(decode(&[1, 2, 3]).is_none());
        let mut bad = encode(&b);
        bad.truncate(bad.len() - 3);
        assert!(decode(&bad).is_none());
    }
}
