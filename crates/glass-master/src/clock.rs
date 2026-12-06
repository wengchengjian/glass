//! Injectable monotonic and wall clocks.
//!
//! The trait lives in `glass-core` so the host, the master, and deterministic
//! simulation tests all share one definition; this module re-exports it for the
//! master's public API and for existing `use crate::clock::Clock` imports.
//!
//! Production uses [`SystemClock`]; deterministic simulation tests install a manual
//! clock so challenge/nonce/session lifetimes can be advanced without sleeping.

pub use glass_core::clock::{Clock, SystemClock};
