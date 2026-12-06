//! Single integration-test binary for `glass-master`.
//!
//! Each module was previously its own `tests/*.rs` target, so every one of them re-linked
//! the whole axum/ort/sea-orm/wreq dependency graph. Compiling them as submodules of one
//! binary links that graph once.

mod common;

mod demo_api;
mod dst_protocol;
mod dst_state_machines;
mod phase0_hardening;
mod phase1_auth;
mod phase1_host_tokens;
mod phase1_signature;
