//! Size-aware significance gate. A bigger library hands every query more chances of a lucky top
//! score, so a fixed score threshold lets in more false hits as memory grows. Instead the gate asks
//! how surprising a top score is for *this* library: its own items, used as queries against the
//! rest, give the top scores of queries with nothing written for them; those maxima are fitted to a
//! Gumbel distribution, and a hit counts only when its p-value is below `GATE_P`. A query's top
//! score depends heavily on its length, so there is one fit per length bucket.

use std::collections::{HashMap, HashSet};
use std::f64::consts::{EULER_GAMMA, PI};

use crate::memory::{tokenize, Index};
use crate::scale::rng::XorShift;

/// A hit is injected only when its p-value under the library's null is below this.
pub const GATE_P: f64 = 0.01;

/// Fewest null samples a fit is trusted on.
const MIN_SAMPLES: usize = 20;

/// Gumbel (maximum) distribution: location `mu`, scale `beta`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Gumbel {
    pub mu: f64,
    pub beta: f64,
}

impl Gumbel {
    /// P(X ≥ x) = 1 − exp(−exp(−(x − mu) / beta)).
    pub fn p_value(&self, x: f64) -> f64 {
        // 1 - exp(-y) as -expm1(-y), so tiny p-values far in the tail keep their precision
        -(-(-(x - self.mu) / self.beta).exp()).exp_m1()
    }
}

/// Method of moments: `beta = s·√6/π`, `mu = mean − γ·beta` (γ ≈ 0.5772, Euler-Mascheroni).
/// `None` below 20 finite samples or when they are all equal.
pub fn fit(samples: &[f64]) -> Option<Gumbel> {
    let xs: Vec<f64> = samples.iter().copied().filter(|x| x.is_finite()).collect();
    if xs.len() < MIN_SAMPLES || xs.iter().all(|x| *x == xs[0]) {
        return None;
    }
    let n = xs.len() as f64;
    let mean = xs.iter().sum::<f64>() / n;
    let var = xs.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1.0);
    let beta = var.sqrt() * 6f64.sqrt() / PI;
    Some(Gumbel {
        mu: mean - EULER_GAMMA * beta,
        beta,
    })
}

/// Upper ends of the query-length buckets, in distinct query tokens: [1–2], [3–5], [6–10], [11–20],
/// [21–40]. A longer query collects more BM25 terms, so its top score under the null runs higher:
/// each length gets its own null. A longer query is gated on its `MAX_GATE_TOKENS` most specific
/// tokens (`gate_tokens`), so every query the gate sees has a calibrated length.
pub const BUCKETS: [usize; 5] = [2, 5, 10, 20, 40];
/// Most distinct tokens the gate scores a query on.
pub const MAX_GATE_TOKENS: usize = 40;
/// Pseudo-queries per bucket (5 × 60 = 300 searches per calibration).
const PER_BUCKET: usize = 60;

/// The distinct tokens of a query that the gate scores, in first-seen order; past
/// `MAX_GATE_TOKENS` only the highest-idf ones (ties by token), so a long prompt is judged on its
/// most specific words and stays within the calibrated lengths.
pub fn gate_tokens(idx: &Index, query_tokens: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut toks: Vec<String> = query_tokens
        .iter()
        .filter(|t| seen.insert(t.as_str()))
        .cloned()
        .collect();
    if toks.len() > MAX_GATE_TOKENS {
        toks.sort_by(|a, b| {
            idx.term_idf(b)
                .total_cmp(&idx.term_idf(a))
                .then_with(|| a.cmp(b))
        });
        toks.truncate(MAX_GATE_TOKENS);
    }
    toks
}

/// Distinct tokens of a query: what picks its bucket.
pub fn query_len(query_tokens: &[String]) -> usize {
    query_tokens.iter().collect::<HashSet<_>>().len()
}

fn bucket_of(query_len: usize) -> usize {
    BUCKETS
        .iter()
        .position(|m| query_len <= *m)
        .unwrap_or(BUCKETS.len() - 1)
}

