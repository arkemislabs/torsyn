//! A lexical path model that understands Unix, Windows, Git Bash and PowerShell drive paths
//! on any host, plus the classification of a delete target (catastrophic, scratch, inside the
//! working directory, outside it).

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Root {
    Unix,
    /// A Windows drive letter, upper case.
    Drive(char),
    /// `\\server\share`, lower case.
    Unc(String),
    /// A PowerShell provider drive other than a file system letter (HKLM, Env, ...), lower case.
    Ps(String),
}

#[derive(Clone, Debug)]
pub(crate) struct APath {
    pub root: Root,
    pub comps: Vec<String>,
}

impl APath {
    pub fn unix(comps: &[&str]) -> APath {
        APath {
            root: Root::Unix,
            comps: comps.iter().map(|s| s.to_string()).collect(),
        }
    }

    pub fn is_windows(&self) -> bool {
        !matches!(self.root, Root::Unix)
    }

    fn comp_eq(&self, a: &str, b: &str) -> bool {
        if self.is_windows() {
            a.eq_ignore_ascii_case(b)
        } else {
            a == b
        }
    }

    pub fn same_root(&self, other: &APath) -> bool {
        match (&self.root, &other.root) {
            (Root::Unix, Root::Unix) => true,
            (Root::Drive(a), Root::Drive(b)) => a.eq_ignore_ascii_case(b),
            (Root::Unc(a), Root::Unc(b)) => a.eq_ignore_ascii_case(b),
            (Root::Ps(a), Root::Ps(b)) => a.eq_ignore_ascii_case(b),
            _ => false,
        }
    }

    /// True if `self` is `other` or inside it.
    pub fn starts_with(&self, other: &APath) -> bool {
        if !self.same_root(other) || other.comps.len() > self.comps.len() {
            return false;
        }
        other
            .comps
            .iter()
            .zip(self.comps.iter())
            .all(|(a, b)| self.comp_eq(a, b))
    }

    pub fn equals(&self, other: &APath) -> bool {
        self.comps.len() == other.comps.len() && self.starts_with(other)
    }

    pub fn strictly_under(&self, other: &APath) -> bool {
        self.comps.len() > other.comps.len() && self.starts_with(other)
    }

    pub fn parent(&self) -> APath {
        let mut p = self.clone();
        p.comps.pop();
        p
    }

    pub fn join_comps(&self, rel: &[String]) -> APath {
        let mut p = self.clone();
        for c in rel {
            push_comp(&mut p.comps, c);
        }
        p
    }

    pub fn last(&self) -> Option<&str> {
        self.comps.last().map(|s| s.as_str())
    }

    pub fn display(&self) -> String {
        match &self.root {
            Root::Unix => format!("/{}", self.comps.join("/")),
            Root::Drive(d) => format!("{}:\\{}", d, self.comps.join("\\")),
            Root::Unc(s) => format!("\\\\{}\\{}", s, self.comps.join("\\")),
            Root::Ps(n) => format!("{}:\\{}", n, self.comps.join("\\")),
        }
    }
}

fn push_comp(comps: &mut Vec<String>, c: &str) {
    match c {
        "" | "." => {}
        ".." => {
            comps.pop();
        }
        _ => comps.push(c.to_string()),
    }
}

/// How to read separators and roots.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Style {
    /// Treat `\` as a separator.
    pub backslash: bool,
    /// The host is Windows (Git Bash drive mounts like `/c/` map to drives).
    pub windows: bool,
    /// PowerShell: `Name:` prefixes are provider drives, `/x` is drive-relative.
    pub pwsh: bool,
}

