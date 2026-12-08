//! Consolidation by description length: groups of similar memories about one concept, and the test a
//! proposed merge must pass (one general memory shorter than the members it replaces).

use std::collections::{BTreeMap, HashSet};

use crate::library::{Library, Rule};
use crate::pytext;
use crate::scale::activation::exempt;
use crate::scale::lsh::{jaccard, rule_text, token_set};

/// Smallest group worth consolidating.
pub const MIN_SIZE: usize = 5;
/// Word-set similarity at which two memories about one concept belong together.
pub const MIN_JACCARD: f64 = 0.5;

/// Groups of similar memories: connected components of the live, non-exempt items that share an
/// `about` concept with a word-set Jaccard of at least `min_jaccard`; only components of `min_size` or
/// more. Pairs are compared only inside one concept's items, so the work grows with the largest
/// concept, not with the library. Ids sorted within a group; groups sorted by their first id.
pub fn clusters(view: &Library, min_size: usize, min_jaccard: f64) -> Vec<Vec<String>> {
    let concepts: HashSet<&str> = view
        .live()
        .into_iter()
        .filter(|r| r.kind == "concept")
        .map(|r| r.id.as_str())
        .collect();
    let items: Vec<&Rule> = view.live().into_iter().filter(|r| !exempt(r)).collect();
    let mut groups: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, r) in items.iter().enumerate() {
        for l in &r.links {
            if l.rel == "about" && concepts.contains(l.to.as_str()) {
                let g = groups.entry(l.to.as_str()).or_default();
                if !g.contains(&i) {
                    g.push(i);
                }
            }
        }
    }
    let sets: Vec<HashSet<u64>> = items.iter().map(|r| token_set(&rule_text(r))).collect();
    let mut parent: Vec<usize> = (0..items.len()).collect();
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    for members in groups.values() {
        for (n, &a) in members.iter().enumerate() {
            for &b in &members[n + 1..] {
                if jaccard(&sets[a], &sets[b]) >= min_jaccard {
                    let (ra, rb) = (root(&mut parent, a), root(&mut parent, b));
                    parent[ra.max(rb)] = ra.min(rb);
                }
            }
        }
    }
    let mut comps: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for i in groups.values().flatten() {
        let r = root(&mut parent, *i);
        let c = comps.entry(r).or_default();
        if !c.contains(&items[*i].id) {
            c.push(items[*i].id.clone());
        }
    }
    let mut out: Vec<Vec<String>> = comps
        .into_values()
        .filter(|c| c.len() >= min_size)
        .map(|mut c| {
            c.sort();
            c
        })
        .collect();
    out.sort();
    out
}

/// What a memory costs to describe: the characters of its requirement and rationale.
pub fn description_len(r: &Rule) -> usize {
    pytext::len(&r.requirement) + pytext::len(&r.rationale)
}

/// A merge is worth it when the merged memory (requirement plus rationale) is shorter than its members
/// together: the description gets shorter, so the merge compressed real repetition.
pub fn mdl_accept(merged: &Rule, members: &[&Rule]) -> bool {
    description_len(merged) < members.iter().map(|m| description_len(m)).sum::<usize>()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::{Link, ACTIVE, PERSONAL};
    use std::path::PathBuf;

    fn lib(rules: Vec<Rule>) -> Library {
        Library {
            path: PathBuf::new(),
            version: 0,
            rules,
            readonly: true,
        }
    }

    fn concept(id: &str) -> Rule {
        let mut c = Rule::new(id, format!("{id}: an area of the code"));
        c.kind = "concept".into();
        c.triggers = serde_json::json!({"paths": ["src/**"]});
        c
    }

    fn about(id: &str, text: &str, to: &str) -> Rule {
        let mut r = Rule::new(id, text);
        r.kind = "attempt".into();
        r.outcome = Some("failed".into());
        r.links = vec![Link {
            rel: "about".into(),
            to: to.into(),
        }];
        r
    }

    fn retries(n: usize, to: &str) -> Vec<Rule> {
        let fixes = [
            "a mutex",
            "a semaphore",
            "a file lock",
            "a redis lock",
            "an advisory lock",
            "a queue",
        ];
        (0..n)
            .map(|i| {
                about(
                    &format!("a_{i}"),
                    &format!(
                        "Tried guarding the sync retry worker with {} to stop duplicate jobs",
                        fixes[i]
                    ),
                    to,
                )
            })
            .collect()
    }

    #[test]
    fn cluster_of_five_found() {
        let mut rules = vec![concept("c_sync"), concept("c_ui")];
        rules.extend(retries(5, "c_sync"));
        rules.push(about(
            "x_far",
            "Bananas ripen faster beside apples in a paper bag",
            "c_sync",
        ));
        // similar text, but about another concept: not in the group
        rules.push(about(
            "x_ui",
            "Tried guarding the sync retry worker with a latch to stop duplicate jobs",
            "c_ui",
        ));
        let found = clusters(&lib(rules), MIN_SIZE, MIN_JACCARD);
        assert_eq!(found, vec![vec!["a_0", "a_1", "a_2", "a_3", "a_4"]]);
    }

    #[test]
    fn four_is_not_a_cluster() {
        let mut rules = vec![concept("c_sync")];
        rules.extend(retries(4, "c_sync"));
        assert!(clusters(&lib(rules.clone()), MIN_SIZE, MIN_JACCARD).is_empty());
        // exempt items and dead ones do not count toward five
        let mut pinned = about(
            "a_8",
            &rules[1].requirement.replace("mutex", "flag"),
            "c_sync",
        );
        pinned.set_importance(0.95);
        let mut mine = about(
            "a_9",
            &rules[1].requirement.replace("mutex", "barrier"),
            "c_sync",
        );
        mine.scope = PERSONAL.into();
        let mut enforced = about(
            "a_7",
            &rules[1].requirement.replace("mutex", "token"),
            "c_sync",
        );
        enforced.status = ACTIVE.into();
        enforced.check = Some(serde_json::json!({"tools": ["Bash"], "match": []}));
        let mut old = about(
            "a_6",
            &rules[1].requirement.replace("mutex", "lease"),
            "c_sync",
        );
        old.invalid_at = Some("2026-01-01T00:00:00+00:00".into());
        rules.extend([pinned, mine, enforced, old]);
        assert!(clusters(&lib(rules), MIN_SIZE, MIN_JACCARD).is_empty());
    }

    #[test]
    fn merge_must_be_shorter_than_its_members() {
        let members = retries(5, "c_sync");
        let refs: Vec<&Rule> = members.iter().collect();
        let short = Rule::new(
            "m",
            "Locks around the sync retry worker did not stop duplicate jobs",
        );
        assert!(mdl_accept(&short, &refs));
        let total: String = members.iter().map(|m| m.requirement.as_str()).collect();
        let long = Rule::new("m", total);
        assert!(!mdl_accept(&long, &refs));
        let mut padded = short.clone();
        padded.rationale = "x".repeat(400);
        assert!(!mdl_accept(&padded, &refs), "the rationale counts too");
    }
}
