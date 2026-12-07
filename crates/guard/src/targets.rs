//! Best-effort list of paths a command writes or deletes, for the freeze boundary.

use crate::lex::{parse, Cmd, Lang, Node, RedirKind, Word};

fn lit(w: &Word) -> String {
    w.literal().unwrap_or_else(|| w.text())
}

fn base(s: &str) -> String {
    let b = s
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(s)
        .to_ascii_lowercase();
    b.strip_suffix(".exe").map(|x| x.to_string()).unwrap_or(b)
}

fn is_sink(t: &str) -> bool {
    let l = t.to_ascii_lowercase();
    matches!(
        l.as_str(),
        "/dev/null"
            | "/dev/stdout"
            | "/dev/stderr"
            | "/dev/tty"
            | "nul"
            | "$null"
            | "nul:"
            | "con"
            | "-"
            | ""
    ) || l.starts_with("/dev/fd/")
        || l.starts_with('&')
}

fn operands(args: &[Word]) -> Vec<String> {
    let mut out = Vec::new();
    let mut end = false;
    for w in args {
        let t = lit(w);
        if !end && t == "--" {
            end = true;
            continue;
        }
        if !end && t.starts_with('-') && t.len() > 1 {
            continue;
        }
        out.push(t);
    }
    out
}

/// PowerShell: values of the named parameters plus positionals.
fn ps_paths(args: &[Word], names: &[&str], positional_index: Option<usize>) -> Vec<String> {
    let mut out = Vec::new();
    let mut pos = Vec::new();
    let mut j = 0;
    while j < args.len() {
        let t = lit(&args[j]);
        if t.starts_with('-') && t.len() > 1 && !args[j].quoted {
            let p = t[1..].to_ascii_lowercase();
            let (p, inline) = match p.find(':') {
                Some(c) => (p[..c].to_string(), Some(t[c + 2..].to_string())),
                None => (p, None),
            };
            let is_named = names
                .iter()
                .any(|n| *n == p || (p.len() >= 2 && n.starts_with(&p)));
            let is_switch = matches!(
                p.as_str(),
                "recurse"
                    | "r"
                    | "force"
                    | "fo"
                    | "whatif"
                    | "confirm"
                    | "append"
                    | "nonewline"
                    | "passthru"
                    | "verbose"
                    | "noclobber"
            );
            if is_named {
                match inline {
                    Some(v) if !v.is_empty() => out.push(v),
                    _ => {
                        if let Some(w) = args.get(j + 1) {
                            out.push(lit(w));
                        }
                        j += 1;
                    }
                }
            } else if !is_switch && inline.is_none() {
                j += 1; // some other parameter with a value
            }
        } else {
            pos.push(lit(&args[j]));
        }
        j += 1;
    }
    match positional_index {
        Some(i) => {
            if let Some(p) = pos.get(i) {
                out.push(p.clone());
            }
        }
        None => out.extend(pos),
    }
    out
}