/// Parses `s` into an absolute path. Relative paths join `cwd`; returns None if relative and
/// the cwd is unknown. `s` must already have variables and `~` expanded.
pub(crate) fn resolve(s: &str, cwd: Option<&APath>, style: Style) -> Option<APath> {
    let chars: Vec<char> = s.chars().collect();
    let is_drive = chars.len() >= 2 && chars[0].is_ascii_alphabetic() && chars[1] == ':';
    let backslash = style.backslash || is_drive || s.starts_with("\\\\");
    let split = |t: &str| -> Vec<String> {
        if backslash {
            t.split(['/', '\\']).map(|x| x.to_string()).collect()
        } else {
            t.split('/').map(|x| x.to_string()).collect()
        }
    };
    let mut out_comps = Vec::new();
    if is_drive {
        let rest: String = chars[2..].iter().collect();
        for c in split(&rest) {
            push_comp(&mut out_comps, &c);
        }
        return Some(APath {
            root: Root::Drive(chars[0].to_ascii_uppercase()),
            comps: out_comps,
        });
    }
    if style.pwsh {
        // Provider drives: HKLM:\x, Env:FOO, Variable:x
        if let Some(colon) = s.find(':') {
            let name = &s[..colon];
            if name.len() >= 2 && name.chars().all(|c| c.is_ascii_alphanumeric()) {
                let rest = &s[colon + 1..];
                for c in split(rest) {
                    push_comp(&mut out_comps, &c);
                }
                return Some(APath {
                    root: Root::Ps(name.to_ascii_lowercase()),
                    comps: out_comps,
                });
            }
        }
    }
    if (s.starts_with("\\\\") || (s.starts_with("//") && style.windows && !s.starts_with("///")))
        && s.len() > 2
    {
        let parts: Vec<String> = split(&s[2..])
            .into_iter()
            .filter(|x| !x.is_empty())
            .collect();
        if parts.len() >= 2 {
            let mut comps = Vec::new();
            for c in &parts[2..] {
                push_comp(&mut comps, c);
            }
            return Some(APath {
                root: Root::Unc(format!("{}\\{}", parts[0], parts[1]).to_ascii_lowercase()),
                comps,
            });
        }
    }
    let absolute = s.starts_with('/') || (backslash && s.starts_with('\\'));
    if absolute {
        let parts = split(s);
        let mut comps = Vec::new();
        for c in &parts {
            push_comp(&mut comps, c);
        }
        // PowerShell (or cmd) `\x` / `/x`: relative to the current drive.
        if style.pwsh || (style.backslash && style.windows && !s.starts_with('/')) {
            if let Some(APath {
                root: r @ Root::Drive(_),
                ..
            }) = cwd
            {
                return Some(APath {
                    root: r.clone(),
                    comps,
                });
            }
        }
        // Drive mounts: /mnt/c/... (WSL) always; /c/... and /cygdrive/c/... on Windows hosts.
        let raw: Vec<&String> = parts.iter().filter(|x| !x.is_empty()).collect();
        let is_letter = |x: &str| x.len() == 1 && x.chars().all(|c| c.is_ascii_alphabetic());
        if raw.len() >= 2 && raw[0] == "mnt" && is_letter(raw[1]) {
            let mut c2 = Vec::new();
            for c in &raw[2..] {
                push_comp(&mut c2, c);
            }
            return Some(APath {
                root: Root::Drive(raw[1].chars().next().unwrap_or('C').to_ascii_uppercase()),
                comps: c2,
            });
        }
        if style.windows {
            let (letter_idx, skip) = if raw.len() >= 2 && raw[0] == "cygdrive" && is_letter(raw[1])
            {
                (1, 2)
            } else if !raw.is_empty() && is_letter(raw[0]) {
                (0, 1)
            } else {
                (usize::MAX, 0)
            };
            if letter_idx != usize::MAX {
                let mut c2 = Vec::new();
                for c in &raw[skip..] {
                    push_comp(&mut c2, c);
                }
                return Some(APath {
                    root: Root::Drive(
                        raw[letter_idx]
                            .chars()
                            .next()
                            .unwrap_or('C')
                            .to_ascii_uppercase(),
                    ),
                    comps: c2,
                });
            }
        }
        return Some(APath {
            root: Root::Unix,
            comps,
        });
    }
    let base = cwd?;
    Some(base.join_comps(&split(s)))
}

