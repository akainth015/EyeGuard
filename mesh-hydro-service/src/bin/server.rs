//! The mesh service as a long-running server: axum over TCP, with the dataflow on its own thread.
//!
//! This is the binary to run locally (`cargo run --bin server`) and the one you would deploy to a VM or
//! container. Lambda uses `bin/lambda.rs` instead.

/// The dataflow `build.rs` generates for this crate (see `build.rs` for the flow it describes).
#[allow(unused_imports, unused_qualifications, non_snake_case, clippy::all)]
mod generated {
    include!(concat!(env!("OUT_DIR"), "/embedded.rs"));
}

use hydro_lang::compile::embedded_runtime::{
    Acknowledgements, EmbeddedInputChannel, EmbeddedOutputChannel, Promises,
};
use hydro_lang::prelude::manual_proof;
use mesh_hydro::{Heartbeat, HeartbeatAnswer, RequestId};
use mesh_hydro_service::{HttpConfig, http};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Notify, mpsc};

/// Heartbeats a client can have in flight before the server applies backpressure.
const INBOUND_CAPACITY: usize = 1024;

/// How long the dataflow thread waits for new work before draining the graph again.
const IDLE_TICK: Duration = Duration::from_millis(50);

#[tokio::main]
async fn main() {
    let config = HttpConfig::from_env();
    let metrics = config.metrics();

    let (inbound_tx, inbound_rx) = mpsc::channel::<(RequestId, Heartbeat)>(INBOUND_CAPACITY);
    let pending = http::new_pending();
    let notify = Arc::new(Notify::new());

    spawn_dataflow(
        inbound_rx,
        Arc::clone(&pending),
        metrics.clone(),
        Arc::clone(&notify),
    );

    let router = http::router(inbound_tx, pending, notify, metrics);
    let listener = tokio::net::TcpListener::bind(&config.addr)
        .await
        .unwrap_or_else(|err| panic!("cannot bind {}: {err}", config.addr));

    println!("mesh service listening on http://{}", config.addr);

    axum::serve(listener, router)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .expect("the HTTP server runs");
}

/// The graph is not `Send`, so it lives on one dedicated thread for the life of the process.
fn spawn_dataflow(
    inbound: mpsc::Receiver<(RequestId, Heartbeat)>,
    pending: http::PendingRequests,
    metrics: mesh_hydro_service::Metrics,
    notify: Arc<Notify>,
) {
    std::thread::Builder::new()
        .name("mesh-dataflow".to_owned())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("the dataflow thread builds a runtime");

            runtime.block_on(async move {
                let inputs = generated::mesh_api::EmbeddedInputs {
                    heartbeats: EmbeddedInputChannel::new(
                        tokio_stream::wrappers::ReceiverStream::new(inbound),
                        Promises::new()
                            .total_order(manual_proof!(/** a channel hands heartbeats over in the order they arrived */))
                            .exactly_once(manual_proof!(/** each heartbeat is handed over once */)),
                    ),
                };

                let outputs = generated::mesh_api::EmbeddedOutputs {
                    answers: EmbeddedOutputChannel::new(
                        move |answer: HeartbeatAnswer| http::complete(&pending, &metrics, answer),
                        Acknowledgements::new(),
                    ),
                };

                let mut graph = generated::mesh_api(inputs, outputs).into_erased_sync();

                loop {
                    graph.run_available_sync();

                    // Wake as soon as a heartbeat arrives; the tick covers anything the graph only makes
                    // progress on later, so a quiet mesh still drains.
                    tokio::select! {
                        _ = notify.notified() => {}
                        _ = tokio::time::sleep(IDLE_TICK) => {}
                    }
                }
            });
        })
        .expect("the dataflow thread starts");
}

/// Containers stop the service with SIGTERM; a terminal stops it with Ctrl-C.
async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c().await.expect("Ctrl-C is handled");
    };

    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("SIGTERM is handled")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
}
