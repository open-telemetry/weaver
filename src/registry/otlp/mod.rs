// SPDX-License-Identifier: Apache-2.0

//! A basic OTLP receiver integrated into Weaver.
//!
//! One axum app carries the OTLP/gRPC services and OTLP/HTTP endpoints
//! ([`receiver`]) and the live-check admin API ([`admin`]). It runs on one background thread with one
//! runtime, and stops on a signal, on inactivity, on `POST /stop`, or when the
//! checker is done.

pub mod admin;
pub mod conversion;
pub mod otlp_ingester;
pub mod receiver;

use std::fmt::{Display, Formatter};
use std::future::IntoFuture;
use std::net::{AddrParseError, SocketAddr};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use admin::{AppState, Report};
use axum::Router;
use grpc_stubs::proto::collector::logs::v1::ExportLogsServiceRequest;
use grpc_stubs::proto::collector::metrics::v1::ExportMetricsServiceRequest;
use grpc_stubs::proto::collector::profiles::v1development::ExportProfilesServiceRequest;
use grpc_stubs::proto::collector::trace::v1::ExportTraceServiceRequest;
use log::{info, warn};
use miette::Diagnostic;
use receiver::OtlpReceiver;
use serde::Serialize;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio::time::sleep;
use weaver_common::diagnostic::{DiagnosticMessage, DiagnosticMessages};
use weaver_common::log_warn;
use weaver_common::vdir::ByteSizeLimit;

/// How many exports can queue before exporters wait.
const CHANNEL_CAPACITY: usize = 100;

/// Expose the OTLP gRPC services.
/// See the build.rs file for more information.
pub mod grpc_stubs {
    #[path = ""]
    pub mod proto {
        #[path = ""]
        pub mod collector {
            #[path = ""]
            pub mod logs {
                #[allow(unused_qualifications)]
                #[allow(unused_results)]
                #[allow(clippy::enum_variant_names)]
                #[allow(clippy::double_must_use)]
                #[allow(rustdoc::invalid_html_tags)]
                #[allow(dead_code)]
                #[path = "opentelemetry.proto.collector.logs.v1.rs"]
                pub mod v1;
            }
            #[path = ""]
            pub mod metrics {
                #[allow(unused_qualifications)]
                #[allow(unused_results)]
                #[allow(clippy::enum_variant_names)]
                #[allow(clippy::double_must_use)]
                #[allow(rustdoc::invalid_html_tags)]
                #[allow(dead_code)]
                #[path = "opentelemetry.proto.collector.metrics.v1.rs"]
                pub mod v1;
            }
            #[path = ""]
            pub mod trace {
                #[allow(unused_qualifications)]
                #[allow(unused_results)]
                #[allow(clippy::enum_variant_names)]
                #[allow(clippy::double_must_use)]
                #[allow(rustdoc::invalid_html_tags)]
                #[allow(dead_code)]
                #[path = "opentelemetry.proto.collector.trace.v1.rs"]
                pub mod v1;
            }
            #[path = ""]
            pub mod profiles {
                #[allow(unused_qualifications)]
                #[allow(unused_results)]
                #[allow(clippy::enum_variant_names)]
                #[allow(clippy::double_must_use)]
                #[allow(rustdoc::invalid_html_tags)]
                #[allow(dead_code)]
                #[path = "opentelemetry.proto.collector.profiles.v1development.rs"]
                pub mod v1development;
            }
        }

        #[path = ""]
        pub mod profiles {
            #[allow(rustdoc::invalid_html_tags)]
            #[allow(dead_code)]
            #[path = "opentelemetry.proto.profiles.v1development.rs"]
            pub mod v1development;
        }

        #[path = ""]
        pub mod logs {
            #[allow(rustdoc::invalid_html_tags)]
            #[allow(dead_code)]
            #[path = "opentelemetry.proto.logs.v1.rs"]
            pub mod v1;
        }

        #[path = ""]
        pub mod metrics {
            #[allow(rustdoc::invalid_html_tags)]
            #[allow(dead_code)]
            #[path = "opentelemetry.proto.metrics.v1.rs"]
            pub mod v1;
        }

        #[path = ""]
        pub mod trace {
            #[allow(rustdoc::invalid_html_tags)]
            #[allow(dead_code)]
            #[path = "opentelemetry.proto.trace.v1.rs"]
            pub mod v1;
        }

        #[path = ""]
        pub mod common {
            #[allow(clippy::enum_variant_names)]
            #[path = "opentelemetry.proto.common.v1.rs"]
            pub mod v1;
        }

        #[path = ""]
        pub mod resource {
            #[path = "opentelemetry.proto.resource.v1.rs"]
            pub mod v1;
        }
    }
}

/// Errors emitted by the OTLP receiver.
#[derive(thiserror::Error, Debug, Serialize, Diagnostic)]
#[non_exhaustive]
pub enum Error {
    /// An OTLP error occurred.
    #[error("The following OTLP error occurred: {error}")]
    OtlpError { error: String },
}

impl From<Error> for DiagnosticMessages {
    fn from(error: Error) -> Self {
        DiagnosticMessages::new(vec![DiagnosticMessage::new(error)])
    }
}

/// A received OTLP export, or the event that ends a run.
#[derive(Debug)]
pub enum OtlpRequest {
    Logs(ExportLogsServiceRequest),
    Metrics(ExportMetricsServiceRequest),
    Traces(ExportTraceServiceRequest),
    Profiles(ExportProfilesServiceRequest),

