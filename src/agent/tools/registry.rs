use crate::agent::message::Message;
pub use agent_tools::{ReplayPolicy, Tool, ToolOutput};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

#[cfg(test)]
#[path = "registry_tests.rs"]
mod tests;

#[derive(Clone, Default)]
pub struct ToolRegistry {
    tools: HashMap<String, Arc<dyn Tool>>,
    deferred_builtins: HashSet<String>,
}

/// Index of one run's append-only, unprojected message history. Keep ranks, not
/// the selected tools: a lease or the effective catalog can change every turn.
#[derive(Default)]
pub(crate) struct ToolHistory {
    through: usize,
    // Presence also serves duplicate-ID validation. True means an unmatched search.
    calls: HashMap<String, bool>,
    loaded: HashMap<String, (usize, usize)>,
}

impl ToolHistory {
    pub(crate) fn contains_call(&self, id: &str) -> bool {
        self.calls.contains_key(id)
    }

    pub(crate) fn update(&mut self, messages: &[Message]) {
        if messages.len() < self.through {
            *self = Self::default();
        }
        for (offset, message) in messages[self.through..].iter().enumerate() {
            match message {
                Message::ToolCall(call) => {
                    self.calls
                        .insert(call.call_id.clone(), call.name == super::mcp_search::NAME);
                }
                Message::ToolResult(result) => {
                    let Some(search) = self.calls.get_mut(&result.call_id) else {
                        continue;
                    };
                    if !std::mem::take(search) || result.content.output.get("error").is_some() {
                        continue;
                    }
                    if let Some(names) = result
                        .content
                        .output
                        .get("loaded_tools")
                        .and_then(|v| v.as_array())
                    {
                        // Within a result the first match wins, including repeated names.
                        for (rank, name) in names
                            .iter()
                            .take(super::mcp_search::MAX_RESULTS)
                            .rev()
                            .enumerate()
                        {
                            if let Some(name) = name.as_str() {
                                self.loaded
                                    .insert(name.to_owned(), (self.through + offset, rank));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        self.through = messages.len();
    }
}

impl ToolRegistry {
    pub(crate) fn audit_target(&self, name: &str) -> Option<crate::remote::tools::AuditTarget> {
        self.tools.get(name).and_then(|tool| tool.audit_target())
    }
    pub(crate) fn contains(&self, name: &str) -> bool {
        self.tools.contains_key(name)
    }

    // Check the effective registry, not the lazily advertised schemas.
    pub(crate) fn permits_call(&self, name: &str) -> bool {
        // Unnormalized wrappers only produce a repair diagnostic in execute().
        name == "mcp_call" || self.tools.get(name).is_some_and(|tool| tool.available())
    }

    pub(crate) fn with_deferred_builtin_schemas(mut self) -> Self {
        // Keep execution/introspection unchanged; only model schema advertisement is lazy.
        self.deferred_builtins.extend(
            [
                "datasets",
                "show_ui",
                "ui_components",
                "publish_page",
                "companion",
                "wakeups",
                "webhooks",
                "telegram_reply",
                "telegram_results",
                "messages",
                "encyclopedia_search",
            ]
            .into_iter()
            .filter(|name| self.tools.contains_key(*name))
            .map(str::to_owned),
        );
        self.with_mcp_search()
    }

    fn schema_deferred(&self, tool: &dyn Tool) -> bool {
        tool.deferred() || self.deferred_builtins.contains(&tool.name())
    }

    pub(crate) fn with_mcp_search(mut self) -> Self {
        let catalog = self
            .tools
            .values()
            .filter(|tool| self.schema_deferred(tool.as_ref()))
            .cloned()
            .collect::<Vec<_>>();
        self.tools.remove(super::mcp_search::NAME);
        if !catalog.is_empty() {
            self.tools.insert(
                super::mcp_search::NAME.into(),
                Arc::new(super::mcp_search::McpSearchTool::live(catalog)),
            );
        }
        self
    }
    pub(crate) fn without(&self, names: &[&str]) -> Self {
        Self {
            deferred_builtins: self.deferred_builtins.clone(),
            tools: self
                .tools
                .iter()
                .filter(|(name, _)| !names.contains(&name.as_str()))
                .map(|(name, tool)| (name.clone(), tool.clone()))
                .collect(),
        }
        .with_mcp_search()
    }

    pub(crate) fn child_allowed(&self, names: &[String]) -> Self {
        Self {
            deferred_builtins: self.deferred_builtins.clone(),
            tools: self
                .tools
                .iter()
                .filter(|(name, _)| {
                    name.as_str() != super::mcp_search::NAME && names.contains(name)
                })
                .map(|(name, tool)| (name.clone(), tool.clone()))
                .collect(),
        }
        .with_mcp_search()
    }

    pub(crate) fn available_names(&self) -> Vec<String> {
        let mut names: Vec<_> = self
            .tools
            .iter()
            .filter(|(_, tool)| tool.available())
            .map(|(name, _)| name.clone())
            .collect();
        names.sort();
        names
    }

    pub fn list(&self) -> Vec<&dyn Tool> {
        let mut tools: Vec<&dyn Tool> = self
            .tools
            .values()
            .filter(|tool| tool.available() && !tool.deferred())
            .map(|tool| tool.as_ref())
            .collect();
        tools.sort_by_cached_key(|tool| tool.name());
        tools
    }

    pub(crate) fn for_model(&self, messages: &[Message]) -> anyhow::Result<Vec<&dyn Tool>> {
        let mut history = ToolHistory::default();
        history.update(messages);
        Ok(self
            .for_history(&history)?
            .into_iter()
            .map(Arc::as_ref)
            .collect())
    }

    pub(crate) fn for_history(&self, history: &ToolHistory) -> anyhow::Result<Vec<&Arc<dyn Tool>>> {
        let mut tools = Vec::new();
        let mut discovered = Vec::new();
        let mut has_deferred = false;
        for (name, tool) in &self.tools {
            if !tool.available() {
                continue;
            }
            if tool.deferred() || self.deferred_builtins.contains(name) {
                has_deferred = true;
                if let Some(&rank) = history.loaded.get(name) {
                    discovered.push((rank, tool));
                }
            } else {
                tools.push(tool);
            }
        }
        anyhow::ensure!(
            tools.len() <= 128,
            "More than 128 non-deferred tools; reduce the advertised catalog"
        );
        let capacity = 32.min(128 - tools.len());
        anyhow::ensure!(
            capacity > 0 || !has_deferred,
            "Non-deferred tools leave no capacity for tool discovery; reduce the advertised catalog"
        );
        discovered.sort_unstable_by_key(|(rank, _)| *rank);
        tools.extend(
            discovered
                .into_iter()
                .rev()
                .take(capacity)
                .map(|(_, tool)| tool),
        );
        tools.sort_by_cached_key(|tool| tool.name());
        Ok(tools)
    }

    pub fn register(mut self, tool: Arc<dyn Tool>) -> Self {
        self.tools.insert(tool.name(), tool);
        self
    }

    pub(crate) fn replay_policy(&self, name: &str) -> ReplayPolicy {
        self.tools
            .get(name)
            .filter(|tool| tool.available())
            .map_or(ReplayPolicy::Never, |tool| tool.replay_policy())
    }

    pub async fn execute(
        &self,
        name: &str,
        arguments: serde_json::Value,
    ) -> anyhow::Result<ToolOutput> {
        if name == "mcp_call" {
            anyhow::bail!(
                "Invalid deferred tool call. Use mcp_search to load the target first, then call mcp_call with its exact name and arguments encoded as a JSON object string."
            );
        }
        let tool = self
            .tools
            .get(name)
            .ok_or_else(|| anyhow::anyhow!("Unknown tool: {name}"))?;

        if !tool.available() {
            if let Some(target) = tool.audit_target() {
                return Err(crate::remote::tools::EnvironmentUnavailable {
                    key: target.environment,
                    reason: "Lease revoked before dispatch".into(),
                }
                .into());
            }
            anyhow::bail!("Tool {name} is unavailable in this conversation");
        }

        tool.execute(arguments).await
    }
}
