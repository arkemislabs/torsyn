//! Scaling core: the pieces that keep memory fast and tidy as it grows. Later tasks add activation,
//! rng, ppr, gate, select and consolidate next to `lsh`.

pub mod activation;
pub mod consolidate;
pub mod gate;
pub mod lsh;
pub mod ppr;
pub mod rng;
pub mod select;