    Error(Error),
    Stop(StopSignal),
}

impl From<ExportLogsServiceRequest> for OtlpRequest {
    fn from(request: ExportLogsServiceRequest) -> Self {
        Self::Logs(request)
    }
}

impl From<ExportMetricsServiceRequest> for OtlpRequest {
    fn from(request: ExportMetricsServiceRequest) -> Self {
        Self::Metrics(request)
    }
}

impl From<ExportTraceServiceRequest> for OtlpRequest {
    fn from(request: ExportTraceServiceRequest) -> Self {
        Self::Traces(request)
    }
}

impl From<ExportProfilesServiceRequest> for OtlpRequest {
    fn from(request: ExportProfilesServiceRequest) -> Self {
        Self::Profiles(request)
    }
}

/// Why a run stopped.
#[derive(Debug)]
pub enum StopSignal {
    /// CTRL+C
    Sigint,
    /// SIGHUP
    Sighup,
    /// HTTP POST to /stop or /shutdown
    AdminStop,
    /// Inactivity timeout
    Inactivity,
}

impl Display for StopSignal {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            StopSignal::Sigint => f.write_str("SIGINT"),
            StopSignal::Sighup => f.write_str("SIGHUP"),
            StopSignal::AdminStop => f.write_str("ADMIN_STOP"),
            StopSignal::Inactivity => f.write_str("INACTIVITY"),
        }
    }
}

/// The ports of a listener. `0` picks a free port.
#[derive(Debug, Clone, Copy)]
pub struct ListenerPorts {
    /// The OTLP/gRPC port.
    pub grpc: u16,
    /// The OTLP/HTTP port.
    pub http: u16,
    /// The admin port.
    pub admin: u16,
}

/// A running listener.
pub struct OtlpListener {
    /// The exports, ending with the `Stop` or `Error` that ended the run.
    pub requests: SyncReceiver,
    /// The bound gRPC address. Shows the real port when `0` was requested.
    pub grpc_addr: SocketAddr,
    /// The bound OTLP/HTTP address. Shows the real port when `0` was requested.
    pub http_addr: SocketAddr,
    /// The bound admin address. Shows the real port when `0` was requested.
    pub admin_addr: SocketAddr,
    /// Publishes the outcome of the run and ends the listener.
    pub handle: ListenerHandle,
}

/// The checker's handle on the listener. It reports how the run ended and
/// waits for the listener thread.
pub struct ListenerHandle {
    state: Arc<AppState>,
    thread: Option<JoinHandle<()>>,
    addrs: [SocketAddr; 3],
}

impl ListenerHandle {
    /// Every bound address, with the real port when `0` was requested. Each
    /// one serves the full router, OTLP included.
    #[must_use]
    pub fn addrs(&self) -> &[SocketAddr] {
        &self.addrs
    }

    /// The run is over and the report went to stdout or a directory. A waiting
    /// `/stop` returns, the listeners stop, and this returns when the thread ends.
    pub fn finish(mut self) {
        self.state.request_shutdown();
        self.join();
    }

    /// The run is over and the report is served on `/report` until `/shutdown`
    /// or a signal ends the listener. Whether anyone reads it is up to the client.
    pub fn serve_report(mut self, report: Report) {
        self.state.stopped(report);
        self.join();
    }