/// One Gumbel null per query-length bucket that had enough samples to fit.
#[derive(Debug, Clone, PartialEq)]
pub struct Calibration {
    /// (upper end of the bucket in distinct tokens; its fit), ascending
    pub buckets: Vec<(usize, Gumbel)>,
}

impl Calibration {
    /// The p-value of top BM25 score `x` for a query of `query_len` distinct tokens under its
    /// bucket's fit. A bucket without a fit borrows the nearest one that has one; on a tie the
    /// longer, whose null runs higher, so the borrowed gate is the stricter. `None` when no bucket
    /// has a fit.
    pub fn p_value(&self, query_len: usize, x: f64) -> Option<f64> {
        let want = bucket_of(query_len);
        self.buckets
            .iter()
            .map(|(max, g)| (bucket_of(*max), g))
            .min_by_key(|(b, _)| (b.abs_diff(want), std::cmp::Reverse(*b)))
            .map(|(_, g)| g.p_value(x))
    }
}

/// Fit the null for the hot set, one Gumbel per length bucket. The null is a query nobody wrote for
/// any item: distinct words drawn at random, by frequency, from the hot set's own word distribution
/// (token counts over every hot item's requirement and rationale). Each bucket gets 60 such queries,
/// sized uniformly within the bucket (fewer words when the vocabulary is smaller); the samples are
/// their top BM25 scores over the hot set (0 when nothing matches). At most 300 searches in all.
/// `None` when no bucket fits.
pub fn calibrate(idx: &Index, hot_ids: &[usize], rng: &mut XorShift) -> Option<Calibration> {
    let hot: HashSet<usize> = hot_ids
        .iter()
        .copied()
        .filter(|i| *i < idx.rules.len())
        .collect();
    let mut ids: Vec<usize> = hot.iter().copied().collect();
    ids.sort_unstable();
    // the library's word distribution, in first-seen order so draws are reproducible
    let mut words: Vec<String> = Vec::new();
    let mut counts: Vec<f64> = Vec::new();
    let mut pos: HashMap<String, usize> = HashMap::new();
    for &i in &ids {
        let rule = &idx.rules[i];
        for t in tokenize(&format!("{} {}", rule.requirement, rule.rationale)) {
            match pos.get(&t) {
                Some(&p) => counts[p] += 1.0,
                None => {
                    pos.insert(t.clone(), words.len());
                    words.push(t);
                    counts.push(1.0);
                }
            }
        }
    }
    if words.is_empty() {
        return None;
    }
    let total: f64 = counts.iter().sum();
    let mut acc = 0.0;
    let cdf: Vec<f64> = counts
        .iter()
        .map(|c| {
            acc += c / total;
            acc
        })
        .collect();
    let mut buckets = Vec::new();
    let mut lo = 1;
    for max in BUCKETS {
        let hi = max.min(words.len());
        if hi < lo {
            break;
        }
        let mut samples = Vec::with_capacity(PER_BUCKET);
        for _ in 0..PER_BUCKET {
            let k = lo + below(rng, hi - lo + 1);
            // k distinct words; at most 4k draws, so a tiny vocabulary cannot spin
            let mut q: Vec<String> = Vec::with_capacity(k);
            for _ in 0..4 * k {
                if q.len() == k {
                    break;
                }
                let u = rng.next_f64();
                let w = &words[cdf.partition_point(|c| *c < u).min(words.len() - 1)];
                if !q.contains(w) {
                    q.push(w.clone());
                }
            }
            if q.len() < lo {
                continue;
            }
            let top = idx
                .search(&q)
                .into_iter()
                .filter(|r| hot.contains(&r.0))
                .map(|r| r.1)
                .fold(0.0, f64::max);
            samples.push(top);
        }
        if let Some(g) = fit(&samples) {
            buckets.push((max, g));
        }
        lo = max.saturating_add(1);
    }
    (!buckets.is_empty()).then_some(Calibration { buckets })
}