/// What deleting a path would hit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Class {
    /// Root, home, a system folder or a personal top-level folder. The string names it.
    Catastrophic(String),
    /// A temp folder itself (not something inside it).
    TempRoot,
    /// Temp contents, caches, build output.
    Scratch,
    /// The working directory itself, or a folder that contains it.
    Workspace,
    /// Inside the working directory, not scratch.
    Inside,
    /// Outside the working directory.
    Outside,
    /// A PowerShell provider path that holds no files (Env:, Variable:, Function:, Alias:).
    Harmless,
}

pub(crate) struct Places {
    pub home: APath,
    pub home_known: bool,
    pub temps: Vec<APath>,
    pub workspace: Option<APath>,
}

const UNIX_SYSTEM_TOP: &[&str] = &[
    "bin",
    "boot",
    "dev",
    "etc",
    "home",
    "lib",
    "lib32",
    "lib64",
    "libx32",
    "opt",
    "proc",
    "root",
    "run",
    "sbin",
    "srv",
    "sys",
    "usr",
    "var",
    "snap",
    "mnt",
    "media",
    "private",
    "System",
    "Library",
    "Applications",
    "Users",
    "Volumes",
    "cores",
    "nix",
];

const UNIX_SYSTEM_DEEP: &[&[&str]] = &[
    &["usr", "bin"],
    &["usr", "sbin"],
    &["usr", "lib"],
    &["usr", "lib64"],
    &["usr", "local"],
    &["usr", "share"],
    &["usr", "include"],
    &["usr", "local", "bin"],
    &["usr", "local", "lib"],
    &["var", "lib"],
    &["var", "www"],
    &["var", "mail"],
    &["var", "spool"],
    &["private", "etc"],
    &["private", "var"],
    &["System", "Library"],
    &["Library", "Application Support"],
    &["nix", "store"],
];

const WIN_SYSTEM_TOP: &[&str] = &[
    "Windows",
    "Program Files",
    "Program Files (x86)",
    "ProgramData",
    "Users",
    "Recovery",
    "Boot",
    "System Volume Information",
    "$Recycle.Bin",
    "Documents and Settings",
];

const WIN_SYSTEM_DEEP: &[&[&str]] = &[
    &["Windows", "System32"],
    &["Windows", "SysWOW64"],
    &["Windows", "WinSxS"],
    &["Users", "Public"],
    &["Users", "Default"],
];

const PERSONAL: &[&str] = &[
    "Desktop",
    "Documents",
    "Downloads",
    "Pictures",
    "Music",
    "Videos",
    "Movies",
    "Public",
    "OneDrive",
    "Dropbox",
    "Google Drive",
    "iCloud Drive",
    "Library",
    "AppData",
    "Applications",
    "Projects",
    "projects",
    "src",
    "code",
    "Code",
    "dev",
    "repos",
    "workspace",
    "work",
    "git",
    "go",
    ".ssh",
    ".gnupg",
    ".aws",
    ".azure",
    ".kube",
    ".config",
    ".local",
];

/// Folder names whose contents are always regenerable caches.
const CACHE_NAMES: &[&str] = &[
    "node_modules",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".cache",
    ".next",
    ".nuxt",
    ".turbo",
    ".parcel-cache",
    ".svelte-kit",
    ".angular",
    ".expo",
    ".vite",
    ".sass-cache",
    ".tox",
    ".nox",
    ".hypothesis",
    ".nyc_output",
    ".dart_tool",
    ".docusaurus",
    ".serverless",
    ".terraform",
    ".pnpm-store",
    ".npm",
    ".ipynb_checkpoints",
    ".eslintcache",
    "htmlcov",
    ".eggs",
    ".webpack",
    ".jest-cache",
    ".swc",
];

/// Folder names that hold build output: scratch inside a project, not directly in home or root.
const BUILD_NAMES: &[&str] = &[
    "dist",
    "build",
    "target",
    "out",
    "coverage",
    ".venv",
    "venv",
    "obj",
    ".output",
    "storybook-static",
    "_site",
    ".vercel",
    ".netlify",
    ".gradle",
    "DerivedData",
    ".build",
    "Pods",
    "tmp",
    "temp",
    ".tmp",
    ".temp",
    "bin-debug",
    "bin-release",
];

