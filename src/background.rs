//! Background word-frequency prior for memory search: document frequency of word stems in general
//! developer prose (the Python 3.12.10 standard library's docstrings and comments, 19,899 documents).
//! `data/background.tsv` was converted once from v0.5's generated `background.py` (one `stem<TAB>df`
//! line per stem, after a `#N_DOCS<TAB>n` header). Parsed on first use only: hooks rarely need it.

use std::collections::HashMap;
use std::sync::OnceLock;

const DATA: &str = include_str!("data/background.tsv");

struct Background {
    n_docs: u64,
    df: HashMap<&'static str, u64>,
}

fn table() -> &'static Background {
    static TABLE: OnceLock<Background> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut n_docs = 1;
        let mut df = HashMap::with_capacity(5000);
        for line in DATA.lines() {
            let Some((k, v)) = line.split_once('\t') else {
                continue;
            };
            let Ok(n) = v.trim().parse::<u64>() else {
                continue;
            };
            if k == "#N_DOCS" {
                n_docs = n;
            } else {
                df.insert(k, n);
            }
        }
        Background { n_docs, df }
    })
}

/// Number of documents in the background corpus.
pub fn n_docs() -> u64 {
    table().n_docs
}

/// How many background documents use this stem (0 if none).
pub fn df(term: &str) -> u64 {
    table().df.get(term).copied().unwrap_or(0)
}
