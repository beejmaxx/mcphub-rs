//! The first vertical gateway slice: one stdio upstream, one HTTP route.

use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    future::Future,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, anyhow, bail};
use axum::{BoxError, Router, error_handling::HandleErrorLayer, http::StatusCode};
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    service::TowerToHyperService,
};
use rmcp::{
    ClientCacheConfig, ClientLifecycleMode, ClientServiceExt, ErrorData, Peer, RoleClient,
    RoleServer, ServerHandler,
    model::{
        CacheScope, CallToolRequest, CallToolRequestParams, CallToolResponse, CallToolResult,
        ClientCapabilities, ClientInfo, ClientRequest, Implementation, JsonObject, ListToolsResult,
        PaginatedRequestParams, ProtocolVersion, ServerCapabilities, ServerInfo, ServerResult,
        Tool,
    },
    service::{PeerRequestOptions, RequestContext, RequestHandle, RunningService},
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use tokio::{
    net::TcpListener,
    process::Command,
    sync::Semaphore,
    task::JoinSet,
    time::{Instant, sleep_until, timeout, timeout_at},
};
use tokio_util::{sync::CancellationToken, task::AbortOnDropHandle};
use tower::ServiceBuilder;

use crate::{
    PROTOCOL_VERSION,
    stdio::{BoundedChildTransport, OwnedChild},
};

pub const MCP_PATH: &str = "/mcp/s/fixture";
pub const MAX_REQUEST_BODY_BYTES: usize = 1024 * 1024;
pub const UPSTREAM_CALL_TIMEOUT: Duration = Duration::from_secs(3);
pub const MAX_CONCURRENT_CALLS: usize = 16;
const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const HTTP_DRAIN_TIMEOUT: Duration = Duration::from_secs(2);
const HTTP_HEADER_READ_TIMEOUT: Duration = Duration::from_secs(5);
const HTTP_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const HTTP_CONNECTION_MAX_AGE: Duration = Duration::from_secs(60);
const SERVICE_DRAIN_TIMEOUT: Duration = Duration::from_secs(2);
const SUPERVISOR_TIMEOUT: Duration = Duration::from_secs(10);
const CANCEL_FLUSH_TIMEOUT: Duration = Duration::from_millis(500);
const MAX_UPSTREAM_FRAME_BYTES: usize = 4 * 1024 * 1024;
const MAX_CAPTURED_STDERR_BYTES: u64 = 64 * 1024;
const MAX_HTTP_CONNECTIONS: usize = 64;
const MAX_CONCURRENT_HTTP_REQUESTS: usize = 32;
const MAX_HTTP_HEADERS: usize = 64;
const MAX_CATALOG_PAGES: usize = 32;
const MAX_CATALOG_TOOLS: usize = 1024;
const MAX_CATALOG_BYTES: usize = 2 * 1024 * 1024;

/// A shell-free command specification for the supervised fixture process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamCommand {
    program: PathBuf,
    args: Vec<String>,
}

impl UpstreamCommand {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
        }
    }

    #[must_use]
    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    fn command(&self) -> anyhow::Result<Command> {
        let program = std::fs::canonicalize(&self.program).with_context(|| {
            format!(
                "resolve upstream executable {}",
                self.display_program().display()
            )
        })?;
        let working_directory = program
            .parent()
            .context("upstream executable has no parent directory")?;
        let mut command = Command::new(&program);
        command
            .args(&self.args)
            .env_clear()
            .current_dir(working_directory)
            .kill_on_drop(true);
        Ok(command)
    }

    fn display_program(&self) -> &Path {
        &self.program
    }
}

#[derive(Clone)]
struct GatewayHandler {
    upstream: Peer<RoleClient>,
    catalog: Arc<Catalog>,
    call_slots: Arc<Semaphore>,
    upstream_shutdown: CancellationToken,
}

struct Catalog {
    tools: Arc<[Tool]>,
    output_validators: HashMap<String, jsonschema::Validator>,
}

