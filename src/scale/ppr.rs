//! Personalized PageRank by local push (Andersen-Chung-Lang) over the memory link graph. The work
//! depends on the seeds and `1 / (alpha * eps)`, never on how many memories exist.

use std::collections::{HashMap, HashSet, VecDeque};

use crate::checks::{glob_candidates, normalize_path, path_matches_prepared};
use crate::library::Library;
use crate::pyjson::py_str;

/// The hot, live memories and their undirected links. `adj[i]` is sorted and deduplicated.
pub struct Graph {
    pub ids: Vec<String>,
    pub adj: Vec<Vec<usize>>,
}

/// Undirected edges between live hot memories:
/// - every `links` entry whose target is also live and hot (`superseded_by` is not a link, so it
///   never makes an edge);
/// - an `about` edge between a concept and a memory it covers: a concept covers a memory when any
///   concept `triggers.paths` glob matches any of the memory's `triggers.paths` entries (read as
///   paths), or the two lists share an entry. Concepts do not cover other concepts.
///
/// Node order is by id, so results are deterministic. `hot` must be the bounded hot set: the
/// coverage pass costs O(|hot concepts| x |hot memories with paths| x paths x globs).
pub fn graph(view: &Library, hot: &HashSet<String>) -> Graph {
    let mut rules: Vec<_> = view
        .live()
        .into_iter()
        .filter(|r| hot.contains(&r.id))
        .collect();
    rules.sort_by(|a, b| a.id.cmp(&b.id));
    rules.dedup_by(|a, b| a.id == b.id);
    let index: HashMap<&str, usize> = rules
        .iter()
        .enumerate()
        .map(|(i, r)| (r.id.as_str(), i))
        .collect();
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); rules.len()];
    let mut edge = |a: usize, b: usize| {
        if a != b {
            adj[a].push(b);
            adj[b].push(a);
        }
    };
    for (i, r) in rules.iter().enumerate() {
        for l in &r.links {
            if let Some(&j) = index.get(l.to.as_str()) {
                edge(i, j);
            }
        }
    }
    let paths: Vec<Vec<String>> = rules
        .iter()
        .map(|r| {
            r.trigger_list("paths")
                .iter()
                .map(py_str)
                .filter(|p| !p.trim().is_empty())
                .collect()
        })
        .collect();
    // Normalize each memory's paths once; build each concept's glob candidates once.
    let norm: Vec<Vec<String>> = paths
        .iter()
        .map(|ps| ps.iter().map(|p| normalize_path(p)).collect())
        .collect();
    for (c, concept) in rules.iter().enumerate() {
        if concept.kind != "concept" || paths[c].is_empty() {
            continue;
        }
        let cands = glob_candidates(&paths[c]);
        for (m, memory) in rules.iter().enumerate() {
            if memory.kind == "concept" || paths[m].is_empty() {
                continue;
            }
            let covers = paths[m].iter().any(|p| paths[c].contains(p))
                || norm[m].iter().any(|p| path_matches_prepared(p, &cands));
            if covers {
                edge(c, m);
            }
        }
    }
    for l in &mut adj {
        l.sort_unstable();
        l.dedup();
    }
    Graph {
        ids: rules.iter().map(|r| r.id.clone()).collect(),
        adj,
    }
}

/// Lazy-walk push. `seeds` are (node, weight) and are normalized to sum 1 (non-positive weights and
/// unknown nodes are ignored). Pushing u with residual r: `p[u] += alpha*r`, each neighbour gets
/// `(1-alpha)*r/(2*deg u)`, and u keeps `(1-alpha)*r/2`; a degree-0 node moves all of r to `p`.
/// A node is pushed while `r[u] >= eps * max(deg u, 1)`. Returns the non-zero `p`, largest first.
/// A seed whose normalized weight is below `eps * deg` is never pushed and may be absent from the
/// output, so callers must union their direct hits themselves. The returned `p` is not
/// degree-normalized. Unless `0 < alpha < 1` and `eps` is finite and positive, nothing is returned.
pub fn local_push(g: &Graph, seeds: &[(usize, f64)], alpha: f64, eps: f64) -> Vec<(usize, f64)> {
    local_push_counted(g, seeds, alpha, eps).0
}

