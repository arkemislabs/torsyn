//! On-disk store of original outputs: one file per handle
//! (`<dir>/out_<16 hex>.txt`), content-addressed, written atomically.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use sha2::{Digest, Sha256};

use crate::secret::looks_secret;

/// Directory of stored original outputs.
#[derive(Debug, Clone)]
pub struct Store {
    dir: PathBuf,
}

/// `out_` + first 16 lowercase hex chars of sha256(original).
pub fn handle_for(original: &str) -> String {
    let digest = Sha256::digest(original.as_bytes());
    let mut h = String::with_capacity(20);
    h.push_str("out_");
    for byte in &digest[..8] {
        h.push_str(&format!("{byte:02x}"));
    }
    h
}

fn valid_handle(h: &str) -> bool {
    h.len() == 20
        && h.starts_with("out_")
        && h[4..]
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl Store {
    /// Open (and create if needed) a store rooted at `dir`.
    pub fn open(dir: &Path) -> io::Result<Store> {
        fs::create_dir_all(dir)?;
        Ok(Store {
            dir: dir.to_path_buf(),
        })
    }

    fn path(&self, handle: &str) -> PathBuf {
        self.dir.join(format!("{handle}.txt"))
    }

    /// Store `original` and return its handle. Idempotent: storing the same
    /// text again returns the same handle and refreshes its age. Refuses
    /// (`InvalidInput`) text that looks like it contains secrets.
    pub fn put(&self, original: &str) -> io::Result<String> {
        if looks_secret(original) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "output looks like it contains a secret; not stored",
            ));
        }
        let handle = handle_for(original);
        let path = self.path(&handle);
        if let Ok(meta) = fs::metadata(&path) {
            if meta.len() == original.len() as u64 {
                // refresh mtime so prune treats it as recent; failure is harmless
                if let Ok(f) = fs::OpenOptions::new().write(true).open(&path) {
                    let _ = f.set_modified(SystemTime::now());
                }
                return Ok(handle);
            }
        }
        let tmp = self.dir.join(format!("{handle}.tmp{}", std::process::id()));
        fs::write(&tmp, original.as_bytes())?;
        if let Err(e) = fs::rename(&tmp, &path) {
            let _ = fs::remove_file(&tmp);
            // a concurrent writer may have won the race with identical bytes
            if fs::metadata(&path)
                .map(|m| m.len() == original.len() as u64)
                .unwrap_or(false)
            {
                return Ok(handle);
            }
            return Err(e);
        }
        Ok(handle)
    }

    /// Fetch a stored original. With a query, return only the lines that
    /// contain any of its whitespace-separated words (case-insensitive),
    /// each prefixed with its 1-based line number (`12: text`); an empty
    /// string means nothing matched. `None`: unknown or invalid handle.
    pub fn get(&self, handle: &str, query: Option<&str>) -> Option<String> {
        if !valid_handle(handle) {
            return None;
        }
        let text = fs::read_to_string(self.path(handle)).ok()?;
        let words: Vec<String> = query
            .map(|q| q.split_whitespace().map(|w| w.to_lowercase()).collect())
            .unwrap_or_default();
        if words.is_empty() {
            return Some(text);
        }
        let mut out = String::new();
        for (i, line) in text.lines().enumerate() {
            let lower = line.to_lowercase();
            if words.iter().any(|w| lower.contains(w.as_str())) {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(&format!("{}: {}", i + 1, line));
            }
        }
        Some(out)
    }

    /// Delete stored outputs older than `max_age_days`, then the oldest
    /// until the total size is at most `max_total_bytes`. Returns how many
    /// files were removed. Leftover temp files are aged out the same way.
    pub fn prune(&self, max_age_days: u64, max_total_bytes: u64) -> io::Result<usize> {
        let now = SystemTime::now();
        let max_age = Duration::from_secs(max_age_days.saturating_mul(86_400));
        let mut removed = 0usize;
        let mut live: Vec<(SystemTime, String, PathBuf, u64)> = Vec::new();
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let ours = name.get(..20).is_some_and(valid_handle);
            let is_tmp = ours && name[20..].starts_with(".tmp");
            let is_txt = ours && &name[20..] == ".txt";
            if !is_tmp && !is_txt {
                continue;
            }
            let meta = entry.metadata()?;
            let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            let age = now.duration_since(mtime).unwrap_or(Duration::ZERO);
            if age >= max_age || (is_tmp && age >= Duration::from_secs(3600)) {
                if fs::remove_file(entry.path()).is_ok() {
                    removed += 1;
                }
                continue;
            }
            if is_txt {
                live.push((mtime, name, entry.path(), meta.len()));
            }
        }
        live.sort();
        let mut total: u64 = live.iter().map(|x| x.3).sum();
        for (_, _, path, len) in live {
            if total <= max_total_bytes {
                break;
            }
            if fs::remove_file(&path).is_ok() {
                removed += 1;
                total -= len;
            }
        }
        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("torsyn-shrink-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn put_get_roundtrip_and_query() {
        let d = tmpdir("store");
        let s = Store::open(&d).unwrap();
        let text = "alpha line\nBeta error here\ngamma\nwarning: delta\n";
        let h = s.put(text).unwrap();
        assert_eq!(h.len(), 20);
        assert!(h.starts_with("out_"));
        assert_eq!(s.put(text).unwrap(), h, "idempotent");
        assert_eq!(s.get(&h, None).as_deref(), Some(text));
        assert_eq!(
            s.get(&h, Some("ERROR delta")).unwrap(),
            "2: Beta error here\n4: warning: delta"
        );
        assert_eq!(s.get(&h, Some("zzz")).unwrap(), "");
        assert_eq!(s.get(&h, Some("   ")).as_deref(), Some(text));
        assert!(s.get("out_../../etc/passwd", None).is_none());
        assert!(s.get("out_0000000000000000", None).is_none());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn refuses_secrets() {
        let d = tmpdir("secret");
        let s = Store::open(&d).unwrap();
        let e = s.put("export AWS_KEY=AKIAIOSFODNN7EXAMPLE\n").unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(fs::read_dir(&d).unwrap().count(), 0);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn prune_by_size_and_age() {
        let d = tmpdir("prune");
        let s = Store::open(&d).unwrap();
        let a = s.put(&"a".repeat(1000)).unwrap();
        let old = SystemTime::now() - Duration::from_secs(10 * 86_400);
        fs::OpenOptions::new()
            .write(true)
            .open(s.path(&a))
            .unwrap()
            .set_modified(old)
            .unwrap();
        let b = s.put(&"b".repeat(1000)).unwrap();
        let c = s.put(&"c".repeat(1000)).unwrap();
        fs::write(d.join("unrelated.txt"), "keep me").unwrap();
        assert_eq!(s.prune(7, u64::MAX).unwrap(), 1);
        assert!(s.get(&a, None).is_none());
        let older = SystemTime::now() - Duration::from_secs(60);
        fs::OpenOptions::new()
            .write(true)
            .open(s.path(&b))
            .unwrap()
            .set_modified(older)
            .unwrap();
        assert_eq!(s.prune(7, 1500).unwrap(), 1);
        assert!(s.get(&b, None).is_none());
        assert!(s.get(&c, None).is_some());
        assert!(d.join("unrelated.txt").exists());
        let _ = fs::remove_dir_all(&d);
    }
}