impl Catalog {
    fn validate_tool_result(
        &self,
        tool_name: &str,
        result: &CallToolResult,
    ) -> Result<(), ErrorData> {
        let Some(validator) = self.output_validators.get(tool_name) else {
            return Ok(());
        };
        let Some(structured_content) = result.structured_content.as_ref() else {
            return Err(infrastructure_error(
                "upstream result omitted required structured content",
            ));
        };
        if !validator.is_valid(structured_content) {
            return Err(infrastructure_error(
                "upstream result violated the advertised output schema",
            ));
        }
        Ok(())
    }
}

impl std::fmt::Debug for GatewayHandler {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GatewayHandler")
            .field("tool_count", &self.catalog.tools.len())
            .field("available_call_slots", &self.call_slots.available_permits())
            .finish_non_exhaustive()
    }
}

impl ServerHandler for GatewayHandler {
    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        Cow::Borrowed(&[PROTOCOL_VERSION])
    }

    fn get_info(&self) -> ServerInfo {
        ServerInfo::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("mcphub-rs", env!("CARGO_PKG_VERSION")))
            .with_protocol_version(PROTOCOL_VERSION)
            .with_instructions("Development-only, single-upstream mcphub-rs proof of concept")
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.catalog
            .tools
            .iter()
            .find(|tool| tool.name == name)
            .cloned()
    }

    async fn list_tools(
        &self,
        request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        if request.is_some_and(|request| request.cursor.is_some()) {
            return Err(ErrorData::invalid_params(
                "this catalog does not issue pagination cursors",
                None,
            ));
        }
        Ok(ListToolsResult::with_all_items(self.catalog.tools.to_vec())
            .with_ttl_ms(0)
            .with_cache_scope(CacheScope::Private))
    }

    async fn call_tool(
        &self,
        mut request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let tool_name = request.name.to_string();
        if self.get_tool(&tool_name).is_none() {
            return Err(ErrorData::invalid_params("unknown tool", None));
        }

        if request.input_responses.is_some() || request.request_state.is_some() {
            return Err(ErrorData::invalid_params(
                "multi-round tool continuations are not supported",
                None,
            ));
        }

        let slots = Arc::clone(&self.call_slots);
        let _permit = slots
            .try_acquire_owned()
            .map_err(|_| infrastructure_error("upstream concurrency limit reached"))?;
        if context.ct.is_cancelled() {
            return Err(infrastructure_error("downstream request was cancelled"));
        }
        let deadline = Instant::now() + UPSTREAM_CALL_TIMEOUT;

        // The gateway is the upstream principal. Never forward downstream
        // identity or capability metadata into the upstream connection.
        request.meta = None;
        let upstream_request = ClientRequest::CallToolRequest(CallToolRequest::new(request));
        let remaining = deadline.saturating_duration_since(Instant::now());
        let options = PeerRequestOptions::with_timeout(remaining);
        let mut handle = tokio::select! {
            result = self.upstream.send_cancellable_request(upstream_request, options) => {
                result.map_err(|_| infrastructure_error("upstream tool call failed"))?
            }
            () = context.ct.cancelled() => {
                // The send may already have reached the transport without
                // yielding a request handle. Tear down the ambiguous upstream
                // rather than allow work to escape cancellation.
                self.upstream_shutdown.cancel();
                return Err(infrastructure_error("downstream request was cancelled"));
            }
            () = sleep_until(deadline) => {
                self.upstream_shutdown.cancel();
                return Err(infrastructure_error("upstream tool call timed out"));
            }
        };

        let result = tokio::select! {
            response = &mut handle.rx => {
                response
                    .map_err(|_| infrastructure_error("upstream connection closed"))?
                    .map_err(|_| infrastructure_error("upstream tool call failed"))?
            }
            () = context.ct.cancelled() => {
                self.cancel_request(handle, "downstream request cancelled").await;
                return Err(infrastructure_error("downstream request was cancelled"));
            }
            () = sleep_until(deadline) => {
                self.cancel_request(handle, "gateway request deadline exceeded").await;
                return Err(infrastructure_error("upstream tool call timed out"));
            }
        };

        match result {
            ServerResult::CallToolResult(result) => {
                self.catalog.validate_tool_result(&tool_name, &result)?;
                Ok(result.into())
            }
            ServerResult::InputRequiredResult(_) => Err(infrastructure_error(
                "upstream requested an unsupported multi-round interaction",
            )),
            ServerResult::CreateTaskResult(_) => Err(infrastructure_error(
                "upstream returned an unsupported task response",
            )),
            _ => Err(infrastructure_error(
                "upstream returned an unexpected response",
            )),
        }
    }
}