/// Uniform in 0..n (n > 0).
fn below(rng: &mut XorShift, n: usize) -> usize {
    ((rng.next_f64() * n as f64) as usize).min(n - 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::Rule;
    use serde_json::json;

    fn gumbel_draw(g: Gumbel, rng: &mut XorShift) -> f64 {
        g.mu - g.beta * (-rng.next_f64().ln()).ln()
    }

    #[test]
    fn gumbel_fit_recovers_parameters() {
        let truth = Gumbel {
            mu: 0.3,
            beta: 0.05,
        };
        let mut rng = XorShift::new(11);
        let xs: Vec<f64> = (0..20_000).map(|_| gumbel_draw(truth, &mut rng)).collect();
        let g = fit(&xs).expect("enough samples");
        assert!((g.mu - 0.3).abs() / 0.3 < 0.05, "mu {}", g.mu);
        assert!((g.beta - 0.05).abs() / 0.05 < 0.05, "beta {}", g.beta);
    }

    #[test]
    fn fit_refuses_thin_or_flat_samples() {
        let mut rng = XorShift::new(3);
        let few: Vec<f64> = (0..19).map(|_| rng.next_f64()).collect();
        assert_eq!(fit(&few), None);
        assert_eq!(fit(&[0.1; 50]), None);
        let mut with_nan: Vec<f64> = (0..19).map(|_| rng.next_f64()).collect();
        with_nan.push(f64::NAN);
        assert_eq!(fit(&with_nan), None);
    }

    #[test]
    fn p_value_falls_with_the_score() {
        let g = Gumbel {
            mu: 0.3,
            beta: 0.05,
        };
        let (lo, mid, hi) = (g.p_value(0.1), g.p_value(0.3), g.p_value(0.6));
        assert!(lo > 0.99 && hi < 0.01, "{lo} {hi}");
        assert!((mid - (1.0 - (-1.0f64).exp())).abs() < 1e-12);
        assert!(lo > mid && mid > hi);
    }

    // ---- synthetic libraries: a Zipf vocabulary of a few thousand made-up words

    const VOCAB: usize = 3000;

    /// Distinct letter-only words (consonant-vowel syllables) that survive tokenize as one token.
    fn vocab() -> Vec<String> {
        let cons: Vec<char> = "bdfgklmnprstvz".chars().collect();
        let vows: Vec<char> = "aeiou".chars().collect();
        let syl = |k: usize| format!("{}{}", cons[k % cons.len()], vows[k / cons.len()]);
        let per = cons.len() * vows.len();
        (0..VOCAB)
            .map(|i| {
                format!(
                    "{}{}{}",
                    syl(i % per),
                    syl((i / per) % per),
                    syl(i / (per * per))
                )
            })
            .collect()
    }

    /// Zipf (s = 1) over the vocabulary, as a cumulative table.
    fn zipf_cdf() -> Vec<f64> {
        let w: Vec<f64> = (1..=VOCAB).map(|r| 1.0 / r as f64).collect();
        let total: f64 = w.iter().sum();
        let mut acc = 0.0;
        w.iter()
            .map(|x| {
                acc += x / total;
                acc
            })
            .collect()
    }

    fn text(words: &[String], cdf: &[f64], lo: usize, hi: usize, rng: &mut XorShift) -> String {
        let len = lo + (rng.next_f64() * (hi - lo + 1) as f64) as usize;
        (0..len.min(hi))
            .map(|_| {
                let u = rng.next_f64();
                words[cdf.partition_point(|c| *c < u).min(words.len() - 1)].as_str()
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn library(texts: &[String]) -> Index {
        let rules = texts
            .iter()
            .enumerate()
            .map(|(i, t)| {
                Rule::from_value(&json!({"id": format!("m{i}"), "requirement": t})).unwrap()
            })
            .collect();
        Index::new(rules)
    }

    fn top(idx: &Index, toks: &[String]) -> f64 {
        idx.search(toks).iter().map(|r| r.1).fold(0.0, f64::max)
    }

    #[test]
    fn synthetic_words_are_single_distinct_tokens() {
        let words = vocab();
        let toks: HashSet<String> = words
            .iter()
            .map(|w| {
                let t = tokenize(w);
                assert_eq!(t.len(), 1, "{w} -> {t:?}");
                t[0].clone()
            })
            .collect();
        assert_eq!(toks.len(), VOCAB);
    }

    /// Irrelevant queries: words from the library's own distribution, no item written for them.
    const QUERY_SETS: [(usize, usize); 5] = [(10, 30), (2, 4), (5, 8), (40, 60), (80, 120)];

    struct Sized {
        n: usize,
        idx: Index,
        cal: Calibration,
        /// (gate length, top score over its gate tokens) of every query, per `QUERY_SETS` entry
        tops: Vec<Vec<(usize, f64)>>,
    }

    struct Fixture {
        sizes: Vec<Sized>,
        /// one set of 200 tokenized queries per `QUERY_SETS` entry
        queries: Vec<Vec<Vec<String>>>,
    }

    /// Libraries are prefixes of the same 10k items, so a larger one only adds distractors.
    fn fixture(sizes: &[usize]) -> Fixture {
        let words = vocab();
        let cdf = zipf_cdf();
        let mut rng = XorShift::new(2026);
        let items: Vec<String> = (0..10_000)
            .map(|_| text(&words, &cdf, 10, 30, &mut rng))
            .collect();
        let queries: Vec<Vec<Vec<String>>> = QUERY_SETS
            .iter()
            .map(|(lo, hi)| {
                (0..200)
                    .map(|_| tokenize(&text(&words, &cdf, *lo, *hi, &mut rng)))
                    .collect()
            })
            .collect();
        // each size, and each query set's searches, on its own thread: debug-build searches are slow
        let sized = |n: usize| {
            let idx = library(&items[..n]);
            let hot: Vec<usize> = (0..n).collect();
            let (cal, tops) = std::thread::scope(|sc| {
                let tops: Vec<_> = queries
                    .iter()
                    .map(|set| sc.spawn(|| set.iter().map(|q| gated(&idx, q)).collect()))
                    .collect();
                let cal = calibrate(&idx, &hot, &mut XorShift::new(n as u64)).expect("calibrated");
                (cal, tops.into_iter().map(|h| h.join().unwrap()).collect())
            });
            Sized { n, idx, cal, tops }
        };
        let sized = &sized;
        let sizes = std::thread::scope(|sc| {
            let hs: Vec<_> = sizes.iter().map(|&n| sc.spawn(move || sized(n))).collect();
            hs.into_iter().map(|h| h.join().unwrap()).collect()
        });
        Fixture { sizes, queries }
    }

    /// 1k and 3k: size-invariance checked on every run.
    fn small() -> &'static Fixture {
        static F: std::sync::OnceLock<Fixture> = std::sync::OnceLock::new();
        F.get_or_init(|| fixture(&[1_000, 3_000]))
    }

    /// What the gate sees of a query: its gate tokens' count and their top score.
    fn gated(idx: &Index, q: &[String]) -> (usize, f64) {
        let g = gate_tokens(idx, q);
        (query_len(&g), top(idx, &g))
    }

    fn passes(s: &Sized, q: &[String]) -> bool {
        let (len, x) = gated(&s.idx, q);
        s.cal.p_value(len, x).expect("a fit") < GATE_P
    }

    /// The gate lets through at most 2% (4 of 200) of query set `set` at every library size.
    fn assert_gate_holds(f: &Fixture, set: usize) {
        let (lo, hi) = QUERY_SETS[set];
        for s in &f.sizes {
            let passed = s.tops[set]
                .iter()
                .filter(|(len, x)| s.cal.p_value(*len, *x).expect("a fit") < GATE_P)
                .count();
            eprintln!(
                "n={} queries of {lo}-{hi} words: gate passes {passed}/200",
                s.n
            );
            assert!(
                passed <= 4,
                "{passed}/200 false hits at n={} ({lo}-{hi} words)",
                s.n
            );
        }
    }

    /// A fixed raw-score threshold (the one 5% of the 10-30 word queries beat at the smallest size)
    /// lets in at least twice as many at the largest.
    fn assert_raw_threshold_grows(f: &Fixture) {
        let tops: Vec<Vec<f64>> = f
            .sizes
            .iter()
            .map(|s| s.tops[0].iter().map(|t| t.1).collect())
            .collect();
        let mut sorted = tops[0].clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let threshold = sorted[189];
        let raw: Vec<usize> = tops
            .iter()
            .map(|t| t.iter().filter(|s| **s > threshold).count())
            .collect();
        eprintln!("raw threshold {threshold}: passes {raw:?}");
        assert!(
            raw[raw.len() - 1] >= 2 * raw[0].max(1),
            "raw threshold passes {raw:?}"
        );
    }

    #[test]
    fn false_hit_rate_constant_across_sizes() {
        let f = small();
        for s in &f.sizes {
            eprintln!("n={} calibration {:?}", s.n, s.cal);
        }
        assert_gate_holds(f, 0);
        assert_raw_threshold_grows(f);
    }

    #[test]
    fn short_irrelevant_queries_stay_rare() {
        let f = small();
        assert_gate_holds(f, 1);
        assert_gate_holds(f, 2);
    }

    /// Prompts longer than any item (40-60 and 80-120 words) are gated on their 40 most specific
    /// words, inside the calibrated lengths.
    #[test]
    fn long_irrelevant_queries_stay_rare() {
        let f = small();
        assert_gate_holds(f, 3);
        assert_gate_holds(f, 4);
    }

    #[test]
    fn gate_tokens_keep_the_most_specific_forty() {
        let s = &small().sizes[0];
        let long = &small().queries[4][0];
        let g = gate_tokens(&s.idx, long);
        assert!(query_len(long) > MAX_GATE_TOKENS);
        assert_eq!(g.len(), MAX_GATE_TOKENS);
        let kept_min = g
            .iter()
            .map(|t| s.idx.term_idf(t))
            .fold(f64::INFINITY, f64::min);
        for t in long.iter().filter(|t| !g.contains(t)) {
            assert!(
                s.idx.term_idf(t) <= kept_min,
                "{t} dropped but more specific"
            );
        }
        let short = &small().queries[0][0];
        assert_eq!(gate_tokens(&s.idx, short).len(), query_len(short));
    }

    #[test]
    fn short_relevant_query_passes() {
        let s = &small().sizes[0];
        let mut missed = Vec::new();
        for item in 0..20 {
            // the item's 3 rarest words
            let mut toks = tokenize(&s.idx.rules[item].requirement);
            toks.sort();
            toks.dedup();
            toks.sort_by(|a, b| s.idx.term_idf(b).total_cmp(&s.idx.term_idf(a)));
            toks.truncate(3);
            if !passes(s, &toks) {
                missed.push((item, toks));
            }
        }
        assert!(missed.is_empty(), "relevant queries gated out: {missed:?}");
    }

    /// The same checks at 1k vs 10k (slow in debug builds; the release benchmark covers 1k-100k).
    #[test]
    #[ignore]
    fn false_hit_rate_constant_at_10k() {
        let f = fixture(&[1_000, 10_000]);
        for s in &f.sizes {
            eprintln!("n={} calibration {:?}", s.n, s.cal);
        }
        for set in 0..QUERY_SETS.len() {
            assert_gate_holds(&f, set);
        }
        assert_raw_threshold_grows(&f);
    }

    #[test]
    fn missing_bucket_borrows_the_nearest_fit() {
        let (short, long) = (Gumbel { mu: 5.0, beta: 1.0 }, Gumbel { mu: 9.0, beta: 1.0 });
        let cal = Calibration {
            buckets: vec![(2, short), (10, long)],
        };
        assert_eq!(cal.p_value(1, 8.0), Some(short.p_value(8.0)));
        // 4 tokens: [3-5] has no fit; [1-2] and [6-10] are both one away: the longer wins
        assert_eq!(cal.p_value(4, 8.0), Some(long.p_value(8.0)));
        // 40 tokens: [11+] has no fit; [6-10] is nearest
        assert_eq!(cal.p_value(40, 8.0), Some(long.p_value(8.0)));
        assert_eq!(Calibration { buckets: vec![] }.p_value(3, 0.5), None);
    }
}
