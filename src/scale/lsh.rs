//! Near-duplicate detection: word 3-shingles, 64-value MinHash signatures, and 16 bands x 4 rows of
//! locality-sensitive hashing. Everything is hand-rolled (FNV-1a plus a splitmix64 mixer) so results are
//! identical across runs and platforms.

use std::collections::{HashMap, HashSet};

use crate::library::{Library, Rule};
use crate::memory::tokenize;

const SIG_LEN: usize = 64;
const BANDS: usize = 16;
const ROWS: usize = 4;
const SHINGLE_WORDS: usize = 3;

fn fnv1a(parts: &[String]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            h ^= 0xFF; // a byte that never occurs in UTF-8 text keeps "ab c" and "a bc" apart
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        for b in part.as_bytes() {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    h
}

fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// The text of a rule that duplicate detection compares: what it says and why (the same fields the
/// related-lessons search reads).
pub fn rule_text(rule: &Rule) -> String {
    format!("{} {}", rule.requirement, rule.rationale)
}

/// FNV-1a hashes of the word 3-shingles of `text` (over `memory::tokenize`). A text of one or two
/// tokens has no 3-shingle, so the whole token sequence counts as its single shingle; empty text gives
/// an empty set.
pub fn shingles(text: &str) -> HashSet<u64> {
    let tokens = tokenize(text);
    if tokens.is_empty() {
        return HashSet::new();
    }
    if tokens.len() < SHINGLE_WORDS {
        return HashSet::from([fnv1a(&tokens)]);
    }
    tokens.windows(SHINGLE_WORDS).map(fnv1a).collect()
}

/// FNV-1a hashes of the distinct tokens of `text` (over `memory::tokenize`). Used to confirm duplicates:
/// short lessons have too few 3-shingles for a one-word edit to stay above the duplicate threshold.
pub fn token_set(text: &str) -> HashSet<u64> {
    tokenize(text).into_iter().map(|t| fnv1a(&[t])).collect()
}

/// 64 MinHash values: for each seeded hash function, the smallest value over all shingles. An empty set
/// gives all `u32::MAX`.
pub fn signature(sh: &HashSet<u64>) -> [u32; SIG_LEN] {
    let mut sig = [u32::MAX; SIG_LEN];
    for (i, slot) in sig.iter_mut().enumerate() {
        let seed = splitmix64(i as u64 + 1);
        for s in sh {
            let v = (splitmix64(s ^ seed) >> 32) as u32;
            if v < *slot {
                *slot = v;
            }
        }
    }
    sig
}

/// Exact Jaccard similarity; 0 when both sets are empty.
pub fn jaccard(a: &HashSet<u64>, b: &HashSet<u64>) -> f64 {
    let union = a.union(b).count();
    if union == 0 {
        return 0.0;
    }
    a.intersection(b).count() as f64 / union as f64
}

fn band_key(sig: &[u32; SIG_LEN], band: usize) -> u64 {
    let mut h = splitmix64(band as u64);
    for v in &sig[band * ROWS..(band + 1) * ROWS] {
        h = splitmix64(h ^ u64::from(*v));
    }
    h
}

/// 16 bands x 4 rows: two signatures are candidates when any band matches in all 4 rows.
#[derive(Debug, Default)]
pub struct Lsh {
    buckets: HashMap<(usize, u64), Vec<String>>,
}

impl Lsh {
    pub fn new() -> Lsh {
        Lsh::default()
    }

    pub fn insert(&mut self, id: &str, sig: &[u32; SIG_LEN]) {
        for band in 0..BANDS {
            self.buckets
                .entry((band, band_key(sig, band)))
                .or_default()
                .push(id.to_string());
        }
    }

    /// Ids sharing at least one band with `sig`, sorted and without repeats.
    pub fn candidates(&self, sig: &[u32; SIG_LEN]) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for band in 0..BANDS {
            if let Some(ids) = self.buckets.get(&(band, band_key(sig, band))) {
                out.extend(ids.iter().cloned());
            }
        }
        out.sort();
        out.dedup();
        out
    }
}

