//! A modern MCP client used by the CLI and integration tests.

use anyhow::Context;
use rmcp::{
    ClientCacheConfig, ClientLifecycleMode, ClientServiceExt, RoleClient,
    model::{ClientCapabilities, ClientInfo, Implementation},
    service::RunningService,
    transport::{
        StreamableHttpClientTransport, streamable_http_client::StreamableHttpClientTransportConfig,
    },
};

use crate::PROTOCOL_VERSION;

const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Connect to a modern-only MCP Streamable HTTP endpoint.
///
/// # Errors
///
/// Returns an error when transport setup or MCP discovery fails.
pub async fn connect(
    url: impl Into<String>,
) -> anyhow::Result<RunningService<RoleClient, ClientInfo>> {
    let config = StreamableHttpClientTransportConfig::with_uri(url.into());
    let transport = StreamableHttpClientTransport::from_config(config);
    let info = ClientInfo::new(
        ClientCapabilities::default(),
        Implementation::new("mcphub-rs-probe", env!("CARGO_PKG_VERSION")),
    )
    .with_protocol_version(PROTOCOL_VERSION);

    let client = tokio::time::timeout(
        CONNECT_TIMEOUT,
        info.serve_with_lifecycle(
            transport,
            ClientLifecycleMode::Discover {
                preferred_versions: vec![PROTOCOL_VERSION],
            },
        ),
    )
    .await
    .context("gateway discovery timed out")?
    .context("discover gateway")?;
    client
        .set_response_cache_config(ClientCacheConfig::disabled())
        .await;
    Ok(client)
}
