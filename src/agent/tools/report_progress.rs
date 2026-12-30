use super::{ReplayPolicy, Tool, ToolOutput};
use serde_json::{Value, json};

pub(crate) struct ReportProgress;

pub(crate) fn text(arguments: &Value) -> Option<&str> {
    arguments["text"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

#[async_trait::async_trait]
impl Tool for ReportProgress {
    fn name(&self) -> String {
        "report_progress".into()
    }
    fn description(&self) -> String {
        "Send a brief progress update to the user. For multi-step tasks call first in the same batch as the work, then at meaningful transitions. Skip for simple, silent or structured-only tasks. Never duplicate assistant text.".into()
    }
    fn parameters(&self) -> Value {
        json!({"type":"object","properties":{"text":{"type":"string"}},"required":["text"],"additionalProperties":false})
    }
    fn replay_policy(&self) -> ReplayPolicy {
        ReplayPolicy::Safe
    }
    async fn execute(&self, arguments: Value) -> anyhow::Result<ToolOutput> {
        anyhow::ensure!(
            text(&arguments).is_some(),
            "Expected non-empty progress text"
        );
        Ok(json!("Progress recorded").into())
    }
}