/// Live items whose text is at least `min_jaccard` similar to `text`, most similar first.
///
/// Candidates come from the 3-shingle LSH (high recall even at a 3-shingle Jaccard of about 0.7, since
/// P = 1 - (1 - J^4)^16); each candidate is then confirmed with exact Jaccard over the token sets, not the
/// 3-shingles, so a one-word edit of a 20-token lesson scores about 0.9 instead of about 0.7.
pub fn near_duplicates(view: &Library, text: &str, min_jaccard: f64) -> Vec<(String, f64)> {
    let query = shingles(text);
    if query.is_empty() {
        return Vec::new();
    }
    let mut lsh = Lsh::new();
    let query_tokens = token_set(text);
    let mut sets: HashMap<&str, HashSet<u64>> = HashMap::new();
    for rule in view.live() {
        let rt = rule_text(rule);
        let sh = shingles(&rt);
        if sh.is_empty() {
            continue;
        }
        lsh.insert(&rule.id, &signature(&sh));
        sets.insert(rule.id.as_str(), token_set(&rt));
    }
    let mut out: Vec<(String, f64)> = lsh
        .candidates(&signature(&query))
        .into_iter()
        .filter_map(|id| {
            let j = jaccard(&query_tokens, sets.get(id.as_str())?);
            (j >= min_jaccard).then_some((id, j))
        })
        .collect();
    out.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(i: usize) -> String {
        let mut n = i;
        let mut s = String::from("zq");
        loop {
            s.push((b'a' + (n % 26) as u8) as char);
            n /= 26;
            if n == 0 {
                break;
            }
        }
        s.push('x');
        s
    }

    fn text(words: &[usize]) -> String {
        words.iter().map(|w| word(*w)).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn lsh_finds_what_brute_force_finds() {
        let mut state: u64 = 42;
        let mut next = move || {
            state = splitmix64(state);
            state
        };
        let mut texts: Vec<Vec<usize>> = (0..450)
            .map(|_| (0..80).map(|_| (next() % 5000) as usize).collect())
            .collect();
        for i in 0..50 {
            let mut copy = texts[i * 9].clone();
            let at = (next() % 80) as usize;
            copy[at] = 5000 + i;
            texts.push(copy);
        }
        assert_eq!(texts.len(), 500);
        let sets: Vec<HashSet<u64>> = texts.iter().map(|t| shingles(&text(t))).collect();
        let sigs: Vec<[u32; 64]> = sets.iter().map(signature).collect();
        let mut lsh = Lsh::new();
        for (i, sig) in sigs.iter().enumerate() {
            lsh.insert(&i.to_string(), sig);
        }
        let mut total = 0;
        let mut similar_pairs = 0;
        for i in 0..sets.len() {
            let cands: HashSet<String> = lsh.candidates(&sigs[i]).into_iter().collect();
            total += cands.len();
            for j in 0..sets.len() {
                if i != j && jaccard(&sets[i], &sets[j]) >= 0.9 {
                    similar_pairs += 1;
                    assert!(cands.contains(&j.to_string()), "missed pair {i} {j}");
                }
            }
        }
        assert!(similar_pairs >= 100, "only {similar_pairs} similar pairs");
        let avg = total as f64 / sets.len() as f64;
        assert!(avg < 20.0, "average candidates {avg}");
    }

    fn lib_with(texts: &[&str]) -> Library {
        let mut lib = Library {
            path: std::path::PathBuf::new(),
            version: 0,
            rules: Vec::new(),
            readonly: true,
        };
        for (i, t) in texts.iter().enumerate() {
            let mut r = Rule::new(format!("r_{i}"), *t);
            r.status = crate::library::ACTIVE.to_string();
            lib.rules.push(r);
        }
        lib
    }

    #[test]
    fn short_lessons_are_confirmed_on_token_sets() {
        let base = "Always run database migrations inside a transaction, verify the rollback script locally,                     snapshot production tables beforehand, notify the release manager, and archive migration logs afterwards.";
        let edited = base.replace("snapshot", "backup");
        let other = "Always run frontend linting inside a container, verify the screenshot baseline,                      rotate staging credentials monthly, and archive dashboards.";
        let lib = lib_with(&[base, other]);
        assert!(tokenize(base).len() >= 20, "{}", tokenize(base).len());
        let found = near_duplicates(&lib, &edited, 0.9);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, "r_0");
        assert!(found[0].1 >= 0.9, "{}", found[0].1);
    }

    #[test]
    fn small_and_empty_texts() {
        assert!(shingles("").is_empty());
        assert_eq!(signature(&HashSet::new()), [u32::MAX; 64]);
        assert_eq!(jaccard(&HashSet::new(), &HashSet::new()), 0.0);
        let two = shingles("pnpm lockfile");
        assert_eq!(two.len(), 1);
        assert_eq!(jaccard(&two, &shingles("pnpm lockfile")), 1.0);
        assert_eq!(jaccard(&two, &shingles("pnpm workspace")), 0.0);
    }

    #[test]
    fn signature_is_deterministic() {
        let words: Vec<usize> = (0..30).collect();
        let a = signature(&shingles(&text(&words)));
        let b = signature(&shingles(&text(&words)));
        assert_eq!(a, b);
        assert_ne!(a, [u32::MAX; 64]);
    }
}