impl GatewayHandler {
    async fn cancel_request(&self, handle: RequestHandle<RoleClient>, reason: &'static str) {
        flush_cancellation_or_stop(
            handle.cancel(Some(reason.to_owned())),
            &self.upstream_shutdown,
            CANCEL_FLUSH_TIMEOUT,
        )
        .await;
    }
}

async fn flush_cancellation_or_stop<F, E>(
    cancellation: F,
    upstream_shutdown: &CancellationToken,
    hard_deadline: Duration,
) where
    F: Future<Output = Result<(), E>>,
    E: std::fmt::Display,
{
    match timeout(hard_deadline, cancellation).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            tracing::warn!(error_class = %error, "upstream cancellation failed; stopping upstream");
            upstream_shutdown.cancel();
        }
        Err(_) => {
            tracing::warn!("upstream cancellation flush timed out; stopping upstream");
            upstream_shutdown.cancel();
        }
    }
}

fn infrastructure_error(message: &'static str) -> ErrorData {
    ErrorData::internal_error(message, None)
}

struct ConnectedUpstream {
    service: RunningService<RoleClient, ClientInfo>,
    child: OwnedChild,
    catalog: Arc<Catalog>,
}

enum GatewayExit {
    Requested,
    Http(std::io::Result<()>),
    Upstream(Result<anyhow::Result<()>, tokio::task::JoinError>),
}

async fn connect_upstream(
    command: &UpstreamCommand,
    shutdown: &CancellationToken,
) -> anyhow::Result<ConnectedUpstream> {
    let mut process = command.command()?;
    let (transport, child) = BoundedChildTransport::spawn(
        &mut process,
        MAX_UPSTREAM_FRAME_BYTES,
        MAX_CAPTURED_STDERR_BYTES,
    )
    .with_context(|| {
        format!(
            "spawn stdio fixture {}",
            command.display_program().display()
        )
    })?;

    let client_info = ClientInfo::new(
        ClientCapabilities::default(),
        Implementation::new("mcphub-rs-upstream-client", env!("CARGO_PKG_VERSION")),
    )
    .with_protocol_version(PROTOCOL_VERSION);
    let deadline = Instant::now() + STARTUP_TIMEOUT;

    let discovery = client_info.serve_with_lifecycle(
        transport,
        ClientLifecycleMode::Discover {
            preferred_versions: vec![PROTOCOL_VERSION],
        },
    );
    let service = match tokio::select! {
        result = timeout_at(deadline, discovery) => match result {
            Ok(Ok(service)) => Ok(service),
            Ok(Err(_)) => Err(anyhow!("upstream MCP discovery failed")),
            Err(_) => Err(anyhow!("upstream discovery timed out")),
        },
        () = shutdown.cancelled() => Err(anyhow!("shutdown requested during upstream discovery")),
    } {
        Ok(service) => service,
        Err(error) => {
            if let Err(cleanup_error) = child.shutdown().await {
                return Err(error).context(format!(
                    "upstream cleanup after discovery failure also failed: {cleanup_error:#}"
                ));
            }
            return Err(error);
        }
    };

    service
        .set_response_cache_config(ClientCacheConfig::disabled())
        .await;

    let catalog = match read_catalog(&service, shutdown, deadline).await {
        Ok(catalog) => catalog,
        Err(error) => {
            if let Err(cleanup_error) = stop_service_and_child(service, child).await {
                return Err(error).context(format!(
                    "upstream cleanup after catalog failure also failed: {cleanup_error:#}"
                ));
            }
            return Err(error);
        }
    };

    Ok(ConnectedUpstream {
        service,
        child,
        catalog,
    })
}

