//! Secret detection for the store: output that looks like it holds a private
//! key, a cloud/API token or a password assignment is never written to disk.
//! Errs on the side of "secret": a false positive only costs retrieval.

fn is_tok(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

/// Length of the run at `s` whose bytes satisfy `f`.
fn run_len(s: &[u8], f: impl Fn(u8) -> bool) -> usize {
    s.iter().take_while(|b| f(**b)).count()
}

fn token_at(b: &[u8], i: usize) -> bool {
    let rest = &b[i..];
    let upper_num = |c: u8| c.is_ascii_uppercase() || c.is_ascii_digit();
    let alnum = |c: u8| c.is_ascii_alphanumeric();
    let tokch = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'-';
    for p in [&b"AKIA"[..], b"ASIA", b"AGPA", b"AIDA", b"AROA", b"ANPA"] {
        if rest.starts_with(p) && run_len(&rest[4..], upper_num) == 16 {
            return true;
        }
    }
    for p in [&b"ghp_"[..], b"gho_", b"ghu_", b"ghs_", b"ghr_"] {
        if rest.starts_with(p) && run_len(&rest[4..], alnum) >= 30 {
            return true;
        }
    }
    if rest.starts_with(b"github_pat_") && run_len(&rest[11..], |c| alnum(c) || c == b'_') >= 20 {
        return true;
    }
    if rest.starts_with(b"glpat-") && run_len(&rest[6..], tokch) >= 20 {
        return true;
    }
    // OpenAI (sk-, sk-proj-) and Anthropic (sk-ant-) keys
    if rest.starts_with(b"sk-") && run_len(&rest[3..], tokch) >= 20 {
        let tail = &rest[3..3 + run_len(&rest[3..], tokch)];
        if tail.iter().any(|c| c.is_ascii_digit()) {
            return true;
        }
    }
    for p in [&b"sk_live_"[..], b"rk_live_", b"sk_test_"] {
        if rest.starts_with(p) && run_len(&rest[8..], alnum) >= 16 {
            return true;
        }
    }
    for p in [
        &b"xoxb-"[..],
        b"xoxp-",
        b"xoxa-",
        b"xoxr-",
        b"xoxs-",
        b"xoxe-",
    ] {
        if rest.starts_with(p) && run_len(&rest[5..], tokch) >= 10 {
            return true;
        }
    }
    if rest.starts_with(b"xapp-") && run_len(&rest[5..], tokch) >= 10 {
        return true;
    }
    if rest.starts_with(b"AIza") && run_len(&rest[4..], tokch) >= 30 {
        return true;
    }
    false
}

const ASSIGN_KEYS: &[&str] = &[
    "password",
    "passwd",
    "secret_key",
    "client_secret",
    "api_key",
    "apikey",
    "access_token",
    "auth_token",
    "refresh_token",
    "aws_secret_access_key",
    "private_key",
];

/// `password=hunter2`, `PASSWORD = "x"`, `"api_key": "abcd..."`.
fn assignment(lower: &str) -> bool {
    let b = lower.as_bytes();
    for key in ASSIGN_KEYS {
        let mut from = 0;
        while let Some(off) = lower[from..].find(key) {
            let start = from + off;
            from = start + key.len();
            let mut j = from;
            // optional closing quote of a JSON key
            let quoted_key = j < b.len() && (b[j] == b'"' || b[j] == b'\'');
            if quoted_key {
                j += 1;
            }
            while j < b.len() && b[j] == b' ' {
                j += 1;
            }
            if j >= b.len() {
                continue;
            }
            let sep = b[j];
            let ok_sep =
                (sep == b'=' && b.get(j + 1) != Some(&b'=')) || (sep == b':' && quoted_key);
            if !ok_sep {
                continue;
            }
            j += 1;
            while j < b.len() && (b[j] == b' ' || b[j] == b'"' || b[j] == b'\'') {
                j += 1;
            }
            let v = run_len(&b[j..], |c| {
                !c.is_ascii_whitespace() && c != b'"' && c != b'\'' && c != b',' && c != b';'
            });
            if v >= 4 && !matches!(b[j], b'$' | b'{' | b'<' | b'%' | b'(' | b'[' | b'*') {
                return true;
            }
        }
    }
    false
}

/// True when `text` looks like it contains a secret. Such output must not
/// be stored, and retrieval must not be offered for it.
pub fn looks_secret(text: &str) -> bool {
    if text.contains("PRIVATE KEY-----") || text.contains("PRIVATE KEY BLOCK-----") {
        return true;
    }
    let b = text.as_bytes();
    for i in 0..b.len() {
        if (i == 0 || !is_tok(b[i - 1])) && token_at(b, i) {
            return true;
        }
    }
    if text.contains("hooks.slack.com/services/T") {
        return true;
    }
    let lower = text.to_ascii_lowercase();
    if let Some(p) = lower.find("authorization: bearer ") {
        let tail = &lower.as_bytes()[p + 22..];
        if run_len(tail, |c| !c.is_ascii_whitespace()) >= 20 {
            return true;
        }
    }
    if url_credentials(b) {
        return true;
    }
    assignment(&lower)
}

/// `scheme://user:pass@host`
fn url_credentials(b: &[u8]) -> bool {
    let mut i = 0;
    while i + 3 < b.len() {
        if &b[i..i + 3] == b"://" {
            let rest = &b[i + 3..];
            let auth = run_len(rest, |c| !c.is_ascii_whitespace() && c != b'/' && c != b'@');
            if rest.get(auth) == Some(&b'@') {
                let userinfo = &rest[..auth];
                if let Some(colon) = userinfo.iter().position(|c| *c == b':') {
                    if colon > 0 && userinfo.len() - colon > 3 {
                        return true;
                    }
                }
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_shapes() {
        assert!(looks_secret("-----BEGIN RSA PRIVATE KEY-----\nabc"));
        assert!(looks_secret("key AKIAIOSFODNN7EXAMPLE here"));
        assert!(looks_secret(
            "token=ghp_abcdefghijklmnopqrstuvwxyz0123456789"
        ));
        assert!(looks_secret(
            "OPENAI_API_KEY sk-proj-abc123def456ghi789jkl012"
        ));
        assert!(looks_secret("x sk-ant-api03-abcdefghijklmnop1234567890"));
        assert!(looks_secret("SLACK=xoxb-1234567890-abcdef"));
        assert!(looks_secret("db password=hunter2!"));
        assert!(looks_secret("{\"password\": \"correct horse\"}"));
        assert!(looks_secret("postgres://admin:s3cret@db.internal/app"));
        assert!(looks_secret(
            "Authorization: Bearer abcdefghijklmnopqrstuvwxyz"
        ));
    }

    #[test]
    fn ignores_ordinary_text() {
        assert!(!looks_secret("fn check(password: &str) -> bool"));
        assert!(!looks_secret("if password == other { }"));
        assert!(!looks_secret("risk-assessment-for-the-whole-project-plan"));
        assert!(!looks_secret("password=$DB_PASSWORD"));
        assert!(!looks_secret("see https://example.com/a@b for docs"));
        assert!(!looks_secret("test result: ok. 3 passed; 0 failed"));
    }
}
