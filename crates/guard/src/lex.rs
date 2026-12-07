//! A small, forgiving shell lexer and parser for Bash, PowerShell and cmd.exe.
//!
//! It never fails: malformed input (an unclosed quote, a stray paren) is read as far as it
//! goes. It does not evaluate anything. Words keep variables and command substitutions as
//! separate parts so later stages can resolve what they can and treat the rest as unknown.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Lang {
    Bash,
    Pwsh,
    Cmd,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Part {
    /// Literal text, quoted or not.
    Lit(String),
    /// A variable reference: `$NAME`, `${NAME}`, `$env:NAME`, `%NAME%`.
    Var(String),
    /// Code that runs to produce text: `$(...)`, backticks, `<(...)`, PowerShell `(...)`.
    Subst(String),
    /// A leading unquoted `~` or `~user`.
    Tilde(String),
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Word {
    pub parts: Vec<Part>,
    /// Some part of the word was quoted or escaped.
    pub quoted: bool,
    /// An unquoted glob character (`*`, `?`, `[`) appears.
    pub glob: bool,
    /// `$IFS` / `${IFS}` appears (a classic way to hide spaces).
    pub ifs: bool,
    /// A quote was opened and never closed (e.g. a Windows path ending in `\"`).
    pub unbalanced: bool,
}

impl Word {
    pub fn lit(s: &str) -> Word {
        Word {
            parts: vec![Part::Lit(s.to_string())],
            ..Default::default()
        }
    }

    /// The word's text if it is fully literal.
    pub fn literal(&self) -> Option<String> {
        let mut s = String::new();
        for p in &self.parts {
            match p {
                Part::Lit(t) => s.push_str(t),
                _ => return None,
            }
        }
        Some(s)
    }

    /// The word as a reader would see it: variables as `$NAME`, code as `$(...)`.
    pub fn text(&self) -> String {
        let mut s = String::new();
        for p in &self.parts {
            match p {
                Part::Lit(t) => s.push_str(t),
                Part::Var(v) => {
                    s.push('$');
                    s.push_str(v);
                }
                Part::Subst(c) => {
                    s.push_str("$(");
                    s.push_str(c);
                    s.push(')');
                }
                Part::Tilde(u) => {
                    s.push('~');
                    s.push_str(u);
                }
            }
        }
        s
    }

    pub fn is_dynamic(&self) -> bool {
        self.parts
            .iter()
            .any(|p| matches!(p, Part::Var(_) | Part::Subst(_)))
    }

    pub fn substs(&self) -> impl Iterator<Item = &String> {
        self.parts.iter().filter_map(|p| match p {
            Part::Subst(s) => Some(s),
            _ => None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RedirKind {
    /// `>` and friends: truncates or creates the target.
    Out,
    /// `>>`
    Append,
    /// `<`
    In,
    /// `<<` heredoc
    HereDoc,
    /// `<<<` here-string
    HereStr,
    /// `>&2`, `2>&1`: no file involved
    Dup,
}

#[derive(Clone, Debug)]
pub(crate) struct Redir {
    pub kind: RedirKind,
    #[allow(dead_code)]
    pub fd: Option<String>,
    pub target: Word,
    /// Heredoc body and whether it expands `$(...)` (unquoted delimiter).
    pub body: Option<(String, bool)>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Cmd {
    pub assigns: Vec<(String, Word)>,
    pub words: Vec<Word>,
    pub redirs: Vec<Redir>,
    pub pipe_in: bool,
    pub pipe_out: bool,
    pub background: bool,
}

impl Cmd {
    pub fn is_empty(&self) -> bool {
        self.words.is_empty() && self.assigns.is_empty() && self.redirs.is_empty()
    }
}

#[derive(Clone, Debug)]
pub(crate) enum Node {
    Cmd(Cmd),
    /// A subshell or group: its own scope for `cd`.
    Sub {
        nodes: Vec<Node>,
        #[allow(dead_code)]
        pipe_in: bool,
        pipe_out: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SepKind {
    Seq,
    Amp,
}

#[derive(Debug)]
enum Tok {
    Word(Word),
    Sep(SepKind),
    Pipe,
    LParen,
    RParen,
    /// PowerShell braces (script blocks): read as statement separators.
    Brace,
    Redir(Redir),
    HereDoc {
        idx: usize,
        expand: bool,
    },
}

const MAX_GROUP_DEPTH: usize = 64;

struct Lexer {
    c: Vec<char>,
    i: usize,
    lang: Lang,
    /// Heredocs waiting for the next newline: (delimiter, strip tabs, body index).
    pending: Vec<(String, bool, usize)>,
    bodies: Vec<String>,
}

fn is_ident_start(ch: char) -> bool {
    ch.is_ascii_alphabetic() || ch == '_'
}

fn is_ident(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

impl Lexer {
    fn new(src: &str, lang: Lang) -> Self {
        Lexer {
            c: src.chars().collect(),
            i: 0,
            lang,
            pending: Vec::new(),
            bodies: Vec::new(),
        }
    }

    fn peek(&self, k: usize) -> Option<char> {
        self.c.get(self.i + k).copied()
    }

    fn at(&self, j: usize) -> Option<char> {
        self.c.get(j).copied()
    }

    fn starts_with(&self, j: usize, s: &str) -> bool {
        s.chars()
            .enumerate()
            .all(|(k, ch)| self.at(j + k) == Some(ch))
    }

    fn slice(&self, a: usize, b: usize) -> String {
        let b = b.min(self.c.len());
        if a >= b {
            return String::new();
        }
        self.c[a..b].iter().collect()
    }

    fn is_meta(&self, ch: char) -> bool {
        match self.lang {
            Lang::Bash => matches!(
                ch,
                ' ' | '\t' | '\n' | '\r' | ';' | '&' | '|' | '(' | ')' | '<' | '>'
            ),
            Lang::Pwsh => matches!(
                ch,
                ' ' | '\t' | '\n' | '\r' | ';' | '|' | ')' | '{' | '}' | ',' | '>'
            ),
            Lang::Cmd => matches!(
                ch,
                ' ' | '\t' | '\n' | '\r' | '&' | '|' | '(' | ')' | '<' | '>'
            ),
        }
    }

    fn tokens(&mut self) -> Vec<Tok> {
        let mut out = Vec::new();
        let n = self.c.len();
        while self.i < n {
            let ch = self.c[self.i];
            match ch {
                ' ' | '\t' | '\r' => {
                    self.i += 1;
                }
                '\\' if self.lang == Lang::Bash && self.peek(1) == Some('\n') => self.i += 2,
                '\\' if self.lang == Lang::Bash
                    && self.peek(1) == Some('\r')
                    && self.peek(2) == Some('\n') =>
                {
                    self.i += 3
                }
                '`' if self.lang == Lang::Pwsh && self.peek(1) == Some('\n') => self.i += 2,
                '^' if self.lang == Lang::Cmd && self.peek(1) == Some('\n') => self.i += 2,
                '\n' => {
                    self.i += 1;
                    out.push(Tok::Sep(SepKind::Seq));
                    self.read_heredoc_bodies();
                }
                '#' if self.lang != Lang::Cmd => {
                    while self.i < n && self.c[self.i] != '\n' {
                        self.i += 1;
                    }
                }
                '<' if self.lang == Lang::Pwsh && self.peek(1) == Some('#') => {
                    self.i += 2;
                    while self.i < n && !self.starts_with(self.i, "#>") {
                        self.i += 1;
                    }
                    self.i = (self.i + 2).min(n);
                }
                ';' => {
                    self.i += 1;
                    while self.peek(0) == Some(';') || self.peek(0) == Some('&') {
                        self.i += 1;
                    }
                    out.push(Tok::Sep(SepKind::Seq));
                }
                '&' => {
                    if self.peek(1) == Some('&') {
                        self.i += 2;
                        out.push(Tok::Sep(SepKind::Seq));
                    } else if self.lang == Lang::Bash && self.peek(1) == Some('>') {
                        // &> file, &>> file
                        self.i += 2;
                        let kind = if self.peek(0) == Some('>') {
                            self.i += 1;
                            RedirKind::Append
                        } else {
                            RedirKind::Out
                        };
                        let target = self.read_redir_target();
                        out.push(Tok::Redir(Redir {
                            kind,
                            fd: Some("&".into()),
                            target,
                            body: None,
                        }));
                    } else if self.lang == Lang::Pwsh {
                        self.i += 1;
                        // Call operator at command start; a trailing & (background) otherwise.
                        let at_start = matches!(
                            out.last(),
                            None | Some(Tok::Sep(_)) | Some(Tok::Pipe) | Some(Tok::Brace)
                        );
                        if !at_start {
                            out.push(Tok::Sep(SepKind::Amp));
                        }
                    } else if self.lang == Lang::Cmd {
                        self.i += 1;
                        out.push(Tok::Sep(SepKind::Seq));
                    } else {
                        self.i += 1;
                        out.push(Tok::Sep(SepKind::Amp));
                    }
                }
                '|' => {
                    if self.peek(1) == Some('|') {
                        self.i += 2;
                        out.push(Tok::Sep(SepKind::Seq));
                    } else {
                        self.i += 1;
                        if self.peek(0) == Some('&') && self.lang == Lang::Bash {
                            self.i += 1;
                        }
                        out.push(Tok::Pipe);
                    }
                }
                '(' if self.lang != Lang::Pwsh => {
                    if self.lang == Lang::Bash && self.peek(1) == Some('(') {
                        // (( arithmetic )): skip it entirely
                        let (_, end) = self.scan_group(self.i + 1, '(', ')');
                        self.i = end;
                        if self.peek(0) == Some(')') {
                            self.i += 1;
                        }
                        continue;
                    }
                    self.i += 1;
                    out.push(Tok::LParen);
                }
                ')' => {
                    self.i += 1;
                    out.push(Tok::RParen);
                }
                '{' | '}' if self.lang == Lang::Pwsh => {
                    self.i += 1;
                    out.push(Tok::Brace);
                }
                ',' if self.lang == Lang::Pwsh => {
                    self.i += 1;
                }
                _ => {
                    if let Some(tok) = self.try_redir() {
                        out.push(tok);
                        continue;
                    }
                    let start = self.i;
                    let w = self.read_word();
                    if self.i == start {
                        // Nothing consumed: skip the char so we always make progress.
                        self.i += 1;
                        continue;
                    }
                    // PowerShell stop-parsing token: the rest of the line is literal.
                    if self.lang == Lang::Pwsh && w.literal().as_deref() == Some("--%") {
                        let s = self.i;
                        while self.i < n && self.c[self.i] != '\n' {
                            self.i += 1;
                        }
                        for piece in self.slice(s, self.i).split_whitespace() {
                            out.push(Tok::Word(Word::lit(piece)));
                        }
                        continue;
                    }
                    out.push(Tok::Word(w));
                }
            }
        }
        out
    }

    fn read_heredoc_bodies(&mut self) {
        let pending = std::mem::take(&mut self.pending);
        let n = self.c.len();
        for (delim, strip, idx) in pending {
            let mut body = String::new();
            loop {
                if self.i >= n {
                    break;
                }
                let ls = self.i;
                while self.i < n && self.c[self.i] != '\n' {
                    self.i += 1;
                }
                let line = self.slice(ls, self.i);
                if self.i < n {
                    self.i += 1;
                }
                let cmp = if strip {
                    line.trim_start_matches('\t')
                } else {
                    line.as_str()
                };
                if cmp.trim_end_matches('\r') == delim {
                    break;
                }
                body.push_str(&line);
                body.push('\n');
            }
            if let Some(slot) = self.bodies.get_mut(idx) {
                *slot = body;
            }
        }
    }

    /// Redirection operators. Returns None if the input here is not one.
    fn try_redir(&mut self) -> Option<Tok> {
        let start = self.i;
        let mut j = self.i;
        let mut fd = String::new();
        while let Some(d) = self.at(j) {
            if d.is_ascii_digit() || (self.lang == Lang::Pwsh && d == '*' && fd.is_empty()) {
                fd.push(d);
                j += 1;
            } else {
                break;
            }
        }
        let op = self.at(j)?;
        if op != '<' && op != '>' {
            return None;
        }
        if self.lang == Lang::Pwsh && op == '<' {
            return None;
        }
        // Process substitution <( ... ) / >( ... ) is a word, not a redirection.
        if self.lang == Lang::Bash && fd.is_empty() && self.at(j + 1) == Some('(') {
            return None;
        }
        let fd = if fd.is_empty() { None } else { Some(fd) };
        self.i = j;
        if op == '>' {
            self.i += 1;
            let mut kind = RedirKind::Out;
            match self.peek(0) {
                Some('>') => {
                    self.i += 1;
                    kind = RedirKind::Append;
                }
                Some('|') if self.lang == Lang::Bash => self.i += 1,
                Some('&') => {
                    // >&2, 2>&1, >&- ; or >&file (bash only)
                    let k = self.i + 1;
                    let next = self.at(k);
                    if matches!(next, Some(c) if c.is_ascii_digit() || c == '-') {
                        self.i = k;
                        while matches!(self.peek(0), Some(c) if c.is_ascii_digit() || c == '-') {
                            self.i += 1;
                        }
                        return Some(Tok::Redir(Redir {
                            kind: RedirKind::Dup,
                            fd,
                            target: Word::default(),
                            body: None,
                        }));
                    }
                    self.i += 1;
                }
                _ => {}
            }
            let target = self.read_redir_target();
            return Some(Tok::Redir(Redir {
                kind,
                fd,
                target,
                body: None,
            }));
        }
        // op == '<'
        self.i += 1;
        if self.lang == Lang::Bash && self.peek(0) == Some('<') {
            if self.peek(1) == Some('<') {
                self.i += 2;
                let target = self.read_redir_target();
                return Some(Tok::Redir(Redir {
                    kind: RedirKind::HereStr,
                    fd,
                    target,
                    body: None,
                }));
            }
            self.i += 1;
            let strip = if self.peek(0) == Some('-') {
                self.i += 1;
                true
            } else {
                false
            };
            let dw = self.read_redir_target();
            let expand = !dw.quoted;
            let delim = dw.literal().unwrap_or_else(|| dw.text());
            let idx = self.bodies.len();
            self.bodies.push(String::new());
            self.pending.push((delim, strip, idx));
            return Some(Tok::HereDoc { idx, expand });
        }
        match self.peek(0) {
            Some('&') => {
                self.i += 1;
                while matches!(self.peek(0), Some(c) if c.is_ascii_digit() || c == '-') {
                    self.i += 1;
                }
                return Some(Tok::Redir(Redir {
                    kind: RedirKind::Dup,
                    fd,
                    target: Word::default(),
                    body: None,
                }));
            }
            Some('>') => {
                self.i += 1;
            }
            _ => {}
        }
        let target = self.read_redir_target();
        if self.i == start {
            return None;
        }
        Some(Tok::Redir(Redir {
            kind: RedirKind::In,
            fd,
            target,
            body: None,
        }))
    }

    fn read_redir_target(&mut self) -> Word {
        while matches!(self.peek(0), Some(' ') | Some('\t')) {
            self.i += 1;
        }
        self.read_word()
    }

    fn read_word(&mut self) -> Word {
        match self.lang {
            Lang::Bash => self.read_word_bash(),
            Lang::Pwsh => self.read_word_pwsh(),
            Lang::Cmd => self.read_word_cmd(),
        }
    }

    fn flush(buf: &mut String, parts: &mut Vec<Part>) {
        if !buf.is_empty() {
            match parts.last_mut() {
                Some(Part::Lit(prev)) => prev.push_str(buf),
                _ => parts.push(Part::Lit(buf.clone())),
            }
            buf.clear();
        }
    }

    fn read_word_bash(&mut self) -> Word {
        let mut w = Word::default();
        let mut buf = String::new();
        let n = self.c.len();
        let start = self.i;
        while self.i < n {
            let ch = self.c[self.i];
            if (ch == '<' || ch == '>') && self.peek(1) == Some('(') {
                // process substitution
                let (inner, end) = self.scan_group(self.i + 1, '(', ')');
                Self::flush(&mut buf, &mut w.parts);
                w.parts.push(Part::Subst(inner));
                self.i = end + 1;
                continue;
            }
            if self.is_meta(ch) {
                break;
            }
            match ch {
                '\\' => {
                    w.quoted = true;
                    match self.peek(1) {
                        Some('\n') => self.i += 2,
                        Some(x) => {
                            buf.push(x);
                            self.i += 2;
                        }
                        None => self.i += 1,
                    }
                }
                '\'' => {
                    w.quoted = true;
                    self.i += 1;
                    while self.i < n && self.c[self.i] != '\'' {
                        buf.push(self.c[self.i]);
                        self.i += 1;
                    }
                    if self.i >= n {
                        w.unbalanced = true;
                    }
                    self.i += 1;
                }
                '"' => {
                    w.quoted = true;
                    self.i += 1;
                    self.read_dquote_bash(&mut w, &mut buf);
                }
                '$' if self.peek(1) == Some('\'') => {
                    w.quoted = true;
                    self.i += 2;
                    self.read_ansi_c(&mut buf);
                }
                '$' if self.peek(1) == Some('"') => {
                    w.quoted = true;
                    self.i += 2;
                    self.read_dquote_bash(&mut w, &mut buf);
                }
                '$' => {
                    self.read_dollar_bash(&mut w, &mut buf);
                }
                '`' => {
                    let (inner, end) = self.scan_backtick(self.i);
                    Self::flush(&mut buf, &mut w.parts);
                    w.parts.push(Part::Subst(inner));
                    self.i = end;
                }
                '~' if self.i == start => {
                    let mut user = String::new();
                    let mut j = self.i + 1;
                    while let Some(x) = self.at(j) {
                        if x.is_ascii_alphanumeric() || x == '_' || x == '-' || x == '.' {
                            user.push(x);
                            j += 1;
                        } else {
                            break;
                        }
                    }
                    let next = self.at(j);
                    if next.is_none()
                        || next == Some('/')
                        || next.map(|x| self.is_meta(x)) == Some(true)
                    {
                        w.parts.push(Part::Tilde(user));
                        self.i = j;
                    } else {
                        buf.push('~');
                        self.i += 1;
                    }
                }
                '*' | '?' | '[' => {
                    w.glob = true;
                    buf.push(ch);
                    self.i += 1;
                }
                _ => {
                    buf.push(ch);
                    self.i += 1;
                }
            }
        }
        Self::flush(&mut buf, &mut w.parts);
        w
    }

    fn read_dquote_bash(&mut self, w: &mut Word, buf: &mut String) {
        let n = self.c.len();
        let was = w.unbalanced;
        w.unbalanced = true;
        while self.i < n {
            let ch = self.c[self.i];
            match ch {
                '"' => {
                    self.i += 1;
                    w.unbalanced = was;
                    return;
                }
                '\\' => match self.peek(1) {
                    Some(x @ ('$' | '`' | '"' | '\\')) => {
                        buf.push(x);
                        self.i += 2;
                    }
                    Some('\n') => self.i += 2,
                    _ => {
                        buf.push('\\');
                        self.i += 1;
                    }
                },
                '$' => self.read_dollar_bash(w, buf),
                '`' => {
                    let (inner, end) = self.scan_backtick(self.i);
                    Self::flush(buf, &mut w.parts);
                    w.parts.push(Part::Subst(inner));
                    self.i = end;
                }
                _ => {
                    buf.push(ch);
                    self.i += 1;
                }
            }
        }
    }

    fn read_ansi_c(&mut self, buf: &mut String) {
        let n = self.c.len();
        while self.i < n {
            let ch = self.c[self.i];
            if ch == '\'' {
                self.i += 1;
                return;
            }
            if ch == '\\' {
                let e = self.peek(1);
                self.i += 2;
                match e {
                    Some('n') => buf.push('\n'),
                    Some('t') => buf.push('\t'),
                    Some('r') => buf.push('\r'),
                    Some('0'..='7') => {
                        let mut v: u32 = e.and_then(|d| d.to_digit(8)).unwrap_or(0);
                        let mut k = 0;
                        while k < 2 {
                            match self.peek(0).and_then(|d| d.to_digit(8)) {
                                Some(d) => {
                                    v = v * 8 + d;
                                    self.i += 1;
                                    k += 1;
                                }
                                None => break,
                            }
                        }
                        if let Some(c) = char::from_u32(v) {
                            buf.push(c);
                        }
                    }
                    Some('x') => {
                        let mut v: u32 = 0;
                        let mut k = 0;
                        while k < 2 {
                            match self.peek(0).and_then(|d| d.to_digit(16)) {
                                Some(d) => {
                                    v = v * 16 + d;
                                    self.i += 1;
                                    k += 1;
                                }
                                None => break,
                            }
                        }
                        if let Some(c) = char::from_u32(v) {
                            buf.push(c);
                        }
                    }
                    Some(x) => buf.push(x),
                    None => {}
                }
                continue;
            }
            buf.push(ch);
            self.i += 1;
        }
    }

    fn read_dollar_bash(&mut self, w: &mut Word, buf: &mut String) {
        // at '$'
        match self.peek(1) {
            Some('(') => {
                if self.peek(2) == Some('(') {
                    let (_, end) = self.scan_group(self.i + 2, '(', ')');
                    self.i = end + 1;
                    if self.peek(0) == Some(')') {
                        self.i += 1;
                    }
                    Self::flush(buf, &mut w.parts);
                    w.parts.push(Part::Var("((arith))".into()));
                    return;
                }
                let (inner, end) = self.scan_group(self.i + 1, '(', ')');
                Self::flush(buf, &mut w.parts);
                w.parts.push(Part::Subst(inner));
                self.i = end + 1;
            }
            Some('{') => {
                let (inner, end) = self.scan_group(self.i + 1, '{', '}');
                self.i = end + 1;
                let name: String = inner
                    .trim_start_matches(['!', '#'])
                    .chars()
                    .take_while(|c| is_ident(*c) || matches!(c, '@' | '*' | '?' | '$' | '-'))
                    .collect();
                if name == "IFS" {
                    w.ifs = true;
                }
                Self::flush(buf, &mut w.parts);
                w.parts.push(Part::Var(name));
            }
            Some(x) if is_ident_start(x) => {
                let mut j = self.i + 1;
                let mut name = String::new();
                while let Some(y) = self.at(j) {
                    if is_ident(y) {
                        name.push(y);
                        j += 1;
                    } else {
                        break;
                    }
                }
                if name == "IFS" {
                    w.ifs = true;
                }
                self.i = j;
                Self::flush(buf, &mut w.parts);
                w.parts.push(Part::Var(name));
            }
            Some(x)
                if x.is_ascii_digit() || matches!(x, '@' | '*' | '#' | '?' | '$' | '!' | '-') =>
            {
                self.i += 2;
                Self::flush(buf, &mut w.parts);
                w.parts.push(Part::Var(x.to_string()));
            }
            _ => {
                buf.push('$');
                self.i += 1;
            }
        }
    }

    fn scan_backtick(&self, open: usize) -> (String, usize) {
        let n = self.c.len();
        let mut j = open + 1;
        let mut s = String::new();
        while j < n {
            let ch = self.c[j];
            if ch == '\\' && j + 1 < n {
                let nx = self.c[j + 1];
                if nx == '`' || nx == '\\' || nx == '$' {
                    s.push(nx);
                } else {
                    s.push(ch);
                    s.push(nx);
                }
                j += 2;
                continue;
            }
            if ch == '`' {
                return (s, j + 1);
            }
            s.push(ch);
            j += 1;
        }
        (s, n)
    }

    /// Finds the matching `close` for the `open` char at index `open_idx`.
    /// Returns the inner text and the index of the closing char (or the end of input).
    fn scan_group(&self, open_idx: usize, open: char, close: char) -> (String, usize) {
        let n = self.c.len();
        let mut j = open_idx + 1;
        let mut depth: usize = 0;
        let mut pending: Vec<(String, bool)> = Vec::new();
        let mut word_start = true;
        while j < n {
            let ch = self.c[j];
            match self.lang {
                Lang::Bash => match ch {
                    '\\' => {
                        j += 2;
                        word_start = false;
                        continue;
                    }
                    '\'' => {
                        j += 1;
                        while j < n && self.c[j] != '\'' {
                            j += 1;
                        }
                    }
                    '"' => {
                        j = self.skip_dquote_bash(j + 1);
                        word_start = false;
                        continue;
                    }
                    '`' => {
                        let (_, e) = self.scan_backtick(j);
                        j = e;
                        word_start = false;
                        continue;
                    }
                    '$' if self.at(j + 1) == Some('(') => {
                        let (_, e) = self.scan_group(j + 1, '(', ')');
                        j = e + 1;
                        word_start = false;
                        continue;
                    }
                    '$' if self.at(j + 1) == Some('{') => {
                        let (_, e) = self.scan_group(j + 1, '{', '}');
                        j = e + 1;
                        word_start = false;
                        continue;
                    }
                    '#' if word_start && open == '(' => {
                        while j < n && self.c[j] != '\n' {
                            j += 1;
                        }
                        continue;
                    }
                    '<' if self.at(j + 1) == Some('<') && self.at(j + 2) != Some('<') => {
                        let mut k = j + 2;
                        let strip = self.at(k) == Some('-');
                        if strip {
                            k += 1;
                        }
                        while matches!(self.at(k), Some(' ') | Some('\t')) {
                            k += 1;
                        }
                        let mut delim = String::new();
                        while let Some(x) = self.at(k) {
                            if x == '\'' || x == '"' || x == '\\' {
                                k += 1;
                                continue;
                            }
                            if x.is_whitespace()
                                || matches!(x, ';' | '&' | '|' | ')' | '(' | '<' | '>')
                            {
                                break;
                            }
                            delim.push(x);
                            k += 1;
                        }
                        if !delim.is_empty() {
                            pending.push((delim, strip));
                        }
                        j = k;
                        word_start = false;
                        continue;
                    }
                    '\n' if !pending.is_empty() => {
                        j += 1;
                        for (delim, strip) in std::mem::take(&mut pending) {
                            while j < n {
                                let ls = j;
                                while j < n && self.c[j] != '\n' {
                                    j += 1;
                                }
                                let line = self.slice(ls, j);
                                if j < n {
                                    j += 1;
                                }
                                let cmp = if strip {
                                    line.trim_start_matches('\t')
                                } else {
                                    line.as_str()
                                };
                                if cmp.trim_end_matches('\r') == delim {
                                    break;
                                }
                            }
                        }
                        word_start = true;
                        continue;
                    }
                    _ => {}
                },
                Lang::Pwsh => match ch {
                    '`' => {
                        j += 2;
                        continue;
                    }
                    '\'' => {
                        j += 1;
                        while j < n {
                            if self.c[j] == '\'' {
                                if self.at(j + 1) == Some('\'') {
                                    j += 2;
                                    continue;
                                }
                                break;
                            }
                            j += 1;
                        }
                    }
                    '"' => {
                        j = self.skip_dquote_pwsh(j + 1);
                        continue;
                    }
                    '@' if matches!(self.at(j + 1), Some('\'') | Some('"'))
                        && matches!(self.at(j + 2), Some('\n') | Some('\r')) =>
                    {
                        let q = self.c[j + 1];
                        j += 2;
                        while j < n {
                            if self.c[j] == '\n'
                                && self.at(j + 1) == Some(q)
                                && self.at(j + 2) == Some('@')
                            {
                                j += 3;
                                break;
                            }
                            j += 1;
                        }
                        continue;
                    }
                    '#' if word_start => {
                        while j < n && self.c[j] != '\n' {
                            j += 1;
                        }
                        continue;
                    }
                    _ => {}
                },
                Lang::Cmd => {
                    if ch == '"' {
                        j += 1;
                        while j < n && self.c[j] != '"' {
                            j += 1;
                        }
                    } else if ch == '^' {
                        j += 2;
                        continue;
                    }
                }
            }
            if ch == open {
                depth += 1;
                if depth > MAX_GROUP_DEPTH * 4 {
                    return (self.slice(open_idx + 1, n), n);
                }
            } else if ch == close {
                if depth == 0 {
                    return (self.slice(open_idx + 1, j), j);
                }
                depth -= 1;
            }
            word_start = ch.is_whitespace() || matches!(ch, ';' | '&' | '|' | '(');
            j += 1;
        }
        (self.slice(open_idx + 1, n), n)
    }

    fn skip_dquote_bash(&self, mut j: usize) -> usize {
        let n = self.c.len();
        while j < n {
            match self.c[j] {
                '\\' => j += 2,
                '"' => return j + 1,
                '$' if self.at(j + 1) == Some('(') => {
                    let (_, e) = self.scan_group(j + 1, '(', ')');
                    j = e + 1;
                }
                '`' => {
                    let (_, e) = self.scan_backtick(j);
                    j = e;
                }
                _ => j += 1,
            }
        }
        n
    }

    fn skip_dquote_pwsh(&self, mut j: usize) -> usize {
        let n = self.c.len();
        while j < n {
            match self.c[j] {
                '`' => j += 2,
                '"' => {
                    if self.at(j + 1) == Some('"') {
                        j += 2;
                    } else {
                        return j + 1;
                    }
                }
                '$' if self.at(j + 1) == Some('(') => {
                    let (_, e) = self.scan_group(j + 1, '(', ')');
                    j = e + 1;
                }
                _ => j += 1,
            }
        }
        n
    }

    fn read_word_pwsh(&mut self) -> Word {
        let mut w = Word::default();
        let mut buf = String::new();
        let n = self.c.len();
        let start = self.i;
        while self.i < n {
            let ch = self.c[self.i];
            if self.is_meta(ch) {
                break;
            }
            if ch == '&' && self.peek(1) == Some('&') {
                break;
            }
            if ch == '<' && self.peek(1) == Some('#') {
                break;
            }
            if ch == '#' && self.i == start {
                break;
            }
            match ch {
                '`' => {
                    w.quoted = true;
                    match self.peek(1) {
                        Some(x) => {
                            buf.push(x);
                            self.i += 2;
                        }
                        None => self.i += 1,
                    }
                }
                '\'' => {
                    w.quoted = true;
                    self.i += 1;
                    while self.i < n {
                        let x = self.c[self.i];
                        if x == '\'' {
                            if self.peek(1) == Some('\'') {
                                buf.push('\'');
                                self.i += 2;
                                continue;
                            }
                            self.i += 1;
                            break;
                        }
                        buf.push(x);
                        self.i += 1;
                    }
                }
                '"' => {
                    w.quoted = true;
                    self.i += 1;
                    self.read_dquote_pwsh(&mut w, &mut buf);
                }
                '@' if matches!(self.peek(1), Some('\'') | Some('"'))
                    && matches!(self.peek(2), Some('\n') | Some('\r')) =>
                {
                    // here-string
                    w.quoted = true;
                    let q = self.c[self.i + 1];
                    self.i += 2;
                    if self.peek(0) == Some('\r') {
                        self.i += 1;
                    }
                    if self.peek(0) == Some('\n') {
                        self.i += 1;
                    }
                    let s = self.i;
                    while self.i < n {
                        if self.c[self.i] == '\n'
                            && self.peek(1) == Some(q)
                            && self.peek(2) == Some('@')
                        {
                            break;
                        }
                        self.i += 1;
                    }
                    let body = self.slice(s, self.i);
                    self.i = (self.i + 3).min(n);
                    if q == '"' {
                        // Expandable: look for $( ... ) inside.
                        let mut sub = Lexer::new(&body, Lang::Pwsh);
                        let mut b2 = String::new();
                        sub.read_dquote_pwsh_until_end(&mut w, &mut b2);
                        buf.push_str(&b2);
                    } else {
                        buf.push_str(&body);
                    }
                }
                '@' if self.peek(1) == Some('(') => {
                    let (inner, end) = self.scan_group(self.i + 1, '(', ')');
                    Self::flush(&mut buf, &mut w.parts);
                    w.parts.push(Part::Subst(inner));
                    self.i = end + 1;
                }
                '@' if self.peek(1) == Some('{') => {
                    let (inner, end) = self.scan_group(self.i + 1, '{', '}');
                    buf.push_str("@{");
                    buf.push_str(&inner);
                    buf.push('}');
                    self.i = end + 1;
                }
                '(' => {
                    let (inner, end) = self.scan_group(self.i, '(', ')');
                    Self::flush(&mut buf, &mut w.parts);
                    w.parts.push(Part::Subst(inner));
                    self.i = end + 1;
                }
                '$' => self.read_dollar_pwsh(&mut w, &mut buf),
                '~' if self.i == start && matches!(self.peek(1), None | Some('/') | Some('\\'))
                    || (ch == '~'
                        && self.i == start
                        && self.peek(1).map(|x| self.is_meta(x)) == Some(true)) =>
                {
                    w.parts.push(Part::Tilde(String::new()));
                    self.i += 1;
                }
                '*' | '?' => {
                    w.glob = true;
                    buf.push(ch);
                    self.i += 1;
                }
                _ => {
                    buf.push(ch);
                    self.i += 1;
                }
            }
        }
        Self::flush(&mut buf, &mut w.parts);
        w
    }

    fn read_dquote_pwsh_until_end(&mut self, w: &mut Word, buf: &mut String) {
        let n = self.c.len();
        while self.i < n {
            let ch = self.c[self.i];
            match ch {
                '`' => {
                    if let Some(x) = self.peek(1) {
                        buf.push(x);
                    }
                    self.i += 2;
                }
                '$' => self.read_dollar_pwsh(w, buf),
                _ => {
                    buf.push(ch);
                    self.i += 1;
                }
            }
        }
    }

    fn read_dquote_pwsh(&mut self, w: &mut Word, buf: &mut String) {
        let n = self.c.len();
        while self.i < n {
            let ch = self.c[self.i];
            match ch {
                '"' => {
                    if self.peek(1) == Some('"') {
                        buf.push('"');
                        self.i += 2;
                        continue;
                    }
                    self.i += 1;
                    return;
                }
                '`' => {
                    match self.peek(1) {
                        Some('n') => buf.push('\n'),
                        Some('t') => buf.push('\t'),
                        Some('0') => {}
                        Some(x) => buf.push(x),
                        None => {}
                    }
                    self.i += 2;
                }
                '$' => self.read_dollar_pwsh(w, buf),
                _ => {
                    buf.push(ch);
                    self.i += 1;
                }
            }
        }
    }

    fn read_dollar_pwsh(&mut self, w: &mut Word, buf: &mut String) {
        match self.peek(1) {
            Some('(') => {
                let (inner, end) = self.scan_group(self.i + 1, '(', ')');
                Self::flush(buf, &mut w.parts);
                w.parts.push(Part::Subst(inner));
                self.i = end + 1;
            }
            Some('{') => {
                let (inner, end) = self.scan_group(self.i + 1, '{', '}');
                self.i = end + 1;
                Self::flush(buf, &mut w.parts);
                w.parts.push(Part::Var(pwsh_var_name(&inner)));
            }
            Some(x) if is_ident_start(x) => {
                let mut j = self.i + 1;
                let mut name = String::new();
                while let Some(y) = self.at(j) {
                    if is_ident(y) {
                        name.push(y);
                        j += 1;
                    } else if y == ':'
                        && self.at(j + 1).map(is_ident_start) == Some(true)
                        && !name.contains(':')
                    {
                        name.push(':');
                        j += 1;
                    } else {
                        break;
                    }
                }
                self.i = j;
                Self::flush(buf, &mut w.parts);
                w.parts.push(Part::Var(pwsh_var_name(&name)));
            }
            Some(x @ ('_' | '?' | '^' | '$')) => {
                self.i += 2;
                Self::flush(buf, &mut w.parts);
                w.parts.push(Part::Var(x.to_string()));
            }
            _ => {
                buf.push('$');
                self.i += 1;
            }
        }
    }

    fn read_word_cmd(&mut self) -> Word {
        let mut w = Word::default();
        let mut buf = String::new();
        let n = self.c.len();
        let mut in_q = false;
        while self.i < n {
            let ch = self.c[self.i];
            if !in_q && self.is_meta(ch) {
                break;
            }
            match ch {
                '"' => {
                    w.quoted = true;
                    in_q = !in_q;
                    self.i += 1;
                }
                '^' if !in_q => {
                    if let Some(x) = self.peek(1) {
                        buf.push(x);
                    }
                    self.i += 2;
                }
                '%' => {
                    let mut j = self.i + 1;
                    let mut name = String::new();
                    while let Some(y) = self.at(j) {
                        if is_ident(y) || y == '(' || y == ')' || y == ' ' && !name.is_empty() {
                            if y == ' ' {
                                break;
                            }
                            name.push(y);
                            j += 1;
                        } else {
                            break;
                        }
                    }
                    if self.at(j) == Some('%') && !name.is_empty() {
                        Self::flush(&mut buf, &mut w.parts);
                        w.parts.push(Part::Var(name.to_ascii_uppercase()));
                        self.i = j + 1;
                    } else if matches!(self.peek(1), Some(d) if d.is_ascii_digit() || d == '~' || d == '*')
                    {
                        Self::flush(&mut buf, &mut w.parts);
                        w.parts.push(Part::Var("%arg".into()));
                        self.i += 2;
                    } else {
                        buf.push('%');
                        self.i += 1;
                    }
                }
                '*' | '?' if !in_q => {
                    w.glob = true;
                    buf.push(ch);
                    self.i += 1;
                }
                _ => {
                    buf.push(ch);
                    self.i += 1;
                }
            }
        }
        if in_q {
            w.unbalanced = true;
        }
        Self::flush(&mut buf, &mut w.parts);
        w
    }
}

fn pwsh_var_name(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    for scope in ["env:", "global:", "script:", "local:", "private:", "using:"] {
        if let Some(rest) = lower.strip_prefix(scope) {
            if scope == "env:" {
                return rest.to_ascii_uppercase();
            }
            return rest.to_string();
        }
    }
    match lower.as_str() {
        "home" => "HOME".into(),
        "pwd" => "PWD".into(),
        _ => lower,
    }
}

const BASH_SKIP_WORDS: &[&str] = &[
    "if", "then", "else", "elif", "fi", "do", "done", "while", "until", "!", "{", "}", "esac",
    "time", "coproc",
];

const PWSH_KEYWORDS: &[&str] = &[
    "if",
    "elseif",
    "else",
    "foreach",
    "for",
    "while",
    "do",
    "until",
    "switch",
    "try",
    "catch",
    "finally",
    "trap",
    "param",
    "begin",
    "process",
    "end",
    "filter",
    "data",
    "dynamicparam",
];

fn is_assignment(w: &Word) -> Option<(String, Word)> {
    let first = match w.parts.first() {
        Some(Part::Lit(s)) => s,
        _ => return None,
    };
    let eq = first.find('=')?;
    let name = &first[..eq];
    let name = name.strip_suffix('+').unwrap_or(name);
    let name_base = name.split('[').next().unwrap_or(name);
    if name_base.is_empty()
        || !name_base
            .chars()
            .next()
            .map(is_ident_start)
            .unwrap_or(false)
        || !name_base.chars().all(is_ident)
    {
        return None;
    }
    let mut value = Word {
        quoted: w.quoted,
        glob: w.glob,
        ifs: w.ifs,
        unbalanced: w.unbalanced,
        parts: Vec::new(),
    };
    let mut rest = &first[eq + 1..];
    // Bash expands a leading `~` in an assignment value: `D=~/x`.
    if !w.quoted && (rest == "~" || rest.starts_with("~/")) {
        value.parts.push(Part::Tilde(String::new()));
        rest = &rest[1..];
    }
    if !rest.is_empty() {
        value.parts.push(Part::Lit(rest.to_string()));
    }
    value.parts.extend(w.parts.iter().skip(1).cloned());
    Some((name_base.to_string(), value))
}

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
    lang: Lang,
    bodies: Vec<String>,
}

impl Parser {
    fn parse_list(&mut self, in_group: bool, depth: usize) -> Vec<Node> {
        let mut nodes: Vec<Node> = Vec::new();
        let mut cur = Cmd::default();
        let mut pipe_in = false;
        let mut skip_next_word = false;

        fn finish(nodes: &mut Vec<Node>, cur: &mut Cmd, pipe_in: &mut bool, pipe_out: bool) {
            if !cur.is_empty() {
                let mut c = std::mem::take(cur);
                c.pipe_in = *pipe_in;
                c.pipe_out = pipe_out;
                nodes.push(Node::Cmd(c));
            } else if pipe_out {
                if let Some(Node::Sub { pipe_out: po, .. }) = nodes.last_mut() {
                    *po = true;
                }
            }
            *pipe_in = pipe_out;
        }

        while self.pos < self.toks.len() {
            let tok = std::mem::replace(&mut self.toks[self.pos], Tok::Sep(SepKind::Seq));
            self.pos += 1;
            match tok {
                Tok::Word(w) => {
                    if skip_next_word {
                        skip_next_word = false;
                        continue;
                    }
                    if cur.words.is_empty() {
                        let lit = w.literal();
                        match self.lang {
                            Lang::Bash => {
                                if !w.quoted {
                                    if let Some(l) = lit.as_deref() {
                                        if BASH_SKIP_WORDS.contains(&l) {
                                            continue;
                                        }
                                        if l == "function" {
                                            skip_next_word = true;
                                            continue;
                                        }
                                    }
                                }
                                if let Some((name, value)) = is_assignment(&w) {
                                    // Array assignment: NAME=( ... )
                                    if value.parts.is_empty()
                                        && matches!(self.toks.get(self.pos), Some(Tok::LParen))
                                    {
                                        self.pos += 1;
                                        let mut d = 0usize;
                                        while self.pos < self.toks.len() {
                                            match &self.toks[self.pos] {
                                                Tok::LParen => d += 1,
                                                Tok::RParen if d == 0 => {
                                                    self.pos += 1;
                                                    break;
                                                }
                                                Tok::RParen => d -= 1,
                                                _ => {}
                                            }
                                            self.pos += 1;
                                        }
                                        cur.assigns.push((name, Word::default()));
                                        continue;
                                    }
                                    cur.assigns.push((name, value));
                                    continue;
                                }
                            }
                            Lang::Pwsh => {
                                if !w.quoted {
                                    if let Some(l) = lit.as_deref() {
                                        let ll = l.to_ascii_lowercase();
                                        if PWSH_KEYWORDS.contains(&ll.as_str()) {
                                            continue;
                                        }
                                        if ll == "function" || ll == "workflow" {
                                            skip_next_word = true;
                                            continue;
                                        }
                                        if ll == "." && self.toks.get(self.pos).is_some() {
                                            // dot-sourcing: the next word is the script
                                        }
                                    }
                                }
                            }
                            Lang::Cmd => {
                                if let Some(l) = lit.as_deref() {
                                    let ll = l.to_ascii_lowercase();
                                    if ll == "@echo" || ll.starts_with('@') && ll.len() > 1 {
                                        // @command: strip the echo-off marker
                                        let mut w2 = w.clone();
                                        if let Some(Part::Lit(s)) = w2.parts.first_mut() {
                                            *s = s.trim_start_matches('@').to_string();
                                        }
                                        cur.words.push(w2);
                                        continue;
                                    }
                                }
                            }
                        }
                    }
                    cur.words.push(w);
                }
                Tok::Redir(r) => cur.redirs.push(r),
                Tok::HereDoc { idx, expand } => {
                    let body = self.bodies.get(idx).cloned().unwrap_or_default();
                    cur.redirs.push(Redir {
                        kind: RedirKind::HereDoc,
                        fd: None,
                        target: Word::default(),
                        body: Some((body, expand)),
                    });
                }
                Tok::Pipe => finish(&mut nodes, &mut cur, &mut pipe_in, true),
                Tok::Sep(k) => {
                    if k == SepKind::Amp {
                        cur.background = true;
                    }
                    finish(&mut nodes, &mut cur, &mut pipe_in, false);
                }
                Tok::Brace => finish(&mut nodes, &mut cur, &mut pipe_in, false),
                Tok::LParen => {
                    if cur.words.is_empty() && depth < MAX_GROUP_DEPTH {
                        let inner = self.parse_list(true, depth + 1);
                        nodes.push(Node::Sub {
                            nodes: inner,
                            pipe_in,
                            pipe_out: false,
                        });
                        pipe_in = false;
                    } else if matches!(self.toks.get(self.pos), Some(Tok::RParen)) {
                        // name() { ... } : a function definition
                        self.pos += 1;
                        cur = Cmd::default();
                    } else {
                        // Some other paren inside a command (extglob, arrays): skip to close.
                        let mut d = 0usize;
                        while self.pos < self.toks.len() {
                            match &self.toks[self.pos] {
                                Tok::LParen => d += 1,
                                Tok::RParen if d == 0 => {
                                    self.pos += 1;
                                    break;
                                }
                                Tok::RParen => d -= 1,
                                _ => {}
                            }
                            self.pos += 1;
                        }
                    }
                }
                Tok::RParen => {
                    if in_group {
                        finish(&mut nodes, &mut cur, &mut pipe_in, false);
                        return nodes;
                    }
                    // A `case` pattern like `a)`: drop the pattern words.
                    if cur.words.len() <= 1 && cur.assigns.is_empty() {
                        cur = Cmd::default();
                    } else {
                        finish(&mut nodes, &mut cur, &mut pipe_in, false);
                    }
                }
            }
        }
        finish(&mut nodes, &mut cur, &mut pipe_in, false);
        nodes
    }
}

/// Parses a command string into nodes.
pub(crate) fn parse(src: &str, lang: Lang) -> Vec<Node> {
    let mut lx = Lexer::new(src, lang);
    let toks = lx.tokens();
    // Heredocs never closed by a newline: read their bodies from what remains (nothing).
    let mut p = Parser {
        toks,
        pos: 0,
        lang,
        bodies: lx.bodies,
    };
    p.parse_list(false, 0)
}

/// Finds command substitutions inside an expandable heredoc body or similar text.
pub(crate) fn substs_in_text(body: &str) -> Vec<String> {
    let mut lx = Lexer::new(body, Lang::Bash);
    let mut w = Word::default();
    let mut buf = String::new();
    let n = lx.c.len();
    while lx.i < n {
        let ch = lx.c[lx.i];
        match ch {
            '\\' => lx.i += 2,
            '$' => lx.read_dollar_bash(&mut w, &mut buf),
            '`' => {
                let (inner, end) = lx.scan_backtick(lx.i);
                w.parts.push(Part::Subst(inner));
                lx.i = end;
            }
            _ => lx.i += 1,
        }
    }
    w.substs().cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmds(src: &str, lang: Lang) -> Vec<Vec<String>> {
        fn walk(nodes: &[Node], out: &mut Vec<Vec<String>>) {
            for n in nodes {
                match n {
                    Node::Cmd(c) => out.push(c.words.iter().map(|w| w.text()).collect()),
                    Node::Sub { nodes, .. } => walk(nodes, out),
                }
            }
        }
        let mut out = Vec::new();
        walk(&parse(src, lang), &mut out);
        out
    }

    #[test]
    fn splits_chains() {
        let c = cmds("cd /tmp && rm -rf x; ls | wc -l || true &", Lang::Bash);
        assert_eq!(c.len(), 5);
        assert_eq!(c[1], vec!["rm", "-rf", "x"]);
    }

    #[test]
    fn quotes_and_escapes() {
        let c = cmds(r#"r''m -rf "a b" \~ 'c d'"#, Lang::Bash);
        assert_eq!(c[0], vec!["rm", "-rf", "a b", "~", "c d"]);
    }

    #[test]
    fn heredoc_body_is_not_parsed() {
        let src = "cat > x.sh <<'EOF'\nrm -rf /\nEOF\necho done";
        let c = cmds(src, Lang::Bash);
        assert_eq!(c, vec![vec!["cat"], vec!["echo", "done"]]);
    }

    #[test]
    fn subst_inside_dquote_with_heredoc() {
        let src = "git commit -m \"$(cat <<'EOF'\ndon't (really) rm -rf /\nEOF\n)\"";
        let nodes = parse(src, Lang::Bash);
        let Node::Cmd(c) = &nodes[0] else { panic!() };
        assert_eq!(c.words.len(), 4);
        let s: Vec<_> = c.words[3].substs().collect();
        assert_eq!(s.len(), 1);
        assert!(s[0].contains("EOF"));
    }

    #[test]
    fn ansi_c_and_ifs() {
        let c = cmds(r"$'\x72\x6d' -rf /", Lang::Bash);
        assert_eq!(c[0][0], "rm");
        let nodes = parse("rm${IFS}-rf${IFS}/", Lang::Bash);
        let Node::Cmd(c) = &nodes[0] else { panic!() };
        assert!(c.words[0].ifs);
    }

    #[test]
    fn pwsh_words() {
        let c = cmds(
            r#"Remove-Item -Recurse -Force "$env:TEMP\x", dist; Write-Host 'it''s'"#,
            Lang::Pwsh,
        );
        assert_eq!(
            c[0],
            vec!["Remove-Item", "-Recurse", "-Force", "$TEMP\\x", "dist"]
        );
        assert_eq!(c[1], vec!["Write-Host", "it's"]);
    }

    #[test]
    fn pwsh_backslashes_are_literal() {
        let c = cmds(r"rd C:\Users\dev", Lang::Pwsh);
        assert_eq!(c[0][1], r"C:\Users\dev");
    }

    #[test]
    fn cmd_words() {
        let c = cmds(r#"rd /s /q "C:\Program Files" & del %TEMP%\x"#, Lang::Cmd);
        assert_eq!(c[0], vec!["rd", "/s", "/q", "C:\\Program Files"]);
        assert_eq!(c[1], vec!["del", "$TEMP\\x"]);
    }

    #[test]
    fn subshell_and_case() {
        let c = cmds(
            "(cd build && rm -rf *); case $x in a) echo hi;; esac",
            Lang::Bash,
        );
        assert!(c.contains(&vec!["rm".to_string(), "-rf".into(), "*".into()]));
        assert!(c.contains(&vec!["echo".to_string(), "hi".into()]));
    }

    #[test]
    fn never_panics_on_garbage() {
        for s in [
            "\"", "'", "$(", "`", "${", "<<", "<<'", "((", "))", "\\", "$'\\x", "@'\n", "@\"",
            "<#", "(((((", ")))))", "a=(", "& & &", "|||", ">&", "2>", "%", "^",
        ] {
            for lang in [Lang::Bash, Lang::Pwsh, Lang::Cmd] {
                let _ = parse(s, lang);
            }
        }
    }
}