async fn read_catalog(
    service: &RunningService<RoleClient, ClientInfo>,
    shutdown: &CancellationToken,
    deadline: Instant,
) -> anyhow::Result<Arc<Catalog>> {
    let mut tools = Vec::new();
    let mut cursor = None;
    let mut seen_cursors = HashSet::new();
    let mut encoded_bytes = 0_usize;

    for _ in 0..MAX_CATALOG_PAGES {
        let params = cursor
            .take()
            .map(|cursor| PaginatedRequestParams::default().with_cursor(Some(cursor)));
        let page = tokio::select! {
            result = timeout_at(deadline, service.list_tools(params)) => match result {
                Ok(Ok(page)) => page,
                Ok(Err(_)) => return Err(anyhow!("upstream catalog request failed")),
                Err(_) => return Err(anyhow!("upstream catalog discovery timed out")),
            },
            () = shutdown.cancelled() => bail!("shutdown requested during upstream catalog discovery"),
        };

        for tool in &page.tools {
            encoded_bytes = encoded_bytes
                .checked_add(serde_json::to_vec(tool)?.len())
                .context("upstream catalog size overflow")?;
            if encoded_bytes > MAX_CATALOG_BYTES {
                bail!("upstream catalog exceeds {MAX_CATALOG_BYTES} encoded bytes");
            }
        }
        tools.extend(page.tools);
        if tools.len() > MAX_CATALOG_TOOLS {
            bail!("upstream catalog exceeds {MAX_CATALOG_TOOLS} tools");
        }

        let Some(next_cursor) = page.next_cursor else {
            tools.sort_unstable_by(|left, right| left.name.cmp(&right.name));
            let mut names = HashSet::with_capacity(tools.len());
            if tools.iter().any(|tool| !names.insert(tool.name.as_ref())) {
                bail!("fixture published a duplicate tool name");
            }
            return build_catalog(tools);
        };
        if !seen_cursors.insert(next_cursor.clone()) {
            bail!("upstream repeated a catalog cursor");
        }
        cursor = Some(next_cursor);
    }

    bail!("upstream catalog exceeds {MAX_CATALOG_PAGES} pages")
}

fn build_catalog(tools: Vec<Tool>) -> anyhow::Result<Arc<Catalog>> {
    let mut output_validators = HashMap::new();
    for tool in &tools {
        validate_param_header_annotations(&tool.input_schema).map_err(|reason| {
            anyhow!(
                "tool `{}` has invalid x-mcp-header annotations: {reason}",
                tool.name
            )
        })?;
        if let Some(schema) = &tool.output_schema {
            let schema = serde_json::Value::Object(schema.as_ref().clone());
            let validator = jsonschema::draft202012::new(&schema)
                .with_context(|| format!("compile output schema for tool `{}`", tool.name))?;
            output_validators.insert(tool.name.to_string(), validator);
        }
    }
    Ok(Arc::new(Catalog {
        tools: tools.into(),
        output_validators,
    }))
}

fn validate_param_header_annotations(input_schema: &JsonObject) -> Result<(), String> {
    let Some(serde_json::Value::Object(properties)) = input_schema.get("properties") else {
        return Ok(());
    };
    let mut seen = HashSet::new();
    for (property, schema) in properties {
        reject_nested_header_annotations(schema, property)?;
        let Some(raw_header) = schema.get("x-mcp-header") else {
            continue;
        };
        let serde_json::Value::String(header) = raw_header else {
            return Err(format!(
                "property `{property}`: x-mcp-header must be a string"
            ));
        };
        if header.is_empty() {
            return Err(format!(
                "property `{property}`: x-mcp-header must not be empty"
            ));
        }
        if !header.chars().all(is_http_token_character) {
            return Err(format!(
                "property `{property}`: x-mcp-header `{header}` is not a valid HTTP token"
            ));
        }
        if !seen.insert(header.to_ascii_lowercase()) {
            return Err(format!(
                "property `{property}`: duplicate x-mcp-header `{header}`"
            ));
        }
        if !matches!(
            schema.get("type").and_then(serde_json::Value::as_str),
            Some("string" | "integer" | "boolean")
        ) {
            return Err(format!(
                "property `{property}`: x-mcp-header requires a string, integer, or boolean type"
            ));
        }
    }
    Ok(())
}