pub(crate) fn is_cache_name(n: &str) -> bool {
    let l = n.to_ascii_lowercase();
    CACHE_NAMES.contains(&n)
        || n.ends_with(".egg-info")
        || l.ends_with("cache")
        || l.ends_with("_cache")
}

/// Names people give throwaway folders: tmp, _tmp, foo_tmp, tmp-1, .temp ...
fn is_tmp_like(n: &str) -> bool {
    let l = n.to_ascii_lowercase();
    let l = l.trim_start_matches(['.', '_']);
    l == "tmp"
        || l == "temp"
        || ["tmp_", "tmp-", "tmp.", "temp_", "temp-"]
            .iter()
            .any(|p| l.starts_with(p))
        || ["_tmp", "-tmp", ".tmp", "_temp", "-temp", ".temp"]
            .iter()
            .any(|p| l.ends_with(p))
}

pub(crate) fn is_build_name(n: &str) -> bool {
    BUILD_NAMES.contains(&n) || n.starts_with("cmake-build-") || is_tmp_like(n)
}

/// Folders where even a single deleted file deserves a question.
pub(crate) fn sensitive_name(n: &str) -> bool {
    [
        ".ssh", ".gnupg", ".aws", ".azure", ".kube", ".config", ".local", "AppData", "Library",
        ".docker", ".git",
    ]
    .iter()
    .any(|x| x.eq_ignore_ascii_case(n))
}

pub(crate) fn is_scratch_name(n: &str) -> bool {
    is_cache_name(n) || is_build_name(n)
}

fn eq_any(p: &APath, list: &[&str], s: &str) -> bool {
    list.iter().any(|x| {
        if p.is_windows() || cfg!(target_os = "macos") {
            x.eq_ignore_ascii_case(s)
        } else {
            *x == s
        }
    })
}

fn comps_match(p: &APath, pat: &[&str]) -> bool {
    p.comps.len() == pat.len()
        && p.comps.iter().zip(pat.iter()).all(|(a, b)| {
            if p.is_windows() {
                a.eq_ignore_ascii_case(b)
            } else {
                a == b
            }
        })
}

/// Is `p` itself a protected location? Returns a short description.
pub(crate) fn protected(p: &APath, places: &Places) -> Option<String> {
    if let Root::Ps(_) = p.root {
        return None;
    }
    if p.comps.is_empty() {
        return Some(match p.root {
            Root::Unix => "the filesystem root (/)".into(),
            Root::Drive(d) => format!("the whole {}: drive", d),
            _ => "a whole network share".into(),
        });
    }
    let home = &places.home;
    if p.same_root(home) && p.equals(home) {
        return Some("your home folder".into());
    }
    if p.same_root(home) && home.strictly_under(p) {
        return Some(format!("{}, which holds your home folder", p.display()));
    }
    if p.same_root(home) && p.comps.len() == home.comps.len() + 1 && p.starts_with(home) {
        let name = p.last().unwrap_or("");
        if eq_any(p, PERSONAL, name) {
            return Some(format!("your {} folder", name));
        }
    }
    match p.root {
        Root::Unix => {
            if p.comps.len() == 1 {
                let n = p.comps[0].as_str();
                if UNIX_SYSTEM_TOP.contains(&n) {
                    return Some(format!("the system folder /{}", n));
                }
                // Git Bash style drive mount on a non-Windows host: /c
                if n.len() == 1 && n.chars().all(|c| c.is_ascii_alphabetic()) {
                    return Some(format!("/{} (a whole drive in Git Bash)", n));
                }
            }
            if p.comps.len() == 2 && (p.comps[0] == "home" || p.comps[0] == "Users") {
                return Some(format!("the home folder {}", p.display()));
            }
            if UNIX_SYSTEM_DEEP.iter().any(|pat| comps_match(p, pat)) {
                return Some(format!("the system folder {}", p.display()));
            }
        }
        Root::Drive(_) | Root::Unc(_) => {
            if p.comps.len() == 1 && eq_any(p, WIN_SYSTEM_TOP, &p.comps[0]) {
                return Some(format!("the system folder {}", p.display()));
            }
            if p.comps.len() == 2 && p.comps[0].eq_ignore_ascii_case("Users") {
                return Some(format!("the user profile {}", p.display()));
            }
            if WIN_SYSTEM_DEEP.iter().any(|pat| comps_match(p, pat)) {
                return Some(format!("the system folder {}", p.display()));
            }
        }
        Root::Ps(_) => {}
    }
    None
}