/// Paths written or deleted by one simple command (no recursion into nested shells).
pub(crate) fn cmd_targets(cmd: &Cmd, lang: Lang) -> Vec<String> {
    let mut out = Vec::new();
    for r in &cmd.redirs {
        if matches!(r.kind, RedirKind::Out | RedirKind::Append) {
            let t = lit(&r.target);
            if !is_sink(&t) {
                out.push(t);
            }
        }
    }
    // Skip wrappers.
    let mut words = &cmd.words[..];
    loop {
        let n = match words.first() {
            Some(w) => base(&lit(w)),
            None => return out,
        };
        if matches!(
            n.as_str(),
            "sudo" | "doas" | "nohup" | "time" | "nice" | "env" | "command" | "builtin" | "exec"
        ) {
            words = &words[1..];
            while let Some(w) = words.first() {
                let t = lit(w);
                if t.starts_with('-') || (n == "env" && t.contains('=')) {
                    words = &words[1..];
                } else {
                    break;
                }
            }
            continue;
        }
        break;
    }
    let name = base(&lit(&words[0]));
    let args = &words[1..];
    let ps = lang == Lang::Pwsh;
    match name.as_str() {
        "rm" | "rmdir" | "ri" | "del" | "erase" | "rd" | "remove-item" if ps => {
            out.extend(ps_paths(args, &["path", "literalpath"], None));
        }
        "rd" | "rmdir" | "del" | "erase"
            if lang == Lang::Cmd
                || args
                    .iter()
                    .any(|w| lit(w).starts_with('/') && lit(w).len() == 2) =>
        {
            out.extend(
                args.iter()
                    .map(lit)
                    .filter(|t| !(t.starts_with('/') && t.len() <= 3)),
            );
        }
        "rm" | "unlink" | "shred" | "rmdir" | "rimraf" | "touch" | "mkdir" => {
            out.extend(operands(args))
        }
        "tee" => out.extend(operands(args)),
        "mv" => out.extend(operands(args)),
        "cp" | "install" | "ln" | "xcopy" | "robocopy" => {
            let ops = operands(args);
            if let Some(pos) = args.iter().position(|w| lit(w) == "-t") {
                if let Some(w) = args.get(pos + 1) {
                    out.push(lit(w));
                }
            } else if ops.len() >= 2 {
                out.push(ops[ops.len() - 1].clone());
            }
        }
        "truncate" => {
            let mut j = 0;
            while j < args.len() {
                let t = lit(&args[j]);
                if t == "-s" || t == "-r" || t == "--size" || t == "--reference" {
                    j += 2;
                    continue;
                }
                if !t.starts_with('-') {
                    out.push(t);
                }
                j += 1;
            }
        }
        "chmod" | "chown" | "chgrp" => {
            let ops = operands(args);
            if ops.len() >= 2 {
                out.extend(ops[1..].iter().cloned());
            }
        }
        "sed" | "perl" => {
            let inplace = args.iter().any(|w| {
                let t = lit(w);
                t.starts_with("-i")
                    || t == "--in-place"
                    || t.starts_with("--in-place=")
                    || (t.starts_with('-')
                        && !t.starts_with("--")
                        && t.contains('i')
                        && name == "perl")
            });
            if inplace {
                let has_script_flag = args
                    .iter()
                    .any(|w| matches!(lit(w).as_str(), "-e" | "-f" | "--expression" | "--file"));
                let mut ops = Vec::new();
                let mut j = 0;
                while j < args.len() {
                    let t = lit(&args[j]);
                    if matches!(t.as_str(), "-e" | "-f" | "--expression" | "--file") {
                        j += 2;
                        continue;
                    }
                    if !t.starts_with('-') {
                        ops.push(t);
                    }
                    j += 1;
                }
                if !has_script_flag && !ops.is_empty() {
                    ops.remove(0);
                }
                out.extend(ops);
            }
        }
        "dd" => {
            for w in args {
                if let Some(of) = lit(w).strip_prefix("of=") {
                    out.push(of.to_string());
                }
            }
        }
        "curl" | "wget" => {
            let mut j = 0;
            while j < args.len() {
                let t = lit(&args[j]);
                if t == "-o" || t == "--output" || (name == "wget" && t == "-O") {
                    if let Some(w) = args.get(j + 1) {
                        let v = lit(w);
                        if !is_sink(&v) {
                            out.push(v);
                        }
                    }
                    j += 1;
                }
                j += 1;
            }
        }
        "set-content" | "add-content" | "clear-content" | "sc" | "ac" | "clc" => {
            out.extend(ps_paths(args, &["path", "literalpath"], Some(0)));
        }
        "out-file" => out.extend(ps_paths(
            args,
            &["filepath", "literalpath", "path"],
            Some(0),
        )),
        "tee-object" => out.extend(ps_paths(
            args,
            &["filepath", "literalpath", "path"],
            Some(0),
        )),
        "new-item" | "ni" => out.extend(ps_paths(args, &["path"], Some(0))),
        "copy-item" | "cpi" | "copy" if ps => out.extend(ps_paths(args, &["destination"], Some(1))),
        "move-item" | "mi" | "move" if ps => {
            out.extend(ps_paths(args, &["path", "literalpath"], Some(0)));
            out.extend(ps_paths(args, &["destination"], Some(1)));
        }
        "rename-item" | "rni" => out.extend(ps_paths(args, &["path", "literalpath"], Some(0))),
        "expand-archive" => out.extend(ps_paths(args, &["destinationpath"], Some(1))),
        "invoke-webrequest" | "iwr" => out.extend(ps_paths(args, &["outfile"], Some(usize::MAX))),
        _ => {}
    }
    out.retain(|t| !t.is_empty() && !is_sink(t));
    out
}

