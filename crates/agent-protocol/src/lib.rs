//! Serialized tool calls and results shared by history readers and executors.

mod image;

pub use image::{Image, MAX_IMAGE_BYTES};
use serde::{Deserialize, Serialize};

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