/// Under a system tree where even cache-named folders should not be swept away silently.
fn under_system_tree(p: &APath) -> bool {
    let first = match p.comps.first() {
        Some(f) => f.as_str(),
        None => return true,
    };
    match p.root {
        Root::Unix => matches!(
            first,
            "usr"
                | "etc"
                | "bin"
                | "sbin"
                | "lib"
                | "lib64"
                | "boot"
                | "System"
                | "Library"
                | "proc"
                | "sys"
                | "dev"
        ),
        Root::Drive(_) => {
            let f = first.to_ascii_lowercase();
            f == "windows" || f.starts_with("program files") || f == "programdata"
        }
        _ => false,
    }
}

fn is_pure_glob(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| matches!(c, '*' | '?' | '.'))
}

/// Classifies a delete target.
/// `dotdot`: the path as typed contains `..` (never scratch).
/// `glob_last`: the last component holds unquoted glob characters.
pub(crate) fn classify(p: &APath, dotdot: bool, glob_last: bool, places: &Places) -> Class {
    if let Root::Ps(name) = &p.root {
        return match name.as_str() {
            "env" | "variable" | "function" | "alias" | "temp" => Class::Harmless,
            _ => Class::Outside,
        };
    }
    if let Some(what) = protected(p, places) {
        return Class::Catastrophic(what);
    }
    // `/*`, `~/*`, `C:\*`: everything inside a protected folder.
    if glob_last && p.last().map(is_pure_glob).unwrap_or(false) {
        let parent = p.parent();
        if let Some(what) = protected(&parent, places) {
            return Class::Catastrophic(format!("everything in {}", what));
        }
    }
    for t in &places.temps {
        if p.equals(t) {
            return Class::TempRoot;
        }
    }
    let ws = places.workspace.as_ref();
    let inside_ws = ws.map(|w| p.strictly_under(w)).unwrap_or(false);
    if !dotdot {
        for t in &places.temps {
            if p.strictly_under(t) {
                return Class::Scratch;
            }
        }
        // Cache and build folder names.
        for (k, name) in p.comps.iter().enumerate() {
            let sub = APath {
                root: p.root.clone(),
                comps: p.comps[..=k].to_vec(),
            };
            let parent = sub.parent();
            if ws
                .map(|w| !sub.strictly_under(w) && w.starts_with(&sub))
                .unwrap_or(false)
            {
                // This prefix is the workspace or one of its ancestors: not scratch.
                continue;
            }
            if is_cache_name(name) && !under_system_tree(&sub) {
                return Class::Scratch;
            }
            let in_ws = ws.map(|w| sub.strictly_under(w)).unwrap_or(false);
            // .NET output: `bin/Debug/...`, `bin/Release/...` inside the project.
            let dotnet_bin = name.eq_ignore_ascii_case("bin")
                && p.comps
                    .get(k + 1)
                    .map(|c| c.eq_ignore_ascii_case("debug") || c.eq_ignore_ascii_case("release"))
                    .unwrap_or(false);
            if dotnet_bin && in_ws {
                return Class::Scratch;
            }
            if is_build_name(name) {
                let parent_protected = protected(&parent, places).is_some()
                    || (parent.same_root(&places.home) && parent.equals(&places.home));
                if in_ws
                    || (!parent_protected && !under_system_tree(&sub) && parent.comps.len() >= 2)
                {
                    return Class::Scratch;
                }
            }
        }
    }
    if let Some(w) = ws {
        if p.equals(w) || w.strictly_under(p) {
            return Class::Workspace;
        }
        if glob_last && p.last().map(is_pure_glob).unwrap_or(false) && p.parent().equals(w) {
            return Class::Workspace;
        }
    }
    if inside_ws {
        return Class::Inside;
    }
    Class::Outside
}

