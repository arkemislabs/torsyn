//! Budgeted submodular selection: which candidate memories fill the character budget. The value of a
//! set is weighted coverage (each query term or linked concept counts once, at the weight of the best
//! item covering it) minus a penalty for every near-duplicate pair. Cost-benefit greedy, compared with
//! the best single affordable item, keeps at least ½(1 − 1/e) ≈ 0.32 of the best set's value with
//! unequal costs (Khuller, Moss & Naor 1999) and never exceeds the budget.

use std::collections::{HashMap, HashSet};

use crate::scale::lsh::jaccard;

/// Default weight of the redundancy penalty.
pub const LAMBDA: f64 = 0.5;
/// Two items whose shingle sets are at least this similar count as near-duplicates.
pub const REDUNDANT_JACCARD: f64 = 0.5;

/// One candidate for selection.
#[derive(Debug, Clone, Default)]
pub struct Cand {
    pub idx: usize,
    /// chars of its line
    pub cost: usize,
    /// relevance after PPR and Thompson
    pub weight: f64,
    /// query-token ids it matches, plus concept ids it links
    pub covers: Vec<u32>,
    pub shingles: HashSet<u64>,
}

/// Pick the `idx` of the candidates to show, in the order chosen, never over `budget` in total cost.
///
/// `F(S) = Σ_f max_{s∈S, f∈covers(s)} weight(s) − lambda · Σ_{pairs s,t∈S} [jaccard(s,t) ≥ 0.5]·min(weight)`
/// (each unordered pair once). Greedy adds the affordable item with the best positive gain per char
/// (a zero cost counts as one char) until none is left, then the better of that set and the best
/// single affordable item is returned. Weights that are not finite or not positive count as 0.
pub fn select(cands: &[Cand], budget: usize, lambda: f64) -> Vec<usize> {
    let w = |i: usize| {
        let x = cands[i].weight;
        if x.is_finite() && x > 0.0 {
            x
        } else {
            0.0
        }
    };
    let covers: Vec<HashSet<u32>> = cands
        .iter()
        .map(|c| c.covers.iter().copied().collect())
        .collect();
    // near-duplicate pairs, computed only against items already chosen
    let mut dup: HashMap<(usize, usize), bool> = HashMap::new();
    let mut redundant = |a: usize, b: usize| {
        *dup.entry((a.min(b), a.max(b)))
            .or_insert_with(|| jaccard(&cands[a].shingles, &cands[b].shingles) >= REDUNDANT_JACCARD)
    };
    let mut best: HashMap<u32, f64> = HashMap::new();
    let mut chosen: Vec<usize> = Vec::new();
    let mut spent = 0usize;
    let mut total = 0.0;
    loop {
        let mut pick: Option<(usize, f64, f64)> = None; // (position, gain per char, gain)
        for i in 0..cands.len() {
            if chosen.contains(&i) || cands[i].cost > budget - spent {
                continue;
            }
            let cover: f64 = covers[i]
                .iter()
                .map(|f| (w(i) - best.get(f).copied().unwrap_or(0.0)).max(0.0))
                .sum();
            let penalty: f64 = chosen
                .iter()
                .filter(|&&t| redundant(i, t))
                .map(|&t| w(i).min(w(t)))
                .sum();
            let gain = cover - lambda * penalty;
            let ratio = gain / cands[i].cost.max(1) as f64;
            if gain > 0.0 && pick.is_none_or(|(_, r, _)| ratio > r) {
                pick = Some((i, ratio, gain));
            }
        }
        let Some((i, _, gain)) = pick else { break };
        for f in &covers[i] {
            let e = best.entry(*f).or_insert(0.0);
            *e = e.max(w(i));
        }
        spent += cands[i].cost;
        total += gain;
        chosen.push(i);
    }
    let single = (0..cands.len())
        .filter(|&i| cands[i].cost <= budget)
        .map(|i| (i, w(i) * covers[i].len() as f64))
        .filter(|(_, v)| *v > 0.0)
        .fold(None, |acc: Option<(usize, f64)>, x| match acc {
            Some(a) if a.1 >= x.1 => Some(a),
            _ => Some(x),
        });
    match single {
        Some((i, v)) if v > total => vec![cands[i].idx],
        _ => chosen.into_iter().map(|i| cands[i].idx).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scale::rng::XorShift;

    fn below(rng: &mut XorShift, n: usize) -> usize {
        ((rng.next_f64() * n as f64) as usize).min(n - 1)
    }

    /// `F(S)` straight from the definition, over positions in `cands`.
    fn value(cands: &[Cand], set: &[usize], lambda: f64) -> f64 {
        let mut best: HashMap<u32, f64> = HashMap::new();
        for &s in set {
            for f in &cands[s].covers {
                let e = best.entry(*f).or_insert(0.0);
                *e = e.max(cands[s].weight);
            }
        }
        let mut penalty = 0.0;
        for (a, &s) in set.iter().enumerate() {
            for &t in &set[a + 1..] {
                if jaccard(&cands[s].shingles, &cands[t].shingles) >= REDUNDANT_JACCARD {
                    penalty += cands[s].weight.min(cands[t].weight);
                }
            }
        }
        best.values().sum::<f64>() - lambda * penalty
    }

    fn positions(cands: &[Cand], picked: &[usize]) -> Vec<usize> {
        picked
            .iter()
            .map(|i| cands.iter().position(|c| c.idx == *i).unwrap())
            .collect()
    }

    /// `n` items over 8 features; shingles come from a pool of 6 so some pairs are near-duplicates.
    fn instance(rng: &mut XorShift, n: usize, equal_cost: bool) -> Vec<Cand> {
        (0..n)
            .map(|i| {
                let covers: Vec<u32> = (0..1 + below(rng, 3))
                    .map(|_| below(rng, 8) as u32)
                    .collect();
                let shingles: HashSet<u64> = (0..2).map(|_| below(rng, 6) as u64).collect();
                Cand {
                    idx: 100 + i,
                    cost: if equal_cost { 5 } else { 1 + below(rng, 10) },
                    weight: rng.next_f64(),
                    covers,
                    shingles,
                }
            })
            .collect()
    }

    #[test]
    fn never_over_budget() {
        let mut rng = XorShift::new(9);
        for _ in 0..500 {
            let n = below(&mut rng, 20);
            let mut cands = instance(&mut rng, n, false);
            for c in cands.iter_mut() {
                c.cost = below(&mut rng, 40);
            }
            let budget = below(&mut rng, 60);
            let picked = select(&cands, budget, LAMBDA);
            let cost: usize = positions(&cands, &picked)
                .iter()
                .map(|p| cands[*p].cost)
                .sum();
            assert!(cost <= budget, "cost {cost} over budget {budget}");
            let distinct: HashSet<&usize> = picked.iter().collect();
            assert_eq!(distinct.len(), picked.len(), "an item picked twice");
        }
    }

    #[test]
    fn near_duplicates_do_not_both_get_in() {
        let sh: HashSet<u64> = [1, 2, 3, 4].into();
        let best = Cand {
            idx: 0,
            cost: 10,
            weight: 1.0,
            covers: vec![0, 1],
            shingles: sh.clone(),
        };
        let copy = Cand {
            idx: 1,
            ..best.clone()
        };
        let other = Cand {
            idx: 2,
            cost: 10,
            weight: 0.6,
            covers: vec![0, 2],
            shingles: [7, 8, 9].into(),
        };
        let mut picked = select(&[best, copy, other], 100, LAMBDA);
        picked.sort_unstable();
        assert!(picked == [0, 2] || picked == [1, 2], "picked {picked:?}");
    }

    fn brute_force(cands: &[Cand], budget: usize) -> f64 {
        let n = cands.len();
        (0u32..1 << n)
            .filter_map(|mask| {
                let set: Vec<usize> = (0..n).filter(|i| mask & (1 << i) != 0).collect();
                let cost: usize = set.iter().map(|i| cands[*i].cost).sum();
                (cost <= budget).then(|| value(cands, &set, LAMBDA))
            })
            .fold(0.0, f64::max)
    }

    #[test]
    fn within_bound_of_optimum() {
        let mut rng = XorShift::new(2026);
        for equal_cost in [false, true] {
            let bound = if equal_cost { 0.63 } else { 0.316 };
            for _ in 0..200 {
                let cands = instance(&mut rng, 12, equal_cost);
                let budget = 5 + below(&mut rng, 26);
                let opt = brute_force(&cands, budget);
                let got = value(
                    &cands,
                    &positions(&cands, &select(&cands, budget, LAMBDA)),
                    LAMBDA,
                );
                assert!(
                    got >= bound * opt - 1e-12,
                    "greedy {got} < {bound} x optimum {opt} (equal costs: {equal_cost})"
                );
            }
        }
    }
}
