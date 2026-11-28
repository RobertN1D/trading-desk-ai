//! Domain types, ports (traits), errors, and config for the multi-symbol scalp desk.
//!
//! Live trading is gated; default mode is demo-only.

mod adaptive_edge;
mod config;
mod costs;
mod domain;
mod error;
mod traits;

pub use adaptive_edge::*;
pub use config::*;
pub use costs::*;
pub use domain::*;
pub use error::*;
pub use traits::*;
