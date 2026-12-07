//! Timestamps as Python's datetime wrote and read them: `now_iso()` ("2026-12-07T10:11:12+00:00"),
//! `datetime.fromisoformat` (3.11+ grammar) and `isoformat()` of aware datetimes.

use chrono::{DateTime, Duration, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, Timelike, Utc};

pub type Time = DateTime<FixedOffset>;

pub fn now() -> Time {
    Utc::now().fixed_offset()
}

/// `datetime.now(timezone.utc).replace(microsecond=0).isoformat()`.
pub fn now_iso() -> String {
    Utc::now().format("%Y-%m-%dT%H:%M:%S+00:00").to_string()
}

/// `dt.replace(microsecond=0)`.
pub fn drop_micros(t: Time) -> Time {
    t.with_nanosecond(0).unwrap_or(t)
}

/// `dt.isoformat()` for an aware datetime.
pub fn isoformat(t: &Time) -> String {
    let mut s = t.format("%Y-%m-%dT%H:%M:%S").to_string();
    let micros = t.nanosecond() / 1000;
    if micros != 0 {
        s.push_str(&format!(".{:06}", micros));
    }
    let off = t.offset().local_minus_utc();
    let sign = if off < 0 { '-' } else { '+' };
    let a = off.abs();
    s.push_str(&format!("{}{:02}:{:02}", sign, a / 3600, (a % 3600) / 60));
    if a % 60 != 0 {
        s.push_str(&format!(":{:02}", a % 60));
    }
    s
}

/// `(a - b).total_seconds()`.
pub fn total_seconds(a: &Time, b: &Time) -> f64 {
    let d: Duration = a.signed_duration_since(*b);
    match d.num_microseconds() {
        Some(us) => us as f64 / 1e6,
        None => d.num_seconds() as f64,
    }
}

fn digits(s: &str) -> Option<u32> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn parse_date(s: &str) -> Option<(NaiveDate, usize)> {
    let b = s.as_bytes();
    if b.len() >= 10 && b[4] == b'-' && b[7] == b'-' {
        let d = NaiveDate::from_ymd_opt(
            digits(s.get(0..4)?)? as i32,
            digits(s.get(5..7)?)?,
            digits(s.get(8..10)?)?,
        )?;
        return Some((d, 10));
    }
    if b.len() >= 8 && b[4] == b'-' && b[5] == b'W' {
        // YYYY-Www[-D]
        let y = digits(s.get(0..4)?)? as i32;
        let w = digits(s.get(6..8)?)?;
        if b.len() >= 10 && b[8] == b'-' {
            let d = digits(s.get(9..10)?)?;
            let wd = chrono::Weekday::try_from((d.checked_sub(1)?) as u8).ok()?;
            return Some((NaiveDate::from_isoywd_opt(y, w, wd)?, 10));
        }
        return Some((NaiveDate::from_isoywd_opt(y, w, chrono::Weekday::Mon)?, 8));
    }
    if b.len() >= 8 && b[..8].iter().all(|c| c.is_ascii_digit()) {
        let d = NaiveDate::from_ymd_opt(
            digits(s.get(0..4)?)? as i32,
            digits(s.get(4..6)?)?,
            digits(s.get(6..8)?)?,
        )?;
        return Some((d, 8));
    }
    None
}

fn parse_hms(s: &str) -> Option<(u32, u32, u32, u32)> {
    // HH[:MM[:SS[.ffff]]] or HH[MM[SS[.ffff]]]
    let (main, frac) = match s.find(['.', ',']) {
        Some(i) => (&s[..i], Some(&s[i + 1..])),
        None => (s, None),
    };
    let parts: Vec<&str> = if main.contains(':') {
        main.split(':').collect()
    } else {
        let mut v = Vec::new();
        let mut i = 0;
        while i < main.len() {
            v.push(main.get(i..i + 2)?);
            i += 2;
        }
        v
    };
    if parts.is_empty() || parts.len() > 3 || parts.iter().any(|p| p.len() != 2) {
        return None;
    }
    let h = digits(parts[0])?;
    let m = parts.get(1).map(|p| digits(p)).unwrap_or(Some(0))?;
    let sec = parts.get(2).map(|p| digits(p)).unwrap_or(Some(0))?;
    let micros = match frac {
        Some(f) if parts.len() == 3 => {
            if f.is_empty() || !f.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let six: String = f.chars().chain(std::iter::repeat('0')).take(6).collect();
            six.parse().ok()?
        }
        Some(_) => return None,
        None => 0,
    };
    if h > 23 || m > 59 || sec > 59 {
        return None;
    }
    Some((h, m, sec, micros))
}