fn reject_nested_header_annotations(schema: &serde_json::Value, path: &str) -> Result<(), String> {
    let Some(serde_json::Value::Object(properties)) = schema.get("properties") else {
        return Ok(());
    };
    for (property, nested_schema) in properties {
        let nested_path = format!("{path}.{property}");
        if nested_schema.get("x-mcp-header").is_some() {
            return Err(format!(
                "property `{nested_path}`: nested x-mcp-header is not supported"
            ));
        }
        reject_nested_header_annotations(nested_schema, &nested_path)?;
    }
    Ok(())
}

fn is_http_token_character(character: char) -> bool {
    character.is_ascii_alphanumeric()
        || matches!(
            character,
            '!' | '#'
                | '$'
                | '%'
                | '&'
                | '\''
                | '*'
                | '+'
                | '-'
                | '.'
                | '^'
                | '_'
                | '`'
                | '|'
                | '~'
        )
}

async fn stop_service_and_child(
    service: RunningService<RoleClient, ClientInfo>,
    child: OwnedChild,
) -> anyhow::Result<()> {
    service.cancellation_token().cancel();
    let mut waiting = Box::pin(service.waiting());
    if let Ok(result) = timeout(SERVICE_DRAIN_TIMEOUT, &mut waiting).await {
        result.context("join upstream MCP service during startup cleanup")?;
        child
            .shutdown()
            .await
            .context("reap upstream child during startup cleanup")?;
    } else {
        child
            .shutdown()
            .await
            .context("force-stop upstream child during startup cleanup")?;
        timeout(SERVICE_DRAIN_TIMEOUT, &mut waiting)
            .await
            .context("upstream MCP service missed startup cleanup deadline")?
            .context("join upstream MCP service after forced startup cleanup")?;
    }
    Ok(())
}

fn supervise_upstream(
    service: RunningService<RoleClient, ClientInfo>,
    child: OwnedChild,
    shutdown: CancellationToken,
) -> AbortOnDropHandle<anyhow::Result<()>> {
    AbortOnDropHandle::new(tokio::spawn(async move {
        let cancellation = service.cancellation_token();
        let mut waiting = Box::pin(service.waiting());

        tokio::select! {
            result = &mut waiting => {
                let reason = result.context("join upstream MCP service")?;
                child.shutdown().await.context("reap stopped upstream child")?;
                bail!("upstream MCP service stopped unexpectedly: {reason:?}");
            }
            () = shutdown.cancelled() => {}
        }

        cancellation.cancel();
        if timeout(SERVICE_DRAIN_TIMEOUT, &mut waiting).await.is_err() {
            child
                .shutdown()
                .await
                .context("force-stop upstream child")?;
            timeout(SERVICE_DRAIN_TIMEOUT, &mut waiting)
                .await
                .context("upstream MCP service missed forced shutdown deadline")?
                .context("join upstream MCP service after child stop")?;
        } else {
            child.shutdown().await.context("reap upstream child")?;
        }
        Ok(())
    }))
}

async fn finish_supervisor(
    supervisor: &mut AbortOnDropHandle<anyhow::Result<()>>,
) -> anyhow::Result<()> {
    if let Ok(result) = timeout(SUPERVISOR_TIMEOUT, &mut *supervisor).await {
        result.context("join upstream supervisor")?
    } else {
        supervisor.abort();
        let _ = supervisor.await;
        bail!("upstream supervisor missed its shutdown deadline");
    }
}