    fn join(&mut self) {
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for ListenerHandle {
    /// A handle dropped without `finish` or `serve_report` still ends the listener.
    fn drop(&mut self) {
        self.state.request_shutdown();
        self.join();
    }
}

/// The blocking side of the export channel.
///
/// When it yields the `Stop` or `Error` that ends a run, it closes the channel.
/// Any export that arrives after that is refused at once instead of waiting in
/// a queue nobody reads.
pub struct SyncReceiver {
    receiver: mpsc::Receiver<OtlpRequest>,
}

impl Iterator for SyncReceiver {
    type Item = OtlpRequest;

    fn next(&mut self) -> Option<Self::Item> {
        let request = self.receiver.blocking_recv()?;
        if matches!(request, OtlpRequest::Stop(_) | OtlpRequest::Error(_)) {
            self.receiver.close();
        }
        Some(request)
    }
}

/// Starts the OTLP/gRPC services, the OTLP/HTTP endpoints and the admin API
/// and returns the exports as an iterator.
///
/// Every port binds to `address` and they must differ. Port `0` picks a free
/// port; read it from the addresses on [`OtlpListener`].
/// The sockets are bound before this returns, so exporters can connect at once.
/// An `inactivity_timeout` of zero never stops the run.
pub fn listen_otlp_requests(
    address: &str,
    ports: ListenerPorts,
    inactivity_timeout: Duration,
    max_message_size: ByteSizeLimit,
) -> Result<OtlpListener, Error> {
    let parse = |port: u16| -> Result<SocketAddr, Error> {
        format!("{address}:{port}")
            .parse()
            .map_err(|e: AddrParseError| otlp_error(e))
    };
    let named_ports = [
        ("OTLP gRPC", ports.grpc),
        ("OTLP HTTP", ports.http),
        ("admin", ports.admin),
    ];
    for (i, (name, port)) in named_ports.iter().enumerate() {
        if let Some((other, _)) = named_ports[..i].iter().find(|(_, p)| p == port && *p != 0) {
            return Err(otlp_error(format!(
                "the {other} port and the {name} port must differ; both are {port}"
            )));
        }
    }
    let grpc_addr = parse(ports.grpc)?;
    let http_addr = parse(ports.http)?;
    let admin_addr = parse(ports.admin)?;

    let (exports, requests) = mpsc::channel(CHANNEL_CAPACITY);
    let state = Arc::new(AppState::new(exports));
    let receiver = OtlpReceiver::new(state.clone(), max_message_size);
    let router = receiver
        .grpc_router()
        .merge(receiver.http_router())
        .merge(admin::router(state.clone()));

    let bind = |addr: SocketAddr| -> Result<std::net::TcpListener, Error> {
        let listener = std::net::TcpListener::bind(addr).map_err(otlp_error)?;
        listener.set_nonblocking(true).map_err(otlp_error)?;
        Ok(listener)
    };
    let grpc = bind(grpc_addr)?;
    let http = bind(http_addr)?;
    let admin = bind(admin_addr)?;
    let grpc_addr = grpc.local_addr().map_err(otlp_error)?;
    let http_addr = http.local_addr().map_err(otlp_error)?;
    let admin_addr = admin.local_addr().map_err(otlp_error)?;

    if max_message_size.as_bytes().is_none() {
        log_warn(format!(
            "OTLP message size limit is disabled (unlimited) on {address}; unbounded requests may consume large amounts of memory"
        ));
    }

    // Built here so a failure is an error, not a panic on the thread.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(otlp_error)?;
    let thread_state = state.clone();
    let thread = std::thread::Builder::new()
        .name("otlp-listener".to_owned())
        .spawn(move || {
            runtime.block_on(serve_all(
                [grpc, http],
                admin,
                router,
                thread_state,
                inactivity_timeout,
            ));
        })
        .map_err(otlp_error)?;

    Ok(OtlpListener {
        requests: SyncReceiver { receiver: requests },
        grpc_addr,
        http_addr,
        admin_addr,
        handle: ListenerHandle {
            state,
            thread: Some(thread),
            addrs: [grpc_addr, http_addr, admin_addr],
        },
    })
}

/// Serves the router on every listener until shutdown is requested.
///
/// The admin listener shuts down gracefully, so the `/shutdown` response
/// completes. There is no deadline: the client asked for the exit and owns
/// anything else it left in flight. The OTLP listeners just stop. After a
/// stop they have nothing to deliver, and SDKs keep idle connections
/// open, which a graceful shutdown would wait for.
async fn serve_all(
    otlp: [std::net::TcpListener; 2],
    admin: std::net::TcpListener,
    router: Router,
    state: Arc<AppState>,
    inactivity_timeout: Duration,
) {
    let listeners = otlp
        .into_iter()
        .map(TcpListener::from_std)
        .collect::<Result<Vec<_>, _>>()
        .and_then(|otlp| Ok((otlp, TcpListener::from_std(admin)?)));
    let (otlp, admin) = match listeners {
        Ok(listeners) => listeners,
        Err(e) => {
            report_error(&state, format!("The OTLP listener failed to start: {e}")).await;
            return;
        }
    };

    let mut tasks = JoinSet::new();
    spawn_stop_signal_handlers(state.clone(), &mut tasks);
    if !inactivity_timeout.is_zero() {
        spawn_inactivity_monitor(state.clone(), inactivity_timeout, &mut tasks);
    }

    let mut servers = JoinSet::new();
    for listener in otlp {
        let otlp_state = state.clone();
        let otlp_router = router.clone();
        let _ = servers.spawn(async move {
            // Stop accepting at once. Open connections end with the runtime.
            tokio::select! {
                result = axum::serve(listener, otlp_router).into_future() => result,
                _ = otlp_state.shutting_down() => Ok(()),
            }
        });
    }
    let admin_state = state.clone();
    let _ = servers.spawn(
        axum::serve(admin, router)
            .with_graceful_shutdown(async move { admin_state.shutting_down().await })
            .into_future(),
    );

    while let Some(result) = servers.join_next().await {
        if let Ok(Err(e)) = result {
            report_error(
                &state,
                format!("The OTLP listener encountered an error: {e}"),
            )
            .await;
        }
    }
    tasks.abort_all();
}

async fn report_error(state: &AppState, error: String) {
    let _ = state
        .exports
        .send(OtlpRequest::Error(Error::OtlpError { error }))
        .await;
}

/// A signal stops the run; once stopped, a signal ends the process.
async fn on_signal(state: &AppState, signal: StopSignal) -> bool {
    if state.is_receiving() {
        info!("{signal}: stopping the run");
        let _ = state.exports.send(OtlpRequest::Stop(signal)).await;
        true
    } else {
        info!("{signal}: exiting");
        state.request_shutdown();
        false
    }
}

fn spawn_stop_signal_handlers(state: Arc<AppState>, tasks: &mut JoinSet<()>) {
    let ctrl_c_state = state.clone();
    let _ = tasks.spawn(async move {
        loop {
            if let Err(e) = tokio::signal::ctrl_c().await {
                warn!("Failed to listen for CTRL+C: {e}");
                return;
            }
            if !on_signal(&ctrl_c_state, StopSignal::Sigint).await {
                return;
            }
        }
    });

    #[cfg(unix)]
    {
        let _ = tasks.spawn(async move {
            let mut sighup =
                match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup()) {
                    Ok(sighup) => sighup,
                    Err(e) => {
                        warn!("Failed to listen for SIGHUP: {e}");
                        return;
                    }
                };
            while sighup.recv().await.is_some() {
                if !on_signal(&state, StopSignal::Sighup).await {
                    return;
                }
            }
        });
    }
}

/// Stops the run after `timeout` without an export. It only stops receiving;
/// what happens next is up to the client.
fn spawn_inactivity_monitor(state: Arc<AppState>, timeout: Duration, tasks: &mut JoinSet<()>) {
    // Checking every second keeps the stop close to the timeout itself,
    // rather than up to a whole timeout late.
    let interval = timeout.min(Duration::from_secs(1));
    let _ = tasks.spawn(async move {
        loop {
            sleep(interval).await;
            match state.since_last_export() {
                // No longer receiving; nothing left to time out.
                None => return,
                Some(quiet) if quiet >= timeout => {
                    let _ = state
                        .exports
                        .send(OtlpRequest::Stop(StopSignal::Inactivity))
                        .await;
                    return;
                }
                Some(_) => {}
            }
        }
    });
}

fn otlp_error(error: impl ToString) -> Error {
    Error::OtlpError {
        error: error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::otlp::grpc_stubs::proto::collector::logs::v1::logs_service_client::LogsServiceClient;
    use crate::registry::otlp::grpc_stubs::proto::collector::metrics::v1::metrics_service_client::MetricsServiceClient;
    use crate::registry::otlp::grpc_stubs::proto::collector::trace::v1::trace_service_client::TraceServiceClient;
    use crate::registry::otlp::grpc_stubs::proto::collector::trace::v1::ExportTraceServiceResponse;
    use crate::registry::otlp::grpc_stubs::proto::common::v1::{any_value, AnyValue};
    use crate::registry::otlp::grpc_stubs::proto::logs::v1::{LogRecord, ResourceLogs, ScopeLogs};
    use axum::body::Bytes;
    use prost::Message;
    use std::thread;
    use std::time::Instant;
    use weaver_config::DEFAULT_MAX_OTLP_MESSAGE_BYTES;

    const EPHEMERAL: ListenerPorts = ListenerPorts {
        grpc: 0,
        http: 0,
        admin: 0,
    };

    /// Every port `0`: free ports, reported on the listener.
    fn listen_ephemeral(inactivity_timeout: Duration) -> OtlpListener {
        listen_ephemeral_with_limit(
            inactivity_timeout,
            ByteSizeLimit(Some(DEFAULT_MAX_OTLP_MESSAGE_BYTES)),
        )
    }

    fn listen_ephemeral_with_limit(
        inactivity_timeout: Duration,
        max_message_size: ByteSizeLimit,
    ) -> OtlpListener {
        listen_otlp_requests("127.0.0.1", EPHEMERAL, inactivity_timeout, max_message_size)
            .expect("listen")
    }

    fn client_runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("client runtime")
    }

    async fn export_all(endpoint: &str, metrics: usize, logs: usize, traces: usize) {
        let mut client = MetricsServiceClient::connect(endpoint.to_owned())
            .await
            .expect("connect metrics");
        for _ in 0..metrics {
            let _ = client
                .export(ExportMetricsServiceRequest::default())
                .await
                .expect("export metrics");
        }
        let mut client = LogsServiceClient::connect(endpoint.to_owned())
            .await
            .expect("connect logs");
        for _ in 0..logs {
            let _ = client
                .export(ExportLogsServiceRequest::default())
                .await
                .expect("export logs");
        }
        let mut client = TraceServiceClient::connect(endpoint.to_owned())
            .await
            .expect("connect traces");
        for _ in 0..traces {
            let _ = client
                .export(ExportTraceServiceRequest::default())
                .await
                .expect("export traces");
        }
    }

    /// Reads exports until the run stops and returns the stop signal.
    fn read_until_stop(requests: &mut SyncReceiver) -> StopSignal {
        for request in requests.by_ref() {
            if let OtlpRequest::Stop(signal) = request {
                return signal;
            }
        }
        panic!("the requests ended without a stop");
    }

    fn body_of(response: ureq::http::Response<ureq::Body>) -> String {
        response
            .into_body()
            .read_to_string()
            .expect("read the body")
    }

    #[test]
    fn an_ephemeral_port_is_reported_and_inactivity_stops_the_run() {
        let listener = listen_ephemeral(Duration::from_secs(1));
        assert_ne!(listener.grpc_addr.port(), 0, "the bound port is reported");
        let endpoint = format!("http://{}", listener.grpc_addr);

        client_runtime().block_on(export_all(&endpoint, 3, 4, 5));

        let (mut metrics, mut logs, mut traces) = (0, 0, 0);
        for request in listener.requests {
            match request {
                OtlpRequest::Metrics(_) => metrics += 1,
                OtlpRequest::Logs(_) => logs += 1,
                OtlpRequest::Traces(_) => traces += 1,
                OtlpRequest::Stop(StopSignal::Inactivity) => break,
                other => panic!("unexpected request: {other:?}"),
            }
        }
        assert_eq!((metrics, logs, traces), (3, 4, 5));
        listener.handle.finish();
    }

    /// POSTs `body` to an OTLP/HTTP path as binary protobuf.
    fn post_protobuf(
        addr: SocketAddr,
        path: &str,
        body: &[u8],
    ) -> Result<ureq::http::Response<ureq::Body>, ureq::Error> {
        ureq::post(format!("http://{addr}{path}"))
            .header("Content-Type", "application/x-protobuf")
            .send(body)
    }

    #[test]
    fn http_exports_reach_the_checker() {
        let listener = listen_ephemeral(Duration::from_secs(1));
        let addr = listener.http_addr;
        assert_ne!(addr.port(), 0, "the bound port is reported");

        let traces = ExportTraceServiceRequest {
            resource_spans: vec![Default::default(), Default::default()],
        };
        let response =
            post_protobuf(addr, "/v1/traces", &traces.encode_to_vec()).expect("POST /v1/traces");
        assert_eq!(response.status(), 200);
        assert_eq!(
            response
                .headers()
                .get("content-type")
                .expect("a content type"),
            "application/x-protobuf"
        );
        let body = response
            .into_body()
            .read_to_vec()
            .expect("read the response");
        let _ = ExportTraceServiceResponse::decode(body.as_slice()).expect("an export response");

        for (path, body) in [
            (
                "/v1/metrics",
                ExportMetricsServiceRequest::default().encode_to_vec(),
            ),
            (
                "/v1/logs",
                ExportLogsServiceRequest::default().encode_to_vec(),
            ),
            (
                "/v1development/profiles",
                ExportProfilesServiceRequest::default().encode_to_vec(),
            ),
        ] {
            let response = post_protobuf(addr, path, &body).expect("POST an export");
            assert_eq!(response.status(), 200, "{path}");
        }

        let mut received = Vec::new();
        for request in listener.requests {
            received.push(match request {
                OtlpRequest::Traces(traces) => format!("traces:{}", traces.resource_spans.len()),
                OtlpRequest::Metrics(_) => "metrics".to_owned(),
                OtlpRequest::Logs(_) => "logs".to_owned(),
                OtlpRequest::Profiles(_) => "profiles".to_owned(),
                OtlpRequest::Stop(StopSignal::Inactivity) => break,
                other => panic!("unexpected request: {other:?}"),
            });
        }
        assert_eq!(received, ["traces:2", "metrics", "logs", "profiles"]);
        listener.handle.finish();
    }

    #[test]
    fn http_exports_that_are_not_plain_protobuf_are_rejected() {
        let listener = listen_ephemeral(Duration::ZERO);
        let url = format!("http://{}/v1/traces", listener.http_addr);

        let json = ureq::post(&url)
            .header("Content-Type", "application/json")
            .send("{}")
            .expect_err("JSON is refused");
        assert!(matches!(json, ureq::Error::StatusCode(415)), "{json}");

        let deflate = ureq::post(&url)
            .header("Content-Type", "application/x-protobuf")
            .header("Content-Encoding", "deflate")
            .send(&[0x78_u8, 0x9c][..])
            .expect_err("unsupported encoding is refused");
        assert!(matches!(deflate, ureq::Error::StatusCode(415)), "{deflate}");

        let bad_gzip = ureq::post(&url)
            .header("Content-Type", "application/x-protobuf")
            .header("Content-Encoding", "gzip")
            .send(&[0x1f_u8, 0x8b][..])
            .expect_err("corrupt gzip is refused");
        assert!(
            matches!(bad_gzip, ureq::Error::StatusCode(400)),
            "{bad_gzip}"
        );

        let garbage = post_protobuf(listener.http_addr, "/v1/traces", &[0xff, 0xff, 0xff])
            .expect_err("an invalid body is refused");
        assert!(matches!(garbage, ureq::Error::StatusCode(400)), "{garbage}");

        listener.handle.finish();
    }

    #[test]
    fn http_exports_accept_gzip_protobuf() {
        use flate2::{write::GzEncoder, Compression};
        use std::io::Write;

        let mut listener = listen_ephemeral(Duration::from_secs(1));
        let url = format!("http://{}/v1/traces", listener.http_addr);

        let traces = ExportTraceServiceRequest {
            resource_spans: vec![Default::default()],
        };
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder
            .write_all(&traces.encode_to_vec())
            .expect("write gzip payload");
        let compressed = encoder.finish().expect("finish gzip payload");

        let response = ureq::post(&url)
            .header("Content-Type", "application/x-protobuf")
            .header("Content-Encoding", "gzip")
            .send(&compressed[..])
            .expect("POST gzip /v1/traces");
        assert_eq!(response.status(), 200);

        let first = listener.requests.next().expect("received traces");
        match first {
            OtlpRequest::Traces(req) => assert_eq!(req.resource_spans.len(), 1),
            other => panic!("unexpected request: {other:?}"),
        }
        listener.handle.finish();
    }

    #[test]
    fn http_exports_accept_concatenated_gzip_members() {
        use flate2::{write::GzEncoder, Compression};
        use std::io::Write;

        let mut listener = listen_ephemeral(Duration::from_secs(1));
        let url = format!("http://{}/v1/traces", listener.http_addr);

        let traces = ExportTraceServiceRequest {
            resource_spans: vec![Default::default()],
        };
        let encoded = traces.encode_to_vec();

        let mut compressed = Vec::new();
        for _ in 0..2 {
            let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
            encoder.write_all(&encoded).expect("write gzip member");
            compressed.extend_from_slice(&encoder.finish().expect("finish gzip member"));
        }

        let response = ureq::post(&url)
            .header("Content-Type", "application/x-protobuf")
            .header("Content-Encoding", "gzip")
            .send(&compressed[..])
            .expect("POST concatenated gzip /v1/traces");
        assert_eq!(response.status(), 200);

        let first = listener.requests.next().expect("received traces");
        match first {
            OtlpRequest::Traces(req) => assert_eq!(req.resource_spans.len(), 2),
            other => panic!("unexpected request: {other:?}"),
        }
        listener.handle.finish();
    }

    #[test]
    fn grpc_exports_accept_gzip_and_respect_size_limit() {
        use tonic::codec::CompressionEncoding;

        let mut listener =
            listen_ephemeral_with_limit(Duration::from_secs(1), ByteSizeLimit(Some(64 * 1024)));
        let endpoint = format!("http://{}", listener.grpc_addr);
        client_runtime().block_on(async {
            let mut client = LogsServiceClient::connect(endpoint)
                .await
                .expect("connect logs")
                .send_compressed(CompressionEncoding::Gzip);
            let _ = client
                .export(make_logs_request(1024))
                .await
                .expect("gzip gRPC export within limit should succeed");
            let err = client
                .export(make_logs_request(65 * 1024))
                .await
                .expect_err("oversized gzip gRPC export must be rejected");
            assert_eq!(err.code(), tonic::Code::ResourceExhausted, "{err}");
        });
        match listener.requests.next().expect("received gzip gRPC logs") {
            OtlpRequest::Logs(req) => assert_eq!(req.resource_logs.len(), 1),
            other => panic!("unexpected request: {other:?}"),
        }
        listener.handle.finish();
    }

    #[test]
    fn http_gzip_respects_message_size_limit() {
        use flate2::{write::GzEncoder, Compression};
        use std::io::Write;

        let above_default =
            make_logs_request(DEFAULT_MAX_OTLP_MESSAGE_BYTES as usize + 1024).encode_to_vec();
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder
            .write_all(&above_default)
            .expect("write gzip payload");
        let compressed = encoder.finish().expect("finish gzip payload");

        let listener = listen_ephemeral(Duration::ZERO);
        let err = ureq::post(&format!("http://{}/v1/logs", listener.http_addr))
            .header("Content-Type", "application/x-protobuf")
            .header("Content-Encoding", "gzip")
            .send(&compressed[..])
            .expect_err("oversized decompressed body is refused");
        assert!(matches!(err, ureq::Error::StatusCode(413)), "{err}");
        listener.handle.finish();
    }

    #[test]
    fn an_http_export_after_the_stop_is_refused() {
        let listener = listen_ephemeral(Duration::from_millis(200));
        let OtlpListener {
            mut requests,
            http_addr,
            handle,
            ..
        } = listener;

        // Reading the stop closes the channel.
        assert!(matches!(
            read_until_stop(&mut requests),
            StopSignal::Inactivity
        ));

        let refused = post_protobuf(
            http_addr,
            "/v1/logs",
            &ExportLogsServiceRequest::default().encode_to_vec(),
        )
        .expect_err("the export is refused");
        assert!(matches!(refused, ureq::Error::StatusCode(503)), "{refused}");

        handle.finish();
    }

    #[test]
    fn equal_ports_are_rejected() {
        for ports in [
            ListenerPorts {
                grpc: 4317,
                http: 0,
                admin: 4317,
            },
            ListenerPorts {
                grpc: 4317,
                http: 4317,
                admin: 0,
            },
            ListenerPorts {
                grpc: 0,
                http: 4318,
                admin: 4318,
            },
        ] {
            let error = listen_otlp_requests(
                "127.0.0.1",
                ports,
                Duration::ZERO,
                ByteSizeLimit(Some(DEFAULT_MAX_OTLP_MESSAGE_BYTES)),
            )
            .err()
            .expect("equal ports are refused");
            assert!(error.to_string().contains("must differ"), "{error}");
        }
    }

    #[test]
    fn health_answers_on_the_admin_port() {
        let listener = listen_ephemeral(Duration::ZERO);
        assert_ne!(listener.grpc_addr.port(), 0);
        assert_ne!(listener.admin_addr.port(), 0);
        assert_ne!(listener.grpc_addr, listener.admin_addr);

        let response = ureq::get(format!("http://{}/health", listener.admin_addr))
            .call()
            .expect("GET /health");
        assert_eq!(response.status(), 200);
        assert_eq!(body_of(response), r#"{"status":"ready"}"#);

        // The gRPC port serves the same router, so it answers too.
        let response = ureq::get(format!("http://{}/health", listener.grpc_addr))
            .call()
            .expect("GET /health on the gRPC port");
        assert_eq!(response.status(), 200);

        listener.handle.finish();
    }

    #[test]
    fn stop_returns_once_the_run_is_over() {
        let listener = listen_ephemeral(Duration::ZERO);
        let OtlpListener {
            mut requests,
            admin_addr,
            handle,
            ..
        } = listener;

        let stop = thread::spawn(move || {
            ureq::post(format!("http://{admin_addr}/stop"))
                .send_empty()
                .expect("POST /stop")
        });

        assert!(matches!(
            read_until_stop(&mut requests),
            StopSignal::AdminStop
        ));
        // /stop is still waiting: the outcome is not published yet.
        assert!(!stop.is_finished());
        handle.finish();

        let response = stop.join().expect("stop thread");
        assert_eq!(response.status(), 200);
        assert_eq!(body_of(response), r#"{"state":"stopped","report":false}"#);
    }

    #[test]
    fn the_report_is_served_until_shutdown() {
        // A failed assertion on the client thread must not hang the test, so
        // inactivity ends the server if the client never asks for shutdown.
        let listener = listen_ephemeral(Duration::from_secs(10));
        let OtlpListener {
            mut requests,
            admin_addr,
            handle,
            ..
        } = listener;
        let base = format!("http://{admin_addr}");

        let before_stop = ureq::get(format!("{base}/report"))
            .call()
            .expect_err("no report while receiving");
        assert!(matches!(before_stop, ureq::Error::StatusCode(409)));

        let client = thread::spawn(move || {
            let stop = ureq::post(format!("{base}/stop"))
                .send_empty()
                .expect("POST /stop");
            assert_eq!(body_of(stop), r#"{"state":"stopped","report":true}"#);

            let report = ureq::get(format!("{base}/report"))
                .call()
                .expect("GET /report");
            assert_eq!(
                report.headers().get("content-type").map(|v| v.as_bytes()),
                Some(b"text/plain".as_slice())
            );
            assert_eq!(body_of(report), "the report");

            // Reading it twice is fine; nothing is consumed.
            let again = ureq::get(format!("{base}/report"))
                .call()
                .expect("GET /report again");
            assert_eq!(body_of(again), "the report");

            let shutdown = ureq::post(format!("{base}/shutdown"))
                .send_empty()
                .expect("POST /shutdown");
            assert_eq!(body_of(shutdown), r#"{"state":"shutting_down"}"#);
        });

        assert!(matches!(
            read_until_stop(&mut requests),
            StopSignal::AdminStop
        ));
        handle.serve_report(Report {
            content_type: "text/plain".to_owned(),
            body: Bytes::from_static(b"the report"),
        });
        client.join().expect("client thread");
    }

    #[test]
    fn a_report_after_an_inactivity_stop_waits_for_shutdown() {
        let timeout = Duration::from_millis(300);
        let listener = listen_ephemeral(timeout);
        let OtlpListener {
            mut requests,
            admin_addr,
            handle,
            ..
        } = listener;

        assert!(matches!(
            read_until_stop(&mut requests),
            StopSignal::Inactivity
        ));

        // Well past another inactivity period, the report is still there:
        // inactivity never ends a stopped run. Only the client does.
        let client = thread::spawn(move || {
            thread::sleep(timeout * 3);
            let base = format!("http://{admin_addr}");
            let report = ureq::get(format!("{base}/report"))
                .call()
                .expect("GET /report");
            assert_eq!(body_of(report), "still here");
            let _ = ureq::post(format!("{base}/shutdown"))
                .send_empty()
                .expect("POST /shutdown");
        });

        handle.serve_report(Report {
            content_type: "text/plain".to_owned(),
            body: Bytes::from_static(b"still here"),
        });
        client.join().expect("client thread");
    }

    #[test]
    fn an_export_after_the_stop_is_refused() {
        let listener = listen_ephemeral(Duration::from_millis(200));
        let OtlpListener {
            mut requests,
            grpc_addr,
            handle,
            ..
        } = listener;

        // Reading the stop closes the channel.
        assert!(matches!(
            read_until_stop(&mut requests),
            StopSignal::Inactivity
        ));

        let status = client_runtime().block_on(async {
            let mut client = LogsServiceClient::connect(format!("http://{grpc_addr}"))
                .await
                .expect("connect logs");
            client
                .export(ExportLogsServiceRequest::default())
                .await
                .expect_err("the export is refused")
        });
        assert_eq!(status.code(), tonic::Code::Unavailable);

        // The refused export holds nothing open, so this returns at once.
        let started = Instant::now();
        handle.finish();
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn an_idle_grpc_client_does_not_delay_the_exit() {
        let listener = listen_ephemeral(Duration::ZERO);
        let OtlpListener {
            mut requests,
            grpc_addr,
            handle,
            ..
        } = listener;

        // An SDK keeps its HTTP/2 connection open after exporting. Hold one
        // across the shutdown and make sure the exit does not wait for it.
        let runtime = client_runtime();
        let mut client = runtime.block_on(async {
            let mut client = LogsServiceClient::connect(format!("http://{grpc_addr}"))
                .await
                .expect("connect logs");
            let _ = client
                .export(ExportLogsServiceRequest::default())
                .await
                .expect("export logs");
            client
        });
        assert!(matches!(requests.next(), Some(OtlpRequest::Logs(_))));

        let started = Instant::now();
        handle.finish();
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "finish took {:?} with an idle gRPC client connected",
            started.elapsed()
        );

        // The connection is gone from the client's point of view too.
        let refused = runtime.block_on(client.export(ExportLogsServiceRequest::default()));
        assert!(refused.is_err());
    }

    #[test]
    fn shutdown_while_receiving_stops_the_run_first() {
        let listener = listen_ephemeral(Duration::ZERO);
        let OtlpListener {
            mut requests,
            admin_addr,
            handle,
            ..
        } = listener;

        let response = ureq::post(format!("http://{admin_addr}/shutdown"))
            .send_empty()
            .expect("POST /shutdown");
        assert_eq!(response.status(), 200);

        assert!(matches!(
            read_until_stop(&mut requests),
            StopSignal::AdminStop
        ));
        // The report is published to a listener that is already ending. That is
        // the client's choice; nothing else is done with it.
        handle.serve_report(Report {
            content_type: "text/plain".to_owned(),
            body: Bytes::from_static(b"too late"),
        });
    }

    fn make_logs_request(payload_bytes: usize) -> ExportLogsServiceRequest {
        ExportLogsServiceRequest {
            resource_logs: vec![ResourceLogs {
                scope_logs: vec![ScopeLogs {
                    log_records: vec![LogRecord {
                        body: Some(AnyValue {
                            value: Some(any_value::Value::StringValue("x".repeat(payload_bytes))),
                        }),
                        ..Default::default()
                    }],
                    ..Default::default()
                }],
                ..Default::default()
            }],
        }
    }

    #[test]
    fn grpc_message_size_respects_default_custom_and_unlimited() {
        let default_bytes = DEFAULT_MAX_OTLP_MESSAGE_BYTES as usize;

        // Default limit (4 MiB): >4 MiB is rejected with OutOfRange.
        let default_listener = listen_ephemeral(Duration::ZERO);
        let default_endpoint = format!("http://{}", default_listener.grpc_addr);
        let default_status = client_runtime().block_on(async {
            let mut client = LogsServiceClient::connect(default_endpoint)
                .await
                .expect("connect logs");
            client
                .export(make_logs_request(default_bytes + 1024))
                .await
                .expect_err("oversized gRPC export must be rejected")
        });
        assert_eq!(
            default_status.code(),
            tonic::Code::OutOfRange,
            "{default_status}"
        );
        default_listener.handle.finish();

        // Custom limit (64 KiB): 1 KiB succeeds, 65 KiB is rejected with OutOfRange.
        let custom_listener =
            listen_ephemeral_with_limit(Duration::ZERO, ByteSizeLimit(Some(64 * 1024)));
        let custom_endpoint = format!("http://{}", custom_listener.grpc_addr);
        client_runtime().block_on(async {
            let mut client = LogsServiceClient::connect(custom_endpoint)
                .await
                .expect("connect logs");
            let _ = client
                .export(make_logs_request(1024))
                .await
                .expect("payload within custom limit should succeed");
            let err = client
                .export(make_logs_request(65 * 1024))
                .await
                .expect_err("payload above custom limit must be rejected");
            assert_eq!(err.code(), tonic::Code::OutOfRange, "{err}");
        });
        custom_listener.handle.finish();

        // Unlimited (`None`): >4 MiB succeeds.
        let unlimited_listener = listen_ephemeral_with_limit(Duration::ZERO, ByteSizeLimit(None));
        let unlimited_endpoint = format!("http://{}", unlimited_listener.grpc_addr);
        client_runtime().block_on(async {
            let mut client = LogsServiceClient::connect(unlimited_endpoint)
                .await
                .expect("connect logs");
            let _ = client
                .export(make_logs_request(default_bytes + 1024))
                .await
                .expect("unlimited listener must accept payloads above 4 MiB");
        });
        unlimited_listener.handle.finish();
    }

    #[test]
    fn http_message_size_respects_default_custom_and_unlimited() {
        let default_bytes = DEFAULT_MAX_OTLP_MESSAGE_BYTES as usize;
        let above_default = make_logs_request(default_bytes + 1024).encode_to_vec();

        // Default limit (4 MiB): >4 MiB is rejected with 413 Payload Too Large.
        let default_listener = listen_ephemeral(Duration::ZERO);
        let err = post_protobuf(default_listener.http_addr, "/v1/logs", &above_default)
            .expect_err("oversized HTTP export must be rejected");
        assert!(matches!(err, ureq::Error::StatusCode(413)), "{err}");
        default_listener.handle.finish();

        // Custom limit (8 MiB): >4 MiB succeeds with 200 OK.
        let mut custom_listener =
            listen_ephemeral_with_limit(Duration::ZERO, ByteSizeLimit(Some(8 * 1024 * 1024)));
        let custom_resp = post_protobuf(custom_listener.http_addr, "/v1/logs", &above_default)
            .expect("HTTP export within custom 8 MiB limit should succeed");
        assert_eq!(custom_resp.status(), 200);
        assert!(matches!(
            custom_listener.requests.next(),
            Some(OtlpRequest::Logs(_))
        ));
        custom_listener.handle.finish();

        // Unlimited (`None`): >20 MiB succeeds with 200 OK, confirming DefaultBodyLimit::disable().
        let above_20mib = make_logs_request(21 * 1024 * 1024).encode_to_vec();
        let mut unlimited_listener =
            listen_ephemeral_with_limit(Duration::ZERO, ByteSizeLimit(None));
        let unlimited_resp = post_protobuf(unlimited_listener.http_addr, "/v1/logs", &above_20mib)
            .expect("unlimited HTTP listener must accept payloads above 20 MiB");
        assert_eq!(unlimited_resp.status(), 200);
        assert!(matches!(
            unlimited_listener.requests.next(),
            Some(OtlpRequest::Logs(_))
        ));
        unlimited_listener.handle.finish();
    }
}