fn parse_offset(s: &str) -> Option<i32> {
    if s == "Z" {
        return Some(0);
    }
    let sign = match s.as_bytes().first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let (h, m, sec, _) = parse_hms(&s[1..])?;
    Some(sign * (h * 3600 + m * 60 + sec) as i32)
}

/// `datetime.fromisoformat(s)`; a naive result is taken as UTC (as Torsyn always did).
pub fn parse_isoformat(s: &str) -> Option<Time> {
    let (date, used) = parse_date(s)?;
    let rest: String = s.chars().skip(used).collect();
    if rest.is_empty() {
        return Some(date.and_hms_opt(0, 0, 0)?.and_utc().fixed_offset());
    }
    let time_part: String = rest.chars().skip(1).collect();
    let tz_at = time_part.find(['+', '-', 'Z']);
    let (t, tz) = match tz_at {
        Some(i) => (&time_part[..i], Some(&time_part[i..])),
        None => (time_part.as_str(), None),
    };
    let (h, m, sec, micros) = parse_hms(t)?;
    let naive = NaiveDateTime::new(date, NaiveTime::from_hms_micro_opt(h, m, sec, micros)?);
    let off = match tz {
        Some(z) => parse_offset(z)?,
        None => 0,
    };
    let fixed = FixedOffset::east_opt(off)?;
    naive.and_local_timezone(fixed).single()
}

/// `library.parse_time`: strips, accepts "Z", a bare date means midnight UTC.
pub fn parse_time(ts: &str) -> Option<Time> {
    let s = crate::pytext::strip(ts).replace('Z', "+00:00");
    if s.is_empty() {
        return None;
    }
    parse_isoformat(&s)
}

/// `memory._parse_ts`: fromisoformat without stripping.
pub fn parse_ts(ts: &str) -> Option<Time> {
    if ts.is_empty() {
        return None;
    }
    parse_isoformat(ts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_round_trips() {
        for (s, want) in [
            ("2027-01-31", "2027-01-31T00:00:00+00:00"),
            ("20270131", "2027-01-31T00:00:00+00:00"),
            ("2027-01-31T10", "2027-01-31T10:00:00+00:00"),
            ("2027-01-31 10:20:30", "2027-01-31T10:20:30+00:00"),
            ("2027-01-31T10:20:30.1", "2027-01-31T10:20:30.100000+00:00"),
            ("2027-01-31T10:20:30+0530", "2027-01-31T10:20:30+05:30"),
            ("2027-01-31T10:20:30+05", "2027-01-31T10:20:30+05:00"),
            ("2027-01-31T10:20:30Z", "2027-01-31T10:20:30+00:00"),
            ("2027-01-31x10:20", "2027-01-31T10:20:00+00:00"),
            ("2027-W05-1", "2027-02-01T00:00:00+00:00"),
            ("2027-01-31T102030", "2027-01-31T10:20:30+00:00"),
            (
                "2027-01-31T10:20:30-00:00:30",
                "2027-01-31T10:20:30-00:00:30",
            ),
        ] {
            assert_eq!(
                parse_isoformat(s).map(|t| isoformat(&t)).as_deref(),
                Some(want),
                "{s}"
            );
        }
        for s in [
            "2027-1-31",
            " 2027-01-31",
            "2027-01-31T24:00:00",
            "soonish",
            "14",
        ] {
            assert!(parse_isoformat(s).is_none(), "{s}");
        }
    }
}