fn allowed_origins(address: SocketAddr) -> Vec<String> {
    let port = address.port();
    match address.ip() {
        std::net::IpAddr::V4(ip) => vec![
            format!("http://{ip}:{port}"),
            format!("http://localhost:{port}"),
        ],
        std::net::IpAddr::V6(ip) => vec![
            format!("http://[{ip}]:{port}"),
            format!("http://localhost:{port}"),
        ],
    }
}

fn allowed_hosts(address: SocketAddr) -> Vec<String> {
    let port = address.port();
    let bound_host = match address.ip() {
        std::net::IpAddr::V4(ip) => format!("{ip}:{port}"),
        std::net::IpAddr::V6(ip) => format!("[{ip}]:{port}"),
    };
    vec![bound_host, format!("localhost:{port}")]
}

async fn handle_http_middleware_error(error: BoxError) -> (StatusCode, &'static str) {
    if error.is::<tower::timeout::error::Elapsed>() {
        (StatusCode::REQUEST_TIMEOUT, "request timed out")
    } else if error.is::<tower::load_shed::error::Overloaded>() {
        (StatusCode::SERVICE_UNAVAILABLE, "gateway is overloaded")
    } else {
        tracing::error!(error_class = %error, "HTTP middleware failed");
        (StatusCode::INTERNAL_SERVER_ERROR, "internal server error")
    }
}

async fn serve_connection(
    stream: tokio::net::TcpStream,
    router: Router,
    shutdown: CancellationToken,
) {
    let io = TokioIo::new(stream);
    let service = TowerToHyperService::new(router);
    let mut builder = hyper::server::conn::http1::Builder::new();
    builder
        .timer(TokioTimer::new())
        .header_read_timeout(HTTP_HEADER_READ_TIMEOUT)
        .max_headers(MAX_HTTP_HEADERS);
    // HTTP/1 keeps each request future owned by this connection task. That
    // makes force-stop semantics explicit; enabling HTTP/2 later requires a
    // tracked executor for its per-stream tasks.
    let connection = builder.serve_connection(io, service);
    tokio::pin!(connection);

    tokio::select! {
        result = &mut connection => {
            if let Err(error) = result {
                tracing::debug!(error_class = %error, "HTTP connection closed with an error");
            }
            return;
        }
        () = shutdown.cancelled() => {}
        () = tokio::time::sleep(HTTP_CONNECTION_MAX_AGE) => {
            tracing::debug!("HTTP connection reached its maximum age");
        }
    }

    connection.as_mut().graceful_shutdown();
    if timeout(HTTP_DRAIN_TIMEOUT, &mut connection).await.is_err() {
        tracing::debug!("forcing a stalled HTTP connection closed");
    }
}

async fn drain_connections(connections: &mut JoinSet<()>) {
    if timeout(HTTP_DRAIN_TIMEOUT, async {
        while let Some(result) = connections.join_next().await {
            if let Err(error) = result
                && !error.is_cancelled()
            {
                tracing::warn!(error_class = %error, "HTTP connection task failed");
            }
        }
    })
    .await
    .is_err()
    {
        tracing::warn!("HTTP drain deadline elapsed; aborting remaining connections");
        connections.abort_all();
        while connections.join_next().await.is_some() {}
    }
}

