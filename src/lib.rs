//! Proof-of-concept building blocks for the `mcphub-rs` gateway.

pub mod capability;
pub mod control_plane;
pub mod duroxide_runtime;
pub mod execution;
pub mod fixture;
pub mod gateway;
pub mod implementation;
pub mod policy;
pub mod principal;
pub mod probe;
pub mod routing;
mod stdio;

/// The only MCP revision implemented by this proof of concept.
pub const PROTOCOL_VERSION: rmcp::model::ProtocolVersion =
    rmcp::model::ProtocolVersion::V_2026_07_28;
