//! Activation (ACT-R base level), usefulness and the hot set: which memories stay in the fast path.

use std::collections::HashSet;

use crate::library::{Library, Rule, PERSONAL};
use crate::scale::rng::prior_if_bad;
use crate::state::State;
use crate::timeutil::{parse_ts, total_seconds, Time};

/// Ages below an hour count as an hour, so a brand-new item does not blow up the power law.
const MIN_AGE_DAYS: f64 = 1.0 / 24.0;

/// ACT-R base level: `ln Σ max(t, 1/24)^-d` over the ages (in days) of past presentations.
pub fn base_level(ages_days: &[f64], d: f64) -> f64 {
    if ages_days.is_empty() {
        return f64::NEG_INFINITY;
    }
    ages_days
        .iter()
        .map(|t| t.max(MIN_AGE_DAYS).powf(-d))
        .sum::<f64>()
        .ln()
}

/// How much to keep an item: activation plus the log of its expected usefulness.
/// Malformed counts (not finite or not positive) are read as the prior 1.0; the result is never NaN.
pub fn keep_score(b: f64, alpha: f64, beta: f64) -> f64 {
    let (a, be) = (prior_if_bad(alpha), prior_if_bad(beta));
    let ratio = a / (a + be);
    let s = b + if ratio > 0.0 { ratio.ln() } else { 0.5f64.ln() };
    if s.is_nan() {
        f64::NEG_INFINITY
    } else {
        s
    }
}

/// Exempt from archive (and from consolidation): enforced rules, personal lessons, importance of 0.9
/// or more, concepts.
pub fn exempt(r: &Rule) -> bool {
    r.enforced() || r.scope == PERSONAL || r.importance_f64() >= 0.9 || r.kind == "concept"
}

/// An item's keep score: ACT-R activation of its shown times (and creation) plus log usefulness.
pub fn score(r: &Rule, st: &State, now: Time) -> f64 {
    let ages: Vec<f64> = st
        .shown
        .get(&r.id)
        .into_iter()
        .flatten()
        .map(String::as_str)
        .chain(std::iter::once(r.created_at.as_str()))
        .filter_map(parse_ts)
        .map(|t| total_seconds(&now, &t) / 86400.0)
        .collect();
    let (a, b) = st.useful.get(&r.id).copied().unwrap_or((1.0, 1.0));
    keep_score(base_level(&ages, 0.5), a, b)
}

/// Every exempt live item, plus the `hot_max` live items with the best keep score
/// (exempt items do not count toward `hot_max`; ties break by id).
pub fn hot_set(view: &Library, st: &State, now: Time, hot_max: usize) -> HashSet<String> {
    let mut hot = HashSet::new();
    let mut rest: Vec<(f64, &str)> = Vec::new();
    for r in view.live() {
        if exempt(r) {
            hot.insert(r.id.clone());
        } else {
            rest.push((score(r, st, now), r.id.as_str()));
        }
    }
    rest.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    hot.extend(rest.into_iter().take(hot_max).map(|(_, id)| id.to_string()));
    hot
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::ACTIVE;
    use crate::timeutil::{isoformat, now};

    fn lib(rules: Vec<Rule>) -> Library {
        Library {
            path: std::path::PathBuf::new(),
            version: 0,
            rules,
            readonly: true,
        }
    }

    fn ago(days: i64) -> String {
        isoformat(&(now() - chrono::Duration::days(days)))
    }

    fn item(id: &str, created_days_ago: i64) -> Rule {
        let mut r = Rule::new(id, format!("lesson {id}"));
        r.created_at = ago(created_days_ago);
        r
    }

    #[test]
    fn power_law_recency_and_frequency() {
        let mut st = State::default();
        st.shown
            .insert("often".into(), (0..10).map(|_| ago(7)).collect());
        st.shown.insert("once".into(), vec![ago(7)]);
        st.shown.insert("old".into(), vec![ago(365)]);
        // identical creation dates, so only the presentations differ
        let l = lib(vec![
            item("often", 400),
            item("once", 400),
            item("old", 400),
        ]);
        let t = now();
        let s = |id: &str| score(l.rules.iter().find(|r| r.id == id).unwrap(), &st, t);
        assert!(s("often") > s("once"));
        assert!(s("once") > s("old"));
        assert_eq!(base_level(&[], 0.5), f64::NEG_INFINITY);
        assert!((base_level(&[0.0], 0.5) - (24f64).powf(0.5).ln()).abs() < 1e-12);
        assert!(keep_score(0.0, 3.0, 1.0) > keep_score(0.0, 1.0, 3.0));
    }

    #[test]
    fn hot_max_one_keeps_the_higher_activation_item() {
        let mut st = State::default();
        st.shown
            .insert("busy".into(), (0..5).map(|_| ago(1)).collect());
        let l = lib(vec![item("busy", 30), item("idle", 30)]);
        let hot = hot_set(&l, &st, now(), 1);
        assert_eq!(hot.len(), 1);
        assert!(hot.contains("busy"));
        // a shown time in the future must not panic
        st.shown.insert("idle".into(), vec![ago(-3)]);
        assert_eq!(hot_set(&l, &st, now(), 1).len(), 1);
    }

    #[test]
    fn hot_set_caps_and_keeps_exempt() {
        let mut rules: Vec<Rule> = (0..3000)
            .map(|i| item(&format!("n{i:04}"), i % 300))
            .collect();
        let mut enforced = item("enf", 900);
        enforced.status = ACTIVE.into();
        enforced.check = Some(serde_json::json!({"type": "regex"}));
        let mut personal = item("pers", 900);
        personal.scope = PERSONAL.into();
        let mut important = item("imp", 900);
        important.set_importance(0.95);
        let mut concept = item("con", 900);
        concept.kind = "concept".into();
        rules.extend([enforced, personal, important, concept]);
        let l = lib(rules);
        let hot = hot_set(&l, &State::default(), now(), 2000);
        assert_eq!(hot.len(), 2004);
        for id in ["enf", "pers", "imp", "con"] {
            assert!(hot.contains(id), "{id} must stay");
        }
        assert_eq!(hot.iter().filter(|id| id.starts_with('n')).count(), 2000);
    }
}