async fn serve_http(
    listener: TcpListener,
    router: Router,
    shutdown: CancellationToken,
) -> std::io::Result<()> {
    let connection_shutdown = CancellationToken::new();
    let connection_slots = Arc::new(Semaphore::new(MAX_HTTP_CONNECTIONS));
    let mut connections = JoinSet::new();

    let result = loop {
        tokio::select! {
            biased;
            () = shutdown.cancelled() => break Ok(()),
            joined = connections.join_next(), if !connections.is_empty() => {
                if let Some(Err(error)) = joined
                    && !error.is_cancelled()
                {
                    tracing::warn!(error_class = %error, "HTTP connection task failed");
                }
            }
            accepted = listener.accept() => {
                let (stream, _) = match accepted {
                    Ok(accepted) => accepted,
                    Err(error) => break Err(error),
                };
                let Ok(permit) = Arc::clone(&connection_slots).try_acquire_owned() else {
                    tracing::debug!("rejecting connection at the HTTP connection limit");
                    continue;
                };
                let router = router.clone();
                let connection_shutdown = connection_shutdown.child_token();
                connections.spawn(async move {
                    let _permit = permit;
                    serve_connection(stream, router, connection_shutdown).await;
                });
            }
        }
    };

    connection_shutdown.cancel();
    drain_connections(&mut connections).await;
    result
}