fn join(prefix: &Option<String>, t: &str) -> String {
    let absolute = t.starts_with('/')
        || t.starts_with('\\')
        || t.starts_with('~')
        || t.starts_with('$')
        || t.starts_with('%')
        || (t.len() >= 2 && t.as_bytes()[1] == b':');
    match prefix {
        Some(p) if !absolute => {
            let sep = if p.contains('\\') && !p.contains('/') {
                "\\"
            } else {
                "/"
            };
            format!("{}{}{}", p.trim_end_matches(['/', '\\']), sep, t)
        }
        _ => t.to_string(),
    }
}

fn walk(
    nodes: &[Node],
    lang: Lang,
    prefix: &mut Option<String>,
    out: &mut Vec<String>,
    depth: usize,
) {
    if depth > 8 {
        return;
    }
    for n in nodes {
        match n {
            Node::Sub { nodes, .. } => {
                let mut p2 = prefix.clone();
                walk(nodes, lang, &mut p2, out, depth + 1);
            }
            Node::Cmd(c) => {
                for w in c.words.iter().chain(c.redirs.iter().map(|r| &r.target)) {
                    for code in w.substs() {
                        let mut p2 = prefix.clone();
                        walk(&parse(code, lang), lang, &mut p2, out, depth + 1);
                    }
                }
                let name = c.words.first().map(|w| base(&lit(w))).unwrap_or_default();
                // cd: remember where relative paths now point.
                if matches!(
                    name.as_str(),
                    "cd" | "pushd" | "set-location" | "sl" | "chdir"
                ) && !c.pipe_in
                    && !c.pipe_out
                {
                    if let Some(w) = c.words.get(1) {
                        let t = lit(w);
                        if t != "-" {
                            *prefix = Some(join(prefix, &t));
                        }
                    }
                    continue;
                }
                // Nested shells.
                let args = &c.words[1.min(c.words.len())..];
                let script = |flag_pred: &dyn Fn(&str) -> bool| -> Option<String> {
                    let pos = args.iter().position(|w| flag_pred(&lit(w)))?;
                    let rest: Vec<String> = args[pos + 1..].iter().map(|w| w.text()).collect();
                    Some(rest.join(" "))
                };
                let nested = match name.as_str() {
                    "bash" | "sh" | "zsh" | "dash" | "ksh" => script(&|t: &str| {
                        t.starts_with('-') && !t.starts_with("--") && t.contains('c')
                    })
                    .map(|s| (s, Lang::Bash)),
                    "pwsh" | "powershell" => script(&|t: &str| {
                        let l = t.to_ascii_lowercase();
                        l == "-c" || l == "-command" || l == "-com" || l == "-comm"
                    })
                    .map(|s| (s, Lang::Pwsh)),
                    "cmd" => script(&|t: &str| {
                        let l = t.to_ascii_lowercase();
                        l == "/c" || l == "//c" || l == "/k"
                    })
                    .map(|s| (s.trim_matches('"').to_string(), Lang::Cmd)),
                    _ => None,
                };
                if let Some((s, l2)) = nested {
                    let mut p2 = prefix.clone();
                    walk(&parse(&s, l2), l2, &mut p2, out, depth + 1);
                    continue;
                }
                for t in cmd_targets(c, lang) {
                    out.push(join(prefix, &t));
                }
            }
        }
    }
}

pub(crate) fn write_targets_impl(command: &str, lang: Lang) -> Vec<String> {
    let mut out = Vec::new();
    let mut prefix = None;
    walk(&parse(command, lang), lang, &mut prefix, &mut out, 0);
    let mut seen = std::collections::HashSet::new();
    out.retain(|t| seen.insert(t.clone()));
    out
}