/// Real-filesystem resolution for the freeze boundary.
pub(crate) fn outside_boundary_impl(
    path: &str,
    cwd: &std::path::Path,
    boundary: &std::path::Path,
) -> bool {
    let cwd_s = cwd.to_string_lossy().to_string();
    let windows =
        cfg!(windows) || looks_windows(&cwd_s) || looks_windows(&boundary.to_string_lossy());
    let style = Style {
        backslash: windows,
        windows,
        pwsh: false,
    };
    let path = path.trim();
    if path.is_empty() {
        return false;
    }
    // Expand ~ and the common home/temp variables from the real environment.
    let home = std::env::var("HOME")
        .ok()
        .filter(|h| !h.is_empty())
        .or_else(|| std::env::var("USERPROFILE").ok());
    let mut expanded = path.to_string();
    if let Some(rest) = expanded.strip_prefix('~') {
        if rest.is_empty() || rest.starts_with('/') || rest.starts_with('\\') {
            match &home {
                Some(h) => expanded = format!("{}{}", h, rest),
                None => return true,
            }
        }
    }
    for (name, val) in [
        ("$HOME", home.clone()),
        ("${HOME}", home.clone()),
        ("$env:USERPROFILE", std::env::var("USERPROFILE").ok()),
        ("%USERPROFILE%", std::env::var("USERPROFILE").ok()),
        ("$PWD", Some(cwd_s.clone())),
        ("${PWD}", Some(cwd_s.clone())),
    ] {
        if expanded.len() >= name.len() && expanded[..name.len()].eq_ignore_ascii_case(name) {
            if let Some(v) = val {
                expanded = format!("{}{}", v, &expanded[name.len()..]);
            }
        }
    }
    // An unresolved variable: keep only the literal prefix before it.
    let cut = expanded
        .find(['$', '%', '`'])
        .map(|i| expanded[..i].to_string());
    let literal = match cut {
        Some(prefix) => {
            let trimmed = prefix
                .rsplit_once(['/', '\\'])
                .map(|(a, _)| a.to_string())
                .unwrap_or_default();
            if trimmed.is_empty() && !prefix.starts_with('/') && !prefix.starts_with('\\') {
                if prefix.is_empty() {
                    // Starts with a variable: could be anywhere.
                    return true;
                }
                ".".to_string()
            } else if trimmed.is_empty() {
                "/".to_string()
            } else {
                trimmed
            }
        }
        None => expanded,
    };
    let cwd_abs = canonical_apath(&cwd_s, None, style);
    let target = canonical_apath(&literal, cwd_abs.as_ref(), style);
    let bound = canonical_apath(&boundary.to_string_lossy(), cwd_abs.as_ref(), style);
    match (target, bound) {
        (Some(t), Some(b)) => !t.starts_with(&b),
        _ => true,
    }
}

fn looks_windows(s: &str) -> bool {
    let c: Vec<char> = s.chars().take(3).collect();
    (c.len() >= 2 && c[0].is_ascii_alphabetic() && c[1] == ':') || s.starts_with("\\\\")
}

