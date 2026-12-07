//! `gl build`: produce a standalone executable by appending the script to a
//! copy of this very binary. When the packed binary starts it finds the
//! payload and runs it in "app mode" (no editor/REPL, just the program).
use std::io;
use std::path::Path;

const MAGIC: &[u8; 8] = b"GLPACK01";

pub fn embedded_script() -> Option<String> {
    let exe = std::fs::read(std::env::current_exe().ok()?).ok()?;
    if exe.len() < 16 || &exe[exe.len() - 8..] != MAGIC {
        return None;
    }
    let len = u64::from_le_bytes(exe[exe.len() - 16..exe.len() - 8].try_into().ok()?) as usize;
    let start = exe.len().checked_sub(16 + len)?;
    String::from_utf8(exe[start..exe.len() - 16].to_vec()).ok()
}

pub fn build(script: &str, out: &Path) -> io::Result<()> {
    let mut exe = std::fs::read(std::env::current_exe()?)?;
    // If this binary is itself packed, strip the old payload first.
    if exe.len() >= 16 && &exe[exe.len() - 8..] == MAGIC {
        let len = u64::from_le_bytes(exe[exe.len() - 16..exe.len() - 8].try_into().unwrap()) as usize;
        exe.truncate(exe.len() - 16 - len);
    }
    exe.extend_from_slice(script.as_bytes());
    exe.extend_from_slice(&(script.len() as u64).to_le_bytes());
    exe.extend_from_slice(MAGIC);
    std::fs::write(out, exe)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(out, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}
