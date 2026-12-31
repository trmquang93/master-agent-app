//! The MCP side of master-agent: the stdio server (`master-agent mcp`), the flags that give a claude its MCP server, `doctor`,
//! and the stub tool layer. The tool surface itself (names, schemas, the ToolLayer trait) is in `ma_proto::tool`.
pub mod client;
pub mod doctor;
pub mod inject;
pub mod secret;
pub mod stdio;
pub mod stub;

/// The claude version the tests and the plan were measured with; another one only makes `doctor` warn.
pub const PINNED_CLAUDE: &str = "2.1.348";
