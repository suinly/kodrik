//! Tool contracts shared by independent hosts. Hosts enforce permissions and replay policy.

mod image;

pub use image::{Image, MAX_IMAGE_BYTES};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReplayPolicy {
    Never,
    Safe,
}

#[async_trait::async_trait]
pub trait Tool: Send + Sync {
    fn name(&self) -> String;
    fn description(&self) -> String;
    fn parameters(&self) -> serde_json::Value;
    fn strict_schema(&self) -> bool {
        true
    }
    fn replay_policy(&self) -> ReplayPolicy {
        ReplayPolicy::Never
    }
    fn available(&self) -> bool {
        true
    }
    fn deferred(&self) -> bool {
        false
    }
    /// Deferred identities used to keep provider tool declarations independent of search history.
    fn discovery_names(&self) -> Vec<String> {
        Vec::new()
    }
    fn discovery_definition(&self, _name: &str) -> Option<serde_json::Value> {
        None
    }
    /// Remote provenance for the host to verify before dispatch.
    fn audit_target(&self) -> Option<AuditTarget> {
        None
    }
    async fn execute(&self, properties: serde_json::Value) -> anyhow::Result<ToolOutput>;
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ToolCall {
    pub call_id: String,
    pub name: String,
    pub arguments: serde_json::Value,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ToolResult {
    pub call_id: String,
    #[serde(flatten)]
    pub content: ToolOutput,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ToolOutput {
    pub output: serde_json::Value,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<Image>,
}

impl From<serde_json::Value> for ToolOutput {
    fn from(output: serde_json::Value) -> Self {
        Self {
            output,
            images: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuditTarget {
    #[serde(default)]
    pub label: String,
    pub tool_kind: ToolKind,
    pub environment: EnvironmentKey,
    pub project_root: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    Exec,
    Patch,
    Image,
    ReadFile,
    SearchFiles,
    Mcp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnvironmentKey {
    pub connection_id: Uuid,
    pub generation: Uuid,
}
