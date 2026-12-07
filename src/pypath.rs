//! Paths the way Python's pathlib handled them: `Path(s)` normalization, `resolve()` (absolute, symlinks
//! followed, no `\\?\` prefix), `Path.home()`, case-insensitive equality on Windows, `as_posix()`.

use std::path::{Component, Path, PathBuf};

/// `Path(s)`: a path from user text, with pathlib's light normalization (duplicate separators and "."
/// parts dropped, trailing separator removed; on Windows "/" becomes "\").
pub fn py_path(s: &str) -> PathBuf {
    if s.is_empty() {
        return PathBuf::from(".");
    }
    let s = if cfg!(windows) {
        s.replace('/', "\\")
    } else {
        s.to_string()
    };
    let p = Path::new(&s);
    let mut out = PathBuf::new();
    for comp in p.components() {
        match comp {
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        out
    }
}

/// Removes a `\\?\` (or `\\?\UNC\`) verbatim prefix.
pub fn strip_verbatim(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        if rest.len() >= 2 && rest.as_bytes()[1] == b':' {
            return PathBuf::from(rest);
        }
    }
    p
}

fn lexical_normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in p.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// `Path(p).resolve()` (non-strict): absolute, symlinks followed where the path exists.
pub fn resolve(p: &Path) -> PathBuf {
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(p)
    };
    let abs = lexical_normalize(&abs);
    if let Ok(c) = std::fs::canonicalize(&abs) {
        return strip_verbatim(c);
    }
    // the longest existing ancestor, resolved, then the rest as written
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = abs.clone();
    loop {
        match cur.file_name() {
            Some(name) => rest.push(name.to_os_string()),
            None => return abs,
        }
        if !cur.pop() {
            return abs;
        }
        if let Ok(c) = std::fs::canonicalize(&cur) {
            let mut out = strip_verbatim(c);
            for part in rest.iter().rev() {
                out.push(part);
            }
            return out;
        }
    }
}

fn norm_key(p: &Path) -> String {
    let s = p.to_string_lossy();
    if cfg!(windows) {
        s.replace('/', "\\").to_lowercase()
    } else {
        s.into_owned()
    }
}

/// `a == b` for pathlib paths (case-insensitive on Windows).
pub fn path_eq(a: &Path, b: &Path) -> bool {
    norm_key(a) == norm_key(b)
}

/// `a.resolve() == b.resolve()`.
pub fn same(a: &Path, b: &Path) -> bool {
    path_eq(&resolve(a), &resolve(b))
}

/// `p.as_posix()`.
pub fn as_posix(p: &Path) -> String {
    let s = p.to_string_lossy();
    if cfg!(windows) {
        s.replace('\\', "/")
    } else {
        s.into_owned()
    }
}

/// `str(p)`.
pub fn display(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// `Path.home()`: USERPROFILE (then HOMEDRIVE + HOMEPATH) on Windows, HOME elsewhere.
pub fn user_home() -> Option<PathBuf> {
    let get = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty());
    if cfg!(windows) {
        if let Some(p) = get("USERPROFILE") {
            return Some(PathBuf::from(p));
        }
        match (get("HOMEDRIVE"), get("HOMEPATH")) {
            (Some(d), Some(p)) => {
                let mut s = d;
                s.push(p);
                Some(PathBuf::from(s))
            }
            _ => None,
        }
    } else {
        get("HOME").map(PathBuf::from)
    }
}

/// `p.relative_to(base)` as text, falling back to the whole path.
pub fn relative_display(p: &Path, base: &Path) -> String {
    match p.strip_prefix(base) {
        Ok(r) => display(r),
        Err(_) => display(p),
    }
}

/// `p.as_uri()` for an absolute path.
pub fn as_uri(p: &Path) -> String {
    let posix = as_posix(p);
    let (prefix, rest) = if cfg!(windows) && posix.len() >= 2 && posix.as_bytes()[1] == b':' {
        (format!("file:///{}", &posix[..2]), posix[2..].to_string())
    } else if let Some(unc) = posix.strip_prefix("//") {
        ("file:".to_string(), format!("//{unc}"))
    } else {
        ("file://".to_string(), posix.clone())
    };
    let mut out = prefix;
    for b in rest.bytes() {
        if b.is_ascii_alphanumeric() || b"/_.-~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}