/// Lexical resolution, then symlink resolution of the longest existing prefix.
fn canonical_apath(s: &str, cwd: Option<&APath>, style: Style) -> Option<APath> {
    let s = s.strip_prefix(r"\\?\").unwrap_or(s);
    let lexical = resolve(s, cwd, style)?;
    // Walk down from the full path to find an existing prefix to canonicalize.
    let mut k = lexical.comps.len();
    loop {
        let prefix = APath {
            root: lexical.root.clone(),
            comps: lexical.comps[..k].to_vec(),
        };
        let native = to_native(&prefix);
        if let Some(native) = native {
            if let Ok(real) = std::fs::canonicalize(&native) {
                let real_s = real.to_string_lossy().to_string();
                let real_s = real_s.strip_prefix(r"\\?\").unwrap_or(&real_s).to_string();
                if let Some(mut base) = resolve(&real_s, None, style) {
                    for c in &lexical.comps[k..] {
                        base.comps.push(c.clone());
                    }
                    return Some(base);
                }
            }
        }
        if k == 0 {
            break;
        }
        k -= 1;
    }
    Some(lexical)
}

fn to_native(p: &APath) -> Option<std::path::PathBuf> {
    match &p.root {
        Root::Unix => {
            if cfg!(windows) {
                None
            } else {
                Some(std::path::PathBuf::from(p.display()))
            }
        }
        Root::Drive(_) | Root::Unc(_) => {
            if cfg!(windows) {
                Some(std::path::PathBuf::from(p.display()))
            } else {
                None
            }
        }
        Root::Ps(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UNIX: Style = Style {
        backslash: false,
        windows: false,
        pwsh: false,
    };
    const WIN_BASH: Style = Style {
        backslash: true,
        windows: true,
        pwsh: false,
    };
    const PWSH: Style = Style {
        backslash: true,
        windows: true,
        pwsh: true,
    };

    fn places_unix() -> Places {
        Places {
            home: APath::unix(&["home", "dev"]),
            home_known: true,
            temps: vec![APath::unix(&["tmp"])],
            workspace: Some(APath::unix(&["home", "dev", "proj"])),
        }
    }

    #[test]
    fn resolves_unix() {
        let cwd = APath::unix(&["home", "dev", "proj"]);
        let p = resolve("../x/./y/", Some(&cwd), UNIX).unwrap();
        assert_eq!(p.display(), "/home/dev/x/y");
        assert_eq!(resolve("/../..", None, UNIX).unwrap().display(), "/");
    }

    #[test]
    fn resolves_windows_forms() {
        let cwd = resolve(r"C:\Users\dev\proj", None, PWSH).unwrap();
        assert_eq!(
            resolve("/c/Users/dev", Some(&cwd), WIN_BASH)
                .unwrap()
                .display(),
            r"C:\Users\dev"
        );
        assert_eq!(
            resolve("/mnt/d/data", None, UNIX).unwrap().display(),
            r"D:\data"
        );
        assert_eq!(
            resolve(r"..\..", Some(&cwd), PWSH).unwrap().display(),
            r"C:\Users"
        );
        assert_eq!(
            resolve(r"\Windows", Some(&cwd), PWSH).unwrap().display(),
            r"C:\Windows"
        );
        assert_eq!(
            resolve("HKLM:\\SOFTWARE\\X", Some(&cwd), PWSH)
                .unwrap()
                .root,
            Root::Ps("hklm".into())
        );
        let a = resolve(r"c:\users\DEV", None, PWSH).unwrap();
        assert!(a.equals(&resolve(r"C:\Users\dev", None, PWSH).unwrap()));
    }

    #[test]
    fn classifies() {
        let pl = places_unix();
        let cwd = pl.workspace.clone().unwrap();
        let c = |s: &str| {
            let p = resolve(s, Some(&cwd), UNIX).unwrap();
            classify(&p, s.contains(".."), s.ends_with('*'), &pl)
        };
        assert!(matches!(c("/"), Class::Catastrophic(_)));
        assert!(matches!(c("/home/dev"), Class::Catastrophic(_)));
        assert!(matches!(c("/home/dev/Documents"), Class::Catastrophic(_)));
        assert!(matches!(c("/*"), Class::Catastrophic(_)));
        assert!(matches!(c("/etc"), Class::Catastrophic(_)));
        assert_eq!(c("/etc/nginx"), Class::Outside);
        assert_eq!(c("node_modules"), Class::Scratch);
        assert_eq!(c("src/build"), Class::Scratch);
        assert_eq!(c("src"), Class::Inside);
        assert_eq!(c("."), Class::Workspace);
        assert_eq!(c("*"), Class::Workspace);
        assert_eq!(c("/tmp"), Class::TempRoot);
        assert_eq!(c("/tmp/x"), Class::Scratch);
        assert_eq!(c("/tmp/../var/x"), Class::Outside);
        assert_eq!(c("../build"), Class::Outside);
        assert_eq!(c("/home/dev/build"), Class::Outside);
        assert_eq!(c("/home/dev/.cache/pip"), Class::Scratch);
        assert_eq!(c("/srv/app/dist"), Class::Scratch);
        assert_eq!(c("/usr/lib/node_modules"), Class::Outside);
    }
}