/// Serve the POC until `shutdown` is cancelled, then stop HTTP and the child.
///
/// # Errors
///
/// Returns an error for a non-loopback listener, an upstream startup or MCP
/// failure, an HTTP serving failure, or an upstream that misses its shutdown
/// deadline.
pub async fn run_gateway(
    listener: TcpListener,
    command: UpstreamCommand,
    shutdown: CancellationToken,
) -> anyhow::Result<()> {
    let address = listener.local_addr().context("read listener address")?;
    if !address.ip().is_loopback() {
        bail!("the unauthenticated proof of concept only permits loopback listeners");
    }

    let connected = connect_upstream(&command, &shutdown).await?;
    let upstream_shutdown = CancellationToken::new();
    let handler = GatewayHandler {
        upstream: connected.service.peer().clone(),
        catalog: connected.catalog,
        call_slots: Arc::new(Semaphore::new(MAX_CONCURRENT_CALLS)),
        upstream_shutdown: upstream_shutdown.clone(),
    };

    let http_cancellation = CancellationToken::new();
    let server_shutdown = CancellationToken::new();
    let mut supervisor = supervise_upstream(
        connected.service,
        connected.child,
        upstream_shutdown.clone(),
    );

    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .with_allowed_hosts(allowed_hosts(address))
        .with_allowed_origins(allowed_origins(address))
        .with_max_request_body_bytes(MAX_REQUEST_BODY_BYTES)
        .with_stateless_protocol_metadata_required(true)
        .with_cancellation_token(http_cancellation.child_token());

    let service: StreamableHttpService<GatewayHandler, LocalSessionManager> =
        StreamableHttpService::new(
            move || Ok(handler.clone()),
            LocalSessionManager::default().into(),
            config,
        );
    let router = Router::new().route_service(MCP_PATH, service).layer(
        ServiceBuilder::new()
            .layer(HandleErrorLayer::new(handle_http_middleware_error))
            .load_shed()
            .concurrency_limit(MAX_CONCURRENT_HTTP_REQUESTS)
            .timeout(HTTP_REQUEST_TIMEOUT),
    );

    tracing::info!(%address, path = MCP_PATH, "gateway ready");
    let mut server = Box::pin(serve_http(listener, router, server_shutdown.clone()));

    let exit = tokio::select! {
        () = shutdown.cancelled() => GatewayExit::Requested,
        result = &mut server => GatewayExit::Http(result),
        result = &mut supervisor => GatewayExit::Upstream(result),
    };

    // Stop admission and cancel active MCP work at the same instant. Axum's
    // graceful drain is separately bounded below.
    server_shutdown.cancel();
    http_cancellation.cancel();
    upstream_shutdown.cancel();

    match exit {
        GatewayExit::Requested => {
            let http_result = (&mut server).await.context("drain gateway HTTP");
            let upstream_result = finish_supervisor(&mut supervisor).await;
            http_result?;
            upstream_result
        }
        GatewayExit::Http(result) => {
            let upstream_result = finish_supervisor(&mut supervisor).await;
            upstream_result?;
            result.context("serve gateway HTTP")
        }
        GatewayExit::Upstream(result) => {
            let http_result = (&mut server)
                .await
                .context("drain gateway HTTP after upstream failure");
            let upstream_result = match result {
                Ok(Ok(())) => bail!("upstream supervisor stopped unexpectedly"),
                Ok(Err(error)) => Err(error),
                Err(error) => Err(error).context("join upstream supervisor"),
            };
            http_result?;
            upstream_result
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn object(value: Value) -> JsonObject {
        match value {
            Value::Object(object) => object,
            _ => panic!("expected JSON object"),
        }
    }

    #[test]
    fn accepts_only_loopback_origins_for_listener() {
        let address: SocketAddr = "127.0.0.1:3737".parse().expect("valid address");
        assert_eq!(
            allowed_origins(address),
            [
                "http://127.0.0.1:3737".to_owned(),
                "http://localhost:3737".to_owned()
            ]
        );
    }

    #[test]
    fn derives_hosts_and_origins_from_the_bound_loopback_address() {
        let ipv4: SocketAddr = "127.0.0.2:3737".parse().expect("valid IPv4 address");
        assert_eq!(
            allowed_origins(ipv4),
            [
                "http://127.0.0.2:3737".to_owned(),
                "http://localhost:3737".to_owned(),
            ]
        );
        assert_eq!(
            allowed_hosts(ipv4),
            ["127.0.0.2:3737".to_owned(), "localhost:3737".to_owned()]
        );

        let ipv6: SocketAddr = "[::1]:3737".parse().expect("valid IPv6 address");
        assert_eq!(
            allowed_origins(ipv6),
            [
                "http://[::1]:3737".to_owned(),
                "http://localhost:3737".to_owned(),
            ]
        );
        assert_eq!(
            allowed_hosts(ipv6),
            ["[::1]:3737".to_owned(), "localhost:3737".to_owned()]
        );
    }

    #[test]
    fn rejects_invalid_standard_header_annotations() {
        let invalid_schemas = [
            json!({ "properties": { "value": { "type": "string", "x-mcp-header": "" } } }),
            json!({ "properties": { "value": { "type": "string", "x-mcp-header": 42 } } }),
            json!({ "properties": {
                "one": { "type": "string", "x-mcp-header": "Region" },
                "two": { "type": "integer", "x-mcp-header": "region" }
            } }),
            json!({ "properties": { "value": { "type": "array", "x-mcp-header": "Items" } } }),
            json!({ "properties": { "outer": {
                "type": "object",
                "properties": { "inner": { "type": "string", "x-mcp-header": "Inner" } }
            } } }),
        ];
        for schema in invalid_schemas {
            assert!(validate_param_header_annotations(&object(schema)).is_err());
        }
    }

    #[test]
    fn validates_structured_tool_results_against_the_catalog_schema() {
        let tool = Tool::new(
            "echo",
            "echo",
            object(json!({ "type": "object", "properties": {} })),
        )
        .with_raw_output_schema(Arc::new(object(json!({
            "type": "object",
            "properties": { "message": { "type": "string" } },
            "required": ["message"],
            "additionalProperties": false
        }))));
        let catalog = build_catalog(vec![tool]).expect("valid catalog");

        assert!(
            catalog
                .validate_tool_result(
                    "echo",
                    &CallToolResult::structured(json!({ "message": "ok" }))
                )
                .is_ok()
        );
        assert!(
            catalog
                .validate_tool_result(
                    "echo",
                    &CallToolResult::structured(json!({ "message": 42 }))
                )
                .is_err()
        );
        assert!(
            catalog
                .validate_tool_result("echo", &CallToolResult::success(Vec::new()))
                .is_err()
        );
    }

    #[tokio::test]
    async fn cancellation_flush_has_a_hard_deadline_and_escalates() {
        let shutdown = CancellationToken::new();
        let started = Instant::now();
        flush_cancellation_or_stop(
            std::future::pending::<Result<(), &'static str>>(),
            &shutdown,
            Duration::from_millis(20),
        )
        .await;
        assert!(shutdown.is_cancelled());
        assert!(started.elapsed() < Duration::from_millis(200));
    }
}
