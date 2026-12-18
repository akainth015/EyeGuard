//! Shared pieces of the EyeGuard mesh service.
//!
//! The Hydro dataflow itself is generated per binary (`build.rs` writes it to `OUT_DIR`), so this
//! crate holds what both entry points share:
//!
//! - `http`: the wire contract, validation, response bodies, and the axum router the server serves
//! - `metrics`: CloudWatch Embedded Metric Format lines
//! - `mailbox`: the stream Hydro reads heartbeats from when the host ticks the graph synchronously
//!
//! `bin/server.rs` runs the dataflow on its own thread and serves HTTP over TCP; `bin/lambda.rs` owns
//! the dataflow inside one Lambda execution environment and ticks it once per invocation.

pub mod http;
pub mod mailbox;
pub mod metrics;

pub use http::{ANSWER_TIMEOUT, HttpConfig, PendingRequests, Waiting};
pub use metrics::Metrics;
