//! Process-scoped MCP integration crate over `rmcp` (`stdio` and `Streamable HTTP`).

pub use rmcp;

pub mod mcp_http_client;
pub mod pool;
pub mod stdio;

pub use pool::{
    MCP_TOOL_NAME_DELIMITER, McpCallResult, McpError, McpImageContent, McpPool, McpPoolEvent,
    McpServerSnapshot, McpServerStatus, McpToolDescriptor, format_qualified_mcp_tool_name,
    split_qualified_mcp_tool_name,
};
