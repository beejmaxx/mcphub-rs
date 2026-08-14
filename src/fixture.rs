//! A tiny stdio MCP server used to exercise the gateway end to end.

use std::{
    borrow::Cow,
    io::Write,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use anyhow::Context;
use rmcp::{
    Json, ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ErrorData, Implementation,
        JsonObject, ListToolsResult, PaginatedRequestParams, ProtocolVersion, ServerCapabilities,
        ServerInfo, Tool,
    },
    schemars,
    service::RequestContext,
    tool, tool_handler, tool_router,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::PROTOCOL_VERSION;

#[derive(Debug, Clone)]
pub struct FixtureServer {
    tool_router: ToolRouter<Self>,
    cancellations: Arc<AtomicUsize>,
}

impl FixtureServer {
    pub fn new() -> Self {
        Self {
            tool_router: Self::tool_router(),
            cancellations: Arc::new(AtomicUsize::new(0)),
        }
    }
}

impl Default for FixtureServer {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct EchoInput {
    /// Text returned unchanged by the fixture.
    message: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct EchoOutput {
    message: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct AddInput {
    a: i64,
    b: i64,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct AddOutput {
    sum: i64,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct CancellationCountOutput {
    cancellations: usize,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct WaitForCancelOutput {
    cancelled: bool,
}

#[tool_router]
#[allow(clippy::unused_self)]
impl FixtureServer {
    #[tool(description = "Return the supplied message unchanged")]
    fn echo(&self, Parameters(input): Parameters<EchoInput>) -> Json<EchoOutput> {
        Json(EchoOutput {
            message: input.message,
        })
    }

    #[tool(description = "Add two signed integers")]
    fn add(&self, Parameters(input): Parameters<AddInput>) -> Json<AddOutput> {
        Json(AddOutput {
            sum: input.a.saturating_add(input.b),
        })
    }

    #[tool(description = "Wait until the MCP caller cancels this request")]
    async fn wait_for_cancel(&self, cancellation: CancellationToken) -> Json<WaitForCancelOutput> {
        cancellation.cancelled().await;
        self.cancellations.fetch_add(1, Ordering::SeqCst);
        Json(WaitForCancelOutput { cancelled: true })
    }

    #[tool(description = "Report how many fixture calls observed cancellation")]
    fn cancellation_count(&self) -> Json<CancellationCountOutput> {
        Json(CancellationCountOutput {
            cancellations: self.cancellations.load(Ordering::SeqCst),
        })
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for FixtureServer {
    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        Cow::Borrowed(&[PROTOCOL_VERSION])
    }

    fn get_info(&self) -> ServerInfo {
        ServerInfo::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                "mcphub-rs-fixture",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_protocol_version(PROTOCOL_VERSION)
            .with_instructions("Development-only stdio fixture for mcphub-rs")
    }
}

/// Run the fixture over stdin/stdout until its client disconnects.
///
/// # Errors
///
/// Returns an error when the MCP service cannot start or its task cannot be
/// joined.
pub async fn run_stdio() -> anyhow::Result<()> {
    let service = FixtureServer::new()
        .serve(rmcp::transport::stdio())
        .await
        .context("start fixture MCP service")?;

    let reason = service
        .waiting()
        .await
        .context("join fixture MCP service")?;
    tracing::debug!(?reason, "fixture stopped");
    Ok(())
}

/// Record the fixture PID before serving, for subprocess-ownership tests.
///
/// # Errors
///
/// Returns an error if the PID cannot be written or the MCP service fails.
pub async fn run_stdio_with_pid(pid_file: &Path) -> anyhow::Result<()> {
    std::fs::write(pid_file, std::process::id().to_string())
        .with_context(|| format!("write fixture PID to {}", pid_file.display()))?;
    run_stdio().await
}

#[derive(Debug, Clone)]
struct StaticFixtureServer {
    tool: Tool,
    result: CallToolResult,
}

impl ServerHandler for StaticFixtureServer {
    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        Cow::Borrowed(&[PROTOCOL_VERSION])
    }

    fn get_info(&self) -> ServerInfo {
        ServerInfo::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                "mcphub-rs-adversarial-fixture",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_protocol_version(PROTOCOL_VERSION)
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        (self.tool.name == name).then(|| self.tool.clone())
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<rmcp::RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(vec![self.tool.clone()]))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<rmcp::RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        if request.name != self.tool.name {
            return Err(ErrorData::invalid_params("unknown tool", None));
        }
        Ok(self.result.clone().into())
    }
}

async fn run_static_stdio(server: StaticFixtureServer) -> anyhow::Result<()> {
    let service = server
        .serve(rmcp::transport::stdio())
        .await
        .context("start adversarial fixture MCP service")?;
    service
        .waiting()
        .await
        .context("join adversarial fixture MCP service")?;
    Ok(())
}

/// Publish an output schema and deliberately return a value that violates it.
///
/// # Errors
///
/// Returns an error if the fixture schema cannot be constructed or the MCP
/// service fails.
pub async fn run_invalid_output_stdio() -> anyhow::Result<()> {
    let input_schema: JsonObject = serde_json::from_value(json!({
        "type": "object",
        "properties": {},
        "additionalProperties": false
    }))
    .context("construct invalid-output fixture input schema")?;
    let output_schema: JsonObject = serde_json::from_value(json!({
        "type": "object",
        "properties": { "message": { "type": "string" } },
        "required": ["message"],
        "additionalProperties": false
    }))
    .context("construct invalid-output fixture output schema")?;
    run_static_stdio(StaticFixtureServer {
        tool: Tool::new(
            "invalid_output",
            "Return invalid structured content",
            input_schema,
        )
        .with_raw_output_schema(Arc::new(output_schema)),
        result: CallToolResult::structured(json!({ "message": 42 })),
    })
    .await
}

/// Publish duplicate case-insensitive `x-mcp-header` annotations.
///
/// # Errors
///
/// Returns an error if the fixture schema cannot be constructed or the MCP
/// service fails.
pub async fn run_invalid_header_stdio() -> anyhow::Result<()> {
    let input_schema: JsonObject = serde_json::from_value(json!({
        "type": "object",
        "properties": {
            "first": { "type": "string", "x-mcp-header": "Region" },
            "second": { "type": "integer", "x-mcp-header": "region" }
        }
    }))
    .context("construct invalid-header fixture input schema")?;
    run_static_stdio(StaticFixtureServer {
        tool: Tool::new(
            "invalid_header",
            "Publish invalid header annotations",
            input_schema,
        ),
        result: CallToolResult::structured(json!({})),
    })
    .await
}

/// Write beyond the retained stderr limit before serving normally.
///
/// # Errors
///
/// Returns an error if stderr cannot be written or the MCP service fails.
pub async fn run_noisy_stderr_stdio() -> anyhow::Result<()> {
    const NOISY_STDERR_BYTES: usize = 128 * 1024;
    let mut stderr = std::io::stderr().lock();
    stderr
        .write_all(&vec![b'x'; NOISY_STDERR_BYTES])
        .context("write noisy fixture stderr")?;
    stderr.flush().context("flush noisy fixture stderr")?;
    drop(stderr);
    run_stdio().await
}

/// Emit a deliberately oversized stdio frame for transport-boundary tests.
///
/// # Errors
///
/// Returns the stdout write error once the gateway closes the oversized pipe.
pub fn write_oversized_stdout() -> anyhow::Result<()> {
    const OVERSIZED_BYTES: usize = 5 * 1024 * 1024;
    let mut stdout = std::io::stdout().lock();
    stdout
        .write_all(&vec![b'x'; OVERSIZED_BYTES])
        .context("write oversized fixture frame")?;
    stdout
        .write_all(b"\n")
        .context("terminate oversized fixture frame")?;
    stdout.flush().context("flush oversized fixture frame")
}
