//! Authoritative Camel Up server internals.
//!
//! The binary in `main.rs` is a thin shell around these modules:
//!
//! * [`config`] — boot configuration and the fail-closed token lookup.
//! * [`token`] — constant-time token comparison; never prints its value.
//! * [`store`] — append-only, hash-chained JSONL event log per room.
//! * [`sse`] — server-sent-event plumbing for `/api/stream`.
//! * [`app`] — axum router, token gate middleware, static hosting.
//!
//! Exposed as a library so the integration tests can drive the router in
//! process without binding a port.

pub mod app;
pub mod config;
pub mod sse;
pub mod store;
pub mod token;
