//! Size-aware significance gate. A bigger library hands every query more chances of a lucky top
//! score, so a fixed score threshold lets in more false hits as memory grows. Instead the gate asks
//! how surprising a top score is for *this* library: its own items, used as queries against the
//! rest, give the top scores of queries with nothing written for them; those maxima are fitted to a
//! Gumbel distribution, and a hit counts only when its p-value is below `GATE_P`.

use std::collections::HashSet;
use std::f64::consts::{EULER_GAMMA, PI};

use crate::memory::{tokenize, Index, BM25_K1};
use crate::scale::rng::XorShift;

/// A hit is injected only when its p-value under the library's null is below this.
pub const GATE_P: f64 = 0.01;

/// Fewest null samples a fit is trusted on.
const MIN_SAMPLES: usize = 20;
/// Most pseudo-queries one calibration runs.
const MAX_PSEUDO: usize = 200;

/// Top BM25 score as a share of the best score the query could reach: `Σ idf(t) · (k1 + 1)` over its
/// distinct tokens (a term's BM25 part tends to `idf · (k1 + 1)` as its frequency grows). In [0, 1];
/// 0 for a query with no tokens.
pub fn statistic(top_score: f64, query_tokens: &[String], idx: &Index) -> f64 {
    let mut seen: HashSet<&str> = HashSet::new();
    let best: f64 = query_tokens
        .iter()
        .filter(|t| seen.insert(t.as_str()))
        .map(|t| idx.term_idf(t) * (BM25_K1 + 1.0))
        .sum();
    if best > 0.0 && top_score.is_finite() {
        (top_score / best).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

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

/// Fit the null for the hot set: up to 200 hot items, picked at random, each used as a query (its
/// requirement text) against the hot set without itself; the samples are their statistics.
pub fn calibrate(idx: &Index, hot_ids: &[usize], rng: &mut XorShift) -> Option<Gumbel> {
    let hot: HashSet<usize> = hot_ids
        .iter()
        .copied()
        .filter(|i| *i < idx.rules.len())
        .collect();
    let mut ids: Vec<usize> = hot.iter().copied().collect();
    ids.sort_unstable();
    // partial Fisher-Yates: the first `take` entries become a uniform sample
    let take = ids.len().min(MAX_PSEUDO);
    for k in 0..take {
        let left = ids.len() - k;
        let j = k + ((rng.next_f64() * left as f64) as usize).min(left - 1);
        ids.swap(k, j);
    }
    let mut samples = Vec::with_capacity(take);
    for &q in &ids[..take] {
        let toks = tokenize(&idx.rules[q].requirement);
        if toks.is_empty() {
            continue;
        }
        let top = idx
            .search(&toks)
            .into_iter()
            .filter(|r| r.0 != q && hot.contains(&r.0))
            .map(|r| r.1)
            .fold(0.0, f64::max);
        samples.push(statistic(top, &toks, idx));
    }
    fit(&samples)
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

    #[test]
    fn false_hit_rate_constant_across_sizes() {
        let words = vocab();
        let cdf = zipf_cdf();
        let mut rng = XorShift::new(2026);
        // the 1k library is the first 1k items of the 10k one
        let items: Vec<String> = (0..10_000)
            .map(|_| text(&words, &cdf, 10, 30, &mut rng))
            .collect();
        // irrelevant queries: same word distribution, no item written for them
        let queries: Vec<Vec<String>> = (0..200)
            .map(|_| tokenize(&text(&words, &cdf, 10, 30, &mut rng)))
            .collect();

        let mut gate_rate = Vec::new();
        let mut raw_tops = Vec::new();
        for n in [1_000, 10_000] {
            let idx = library(&items[..n]);
            let hot: Vec<usize> = (0..n).collect();
            let g = calibrate(&idx, &hot, &mut XorShift::new(n as u64)).expect("calibrated");
            let tops: Vec<f64> = queries.iter().map(|q| top(&idx, q)).collect();
            let passed = queries
                .iter()
                .zip(&tops)
                .filter(|(q, t)| g.p_value(statistic(**t, q, &idx)) < GATE_P)
                .count();
            eprintln!("n={n} gumbel={g:?} gate passes {passed}/200");
            gate_rate.push(passed as f64 / 200.0);
            raw_tops.push(tops);
        }
        // a fixed raw-score threshold: the score 5% of the queries beat at 1k
        let mut sorted = raw_tops[0].clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let threshold = sorted[189];
        let raw: Vec<usize> = raw_tops
            .iter()
            .map(|t| t.iter().filter(|s| **s > threshold).count())
            .collect();
        eprintln!(
            "raw threshold {threshold}: passes 1k {} / 10k {}",
            raw[0], raw[1]
        );

        for (n, r) in [1_000, 10_000].iter().zip(&gate_rate) {
            assert!(*r <= 0.02, "gate false-hit rate {r} at {n}");
        }
        assert!(
            raw[1] >= 2 * raw[0].max(1),
            "raw threshold: {} at 1k vs {} at 10k",
            raw[0],
            raw[1]
        );
    }
}