fn local_push_counted(
    g: &Graph,
    seeds: &[(usize, f64)],
    alpha: f64,
    eps: f64,
) -> (Vec<(usize, f64)>, usize) {
    if !(alpha > 0.0 && alpha < 1.0 && eps.is_finite() && eps > 0.0) {
        return (Vec::new(), 0);
    }
    let mut r: HashMap<usize, f64> = HashMap::new();
    let mut total = 0.0;
    for &(u, w) in seeds {
        if u < g.adj.len() && w.is_finite() && w > 0.0 {
            *r.entry(u).or_insert(0.0) += w;
            total += w;
        }
    }
    let mut p: HashMap<usize, f64> = HashMap::new();
    if total <= 0.0 {
        return (Vec::new(), 0);
    }
    for v in r.values_mut() {
        *v /= total;
    }
    let over = |u: usize, ru: f64| ru >= eps * g.adj[u].len().max(1) as f64;
    let mut queue: VecDeque<usize> = VecDeque::new();
    let mut queued: HashSet<usize> = HashSet::new();
    let mut start: Vec<usize> = r.keys().copied().collect();
    start.sort_unstable();
    for u in start {
        if over(u, r[&u]) {
            queue.push_back(u);
            queued.insert(u);
        }
    }
    let mut pushes = 0;
    while let Some(u) = queue.pop_front() {
        queued.remove(&u);
        let ru = r.get(&u).copied().unwrap_or(0.0);
        if !over(u, ru) {
            continue;
        }
        pushes += 1;
        let deg = g.adj[u].len();
        if deg == 0 {
            *p.entry(u).or_insert(0.0) += ru;
            r.insert(u, 0.0);
            continue;
        }
        *p.entry(u).or_insert(0.0) += alpha * ru;
        let share = (1.0 - alpha) * ru / (2.0 * deg as f64);
        r.insert(u, (1.0 - alpha) * ru / 2.0);
        for &v in &g.adj[u] {
            let rv = r.entry(v).or_insert(0.0);
            *rv += share;
            if over(v, *rv) && queued.insert(v) {
                queue.push_back(v);
            }
        }
        if over(u, r[&u]) && queued.insert(u) {
            queue.push_back(u);
        }
    }
    let mut out: Vec<(usize, f64)> = p.into_iter().filter(|&(_, v)| v > 0.0).collect();
    out.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    (out, pushes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::{Link, Rule};
    use crate::scale::rng::XorShift;
    use serde_json::json;

    const ALPHA: f64 = 0.15;
    const EPS: f64 = 1e-4;

    fn from_edges(n: usize, edges: &[(usize, usize)]) -> Graph {
        let mut adj = vec![Vec::new(); n];
        for &(a, b) in edges {
            adj[a].push(b);
            adj[b].push(a);
        }
        for l in &mut adj {
            l.sort_unstable();
            l.dedup();
        }
        Graph {
            ids: (0..n).map(|i| format!("n{i}")).collect(),
            adj,
        }
    }

    fn random_edges(n: usize, m: usize, offset: usize, rng: &mut XorShift) -> Vec<(usize, usize)> {
        let mut e = Vec::new();
        while e.len() < m {
            let a = (rng.next_f64() * n as f64) as usize;
            let b = (rng.next_f64() * n as f64) as usize;
            if a != b {
                e.push((a + offset, b + offset));
            }
        }
        e
    }

    /// p = alpha*s + (1-alpha) * p * W, W = (I + D^-1 A)/2 (isolated nodes: W row = identity).
    fn power_iteration(g: &Graph, s: &[f64], steps: usize) -> Vec<f64> {
        let n = g.adj.len();
        let mut p = s.to_vec();
        for _ in 0..steps {
            let mut next: Vec<f64> = s.iter().map(|x| ALPHA * x).collect();
            for u in 0..n {
                let d = g.adj[u].len();
                if d == 0 {
                    next[u] += (1.0 - ALPHA) * p[u];
                    continue;
                }
                next[u] += (1.0 - ALPHA) * p[u] / 2.0;
                for &v in &g.adj[u] {
                    next[v] += (1.0 - ALPHA) * p[u] / (2.0 * d as f64);
                }
            }
            p = next;
        }
        p
    }

    /// Per node, `0 <= exact - p <= eps * max(deg, 1)`: the push leaves residual r[u] < eps*deg(u),
    /// and exact - p = sum_u r[u] * pr(e_u); by reversibility of the walk the sum at v is below
    /// eps * deg(v). The 1e-9 slack covers the finite 2,000-step power iteration.
    #[test]
    fn push_matches_power_iteration() {
        let mut rng = XorShift::new(7);
        let g = from_edges(200, &random_edges(200, 500, 0, &mut rng));
        let seeds = [(3usize, 2.0), (50, 1.0), (120, 1.0)];
        let mut s = vec![0.0; 200];
        for &(i, w) in &seeds {
            s[i] = w / 4.0;
        }
        let exact = power_iteration(&g, &s, 2000);
        let got = local_push(&g, &seeds, ALPHA, EPS);
        let mut p = vec![0.0; 200];
        for &(i, v) in &got {
            p[i] = v;
        }
        for u in 0..200 {
            let bound = EPS * g.adj[u].len().max(1) as f64;
            let err = exact[u] - p[u];
            assert!(
                err >= -1e-9 && err <= bound + 1e-9,
                "node {u}: err {err}, bound {bound}"
            );
        }
        assert!(
            got.windows(2).all(|w| w[0].1 >= w[1].1),
            "sorted descending"
        );
    }

    #[test]
    fn push_work_is_independent_of_graph_size() {
        let mut rng = XorShift::new(11);
        let core = random_edges(40, 120, 0, &mut rng);
        let mut counts = Vec::new();
        for total in [1_000usize, 100_000] {
            let mut edges = core.clone();
            let mut r2 = XorShift::new(99);
            edges.extend(random_edges(total - 40, 3 * (total - 40), 40, &mut r2));
            let g = from_edges(total, &edges);
            let (_, pushes) = local_push_counted(&g, &[(0, 1.0), (5, 1.0)], ALPHA, EPS);
            assert!(pushes as f64 <= 1.0 / (ALPHA * EPS), "{pushes} pushes");
            counts.push(pushes);
        }
        assert!(
            counts[0] > 100,
            "the walk should do real work: {}",
            counts[0]
        );
        assert_eq!(counts[0], counts[1]);
    }

    #[test]
    fn isolated_seed_returns_itself() {
        let g = from_edges(3, &[(1, 2)]);
        let got = local_push(&g, &[(0, 5.0)], ALPHA, EPS);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].0, 0);
        assert!((got[0].1 - 1.0).abs() < 1e-12);
    }

    #[test]
    fn bad_seeds_and_params_return_quickly() {
        let g = from_edges(4, &[(0, 1), (1, 2)]);
        assert!(local_push(&g, &[], ALPHA, EPS).is_empty());
        for w in [f64::NAN, f64::INFINITY, 0.0, -1.0] {
            assert!(
                local_push(&g, &[(0, w)], ALPHA, EPS).is_empty(),
                "weight {w}"
            );
        }
        assert!(local_push(&g, &[(99, 1.0)], ALPHA, EPS).is_empty());
        // a bad seed beside a good one is ignored, not counted in the normalizer
        let mixed = local_push(&g, &[(99, 1.0), (3, 1.0)], ALPHA, EPS);
        assert_eq!(mixed.len(), 1);
        assert!((mixed[0].1 - 1.0).abs() < 1e-12);
        let dup = local_push(&g, &[(0, 1.0), (0, 2.0), (1, 3.0)], ALPHA, EPS);
        let sum = local_push(&g, &[(0, 3.0), (1, 3.0)], ALPHA, EPS);
        assert_eq!(dup, sum);
        assert!(local_push(&g, &[(0, 1.0)], ALPHA, 0.0).is_empty());
        assert!(local_push(&g, &[(0, 1.0)], ALPHA, -1.0).is_empty());
        assert!(local_push(&g, &[(0, 1.0)], ALPHA, f64::NAN).is_empty());
        assert!(local_push(&g, &[(0, 1.0)], 0.0, EPS).is_empty());
        assert!(local_push(&g, &[(0, 1.0)], 1.0, EPS).is_empty());
        assert!(local_push(&g, &[(0, 1.0)], f64::NAN, EPS).is_empty());
    }

    fn mem(id: &str, kind: &str, paths: &[&str], links: &[(&str, &str)]) -> Rule {
        let mut r = Rule::new(id, id);
        r.kind = kind.into();
        r.triggers = json!({ "paths": paths });
        r.links = links
            .iter()
            .map(|(rel, to)| Link {
                rel: (*rel).into(),
                to: (*to).into(),
            })
            .collect();
        r
    }

    #[test]
    fn graph_edges() {
        let mut lib = Library::empty("x".into());
        lib.add(mem(
            "a",
            "rule",
            &["src/db/pool.rs"],
            &[("see_also", "b"), ("fixes", "gone"), ("see_also", "cold")],
        ));
        lib.add(mem("b", "fact", &[], &[("depends_on", "a")]));
        lib.add(mem("c", "concept", &["src/db/**"], &[]));
        lib.add(mem("d", "decision", &["src/db/**"], &[]));
        lib.add(mem("e", "rule", &["docs/x.md"], &[]));
        lib.add(mem("cold", "rule", &[], &[]));
        let mut old = mem("old", "rule", &[], &[("see_also", "a")]);
        old.superseded_by = Some("a".into());
        old.status = "superseded".into();
        lib.add(old);
        let hot: HashSet<String> = ["a", "b", "c", "d", "e", "old"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let g = graph(&lib, &hot);
        assert_eq!(g.ids, ["a", "b", "c", "d", "e"]);
        let ix = |id: &str| g.ids.iter().position(|x| x == id).unwrap();
        // a-b once (declared both ways), a-c and d-c by glob coverage; e isolated.
        assert_eq!(g.adj[ix("a")], vec![ix("b"), ix("c")]);
        assert_eq!(g.adj[ix("b")], vec![ix("a")]);
        assert_eq!(g.adj[ix("c")], vec![ix("a"), ix("d")]);
        assert!(g.adj[ix("e")].is_empty());
    }
}
