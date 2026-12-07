//! Terminal clean-up applied before every compressor: ANSI escape sequences
//! removed, carriage-return redraws (progress bars, spinners) collapsed to the
//! final visible state, CRLF normalised to LF.

/// Strip ANSI escapes and collapse `\r` redraws. Lossless for the reader:
/// what is kept is what a terminal would finally show on each line.
pub fn preclean(input: &str) -> String {
    let stripped = strip_ansi(input);
    let mut out = String::with_capacity(stripped.len());
    for (i, raw) in stripped.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if line.contains('\r') {
            // A terminal overwrites the line on every \r: keep the last
            // segment that still shows something.
            let seg = line
                .rsplit('\r')
                .find(|s| !s.trim().is_empty())
                .unwrap_or("");
            out.push_str(seg);
        } else {
            out.push_str(line);
        }
    }
    out
}

/// Remove CSI (`ESC [ ... final`), OSC (`ESC ] ... BEL|ST`) and two/three
/// byte escapes. Unknown bytes are left alone.
pub fn strip_ansi(input: &str) -> String {
    if !input.contains('\u{1b}') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.peek().copied() {
            Some('[') => {
                chars.next();
                // parameter and intermediate bytes, then one final byte
                for n in chars.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&n) {
                        break;
                    }
                }
            }
            Some(']') => {
                chars.next();
                while let Some(n) = chars.next() {
                    if n == '\u{7}' {
                        break;
                    }
                    if n == '\u{1b}' {
                        if chars.peek() == Some(&'\\') {
                            chars.next();
                        }
                        break;
                    }
                }
            }
            Some('(') | Some(')') | Some('*') | Some('+') => {
                chars.next();
                chars.next();
            }
            Some(_) => {
                chars.next();
            }
            None => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_colors() {
        assert_eq!(strip_ansi("\u{1b}[1;31merror\u{1b}[0m: x"), "error: x");
        assert_eq!(strip_ansi("\u{1b}]0;title\u{7}ok"), "ok");
        assert_eq!(strip_ansi("\u{1b}(Bplain"), "plain");
    }

    #[test]
    fn collapses_progress() {
        let s = "start\r\nDownloading  10%\rDownloading  55%\rDownloading 100%\r\ndone\n";
        assert_eq!(preclean(s), "start\nDownloading 100%\ndone\n");
    }

    #[test]
    fn trailing_cr_redraw_keeps_last_visible() {
        assert_eq!(preclean("a 1/3\ra 3/3\r"), "a 3/3");
    }
}
