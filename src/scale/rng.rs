//! A tiny seeded random source and the Beta sampler behind Thompson sampling.

/// XorShift64*: small, fast, and good enough for sampling usefulness.
pub struct XorShift(u64);

impl XorShift {
    /// Seed 0 would stay at 0 forever, so it is remapped to a fixed nonzero value.
    pub fn new(seed: u64) -> XorShift {
        XorShift(if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        })
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform in the strictly open interval (0, 1): 53 random bits with the lowest forced to 1,
    /// so the numerator is odd, at least 1 and at most 2^53 - 1.
    pub fn next_f64(&mut self) -> f64 {
        ((self.next_u64() >> 11) | 1) as f64 / (1u64 << 53) as f64
    }

    /// Standard normal by Box-Muller.
    fn next_normal(&mut self) -> f64 {
        let u1 = self.next_f64();
        let u2 = self.next_f64();
        (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
    }
}

/// A usefulness count that is not finite or not positive (a hand-edited `state.json`) is read as
/// the prior 1.0.
pub fn prior_if_bad(x: f64) -> f64 {
    if x.is_finite() && x > 0.0 {
        x
    } else {
        1.0
    }
}

/// Gamma(shape, 1) by Marsaglia-Tsang; shapes below 1 are boosted: Gamma(a+1) * U^(1/a).
fn sample_gamma(shape: f64, rng: &mut XorShift) -> f64 {
    let shape = prior_if_bad(shape);
    if shape < 1.0 {
        let boost = rng.next_f64().powf(1.0 / shape);
        return sample_gamma(shape + 1.0, rng) * boost;
    }
    let d = shape - 1.0 / 3.0;
    let c = 1.0 / (9.0 * d).sqrt();
    loop {
        let x = rng.next_normal();
        let t = 1.0 + c * x;
        if t <= 0.0 {
            continue;
        }
        let v = t * t * t;
        let u = rng.next_f64();
        if u.ln() < 0.5 * x * x + d - d * v + d * v.ln() {
            return d * v;
        }
    }
}

/// One draw from Beta(a, b) as X / (X + Y) with X ~ Gamma(a), Y ~ Gamma(b).
pub fn sample_beta(a: f64, b: f64, rng: &mut XorShift) -> f64 {
    let x = sample_gamma(a, rng);
    let y = sample_gamma(b, rng);
    if x + y > 0.0 {
        x / (x + y)
    } else {
        // both draws underflowed (tiny shapes): no information, so the middle
        0.5
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mean_var(a: f64, b: f64) -> (f64, f64) {
        let mut rng = XorShift::new(42);
        let n = 20_000;
        let xs: Vec<f64> = (0..n).map(|_| sample_beta(a, b, &mut rng)).collect();
        let m = xs.iter().sum::<f64>() / n as f64;
        let v = xs.iter().map(|x| (x - m).powi(2)).sum::<f64>() / n as f64;
        (m, v)
    }

    #[test]
    fn beta_sampler_mean_and_variance() {
        for (a, b) in [(2.0, 5.0), (0.5, 0.5)] {
            let (m, v) = mean_var(a, b);
            let em = a / (a + b);
            let ev = a * b / ((a + b) * (a + b) * (a + b + 1.0));
            assert!((m - em).abs() / em < 0.02, "Beta({a},{b}) mean {m} vs {em}");
            assert!((v - ev).abs() / ev < 0.02, "Beta({a},{b}) var {v} vs {ev}");
        }
    }

    #[test]
    fn malformed_useful_never_hangs_or_nans() {
        use crate::scale::activation::keep_score;
        let mut rng = XorShift::new(7);
        for (a, b) in [
            (0.0, 0.0),
            (-1.0, 2.0),
            (f64::NAN, 1.0),
            (f64::INFINITY, 1.0),
            (1e-300, 1e-300),
        ] {
            let x = sample_beta(a, b, &mut rng);
            assert!((0.0..=1.0).contains(&x), "Beta({a},{b}) gave {x}");
            assert!(keep_score(0.0, a, b).is_finite(), "keep_score({a},{b})");
        }
    }

    #[test]
    fn uniform_stays_open_and_zero_seed_works() {
        let mut rng = XorShift::new(0);
        let first = rng.next_f64();
        for _ in 0..100_000 {
            let u = rng.next_f64();
            assert!(u > 0.0 && u < 1.0);
        }
        assert!(first > 0.0 && first < 1.0);
        assert_ne!(first, rng.next_f64());
    }
}
