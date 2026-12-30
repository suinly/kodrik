use crate::agent::{
    AgentEvent, AssistantMessage, Image, LlmContext,
    llm::{DynProvider, LlmProvider},
    message::{Message, ToolCall},
    tools::Tool,
};
use crate::config::{OpenAiProtocol, ReasoningEffort};
use agent_messages::MessagePhase;
use anyhow::Context;
use futures::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;

mod chat;
mod http;
#[cfg(test)]
mod protocol_tests;
mod websocket;

#[derive(Deserialize)]
#[serde(tag = "type")]
enum StreamEvent {
    #[serde(
        rename = "response.output_text.delta",
        alias = "response.refusal.delta"
    )]
    TextDelta { delta: String },
    #[serde(rename = "response.reasoning_summary_text.delta")]
    Summary { delta: String },
    #[serde(rename = "response.output_item.added")]
    Added { output_index: u64, item: Value },
    #[serde(rename = "response.function_call_arguments.delta")]
    Arguments {
        output_index: Option<u64>,
        delta: String,
    },
    #[serde(rename = "response.completed")]
    Completed { response: ResponseOutput },
    #[serde(rename = "response.failed")]
    Failed { response: ResponseOutput },
    #[serde(rename = "response.incomplete")]
    Incomplete { response: ResponseOutput },
    #[serde(rename = "error")]
    Error {
        message: Option<String>,
        code: Option<String>,
        error: Option<serde_json::Value>,
    },
    #[serde(other)]
    Other,
}

// Compatible backends may omit SDK metadata; require the fields we actually consume.
#[derive(Deserialize)]
struct ResponseOutput {
    id: Option<String>,
    status: Option<String>,
    incomplete_details: Option<serde_json::Value>,
    error: Option<serde_json::Value>,
    #[serde(default)]
    output: Vec<ResponseItem>,
    usage: Option<ResponseUsage>,
}

#[derive(Deserialize)]
struct ResponseUsage {
    input_tokens: u64,
    output_tokens: Option<u64>,
    total_tokens: Option<u64>,
    input_tokens_details: Option<CacheUsage>,
}
#[derive(Deserialize)]
struct CacheUsage {
    cached_tokens: Option<u64>,
}
impl ResponseUsage {
    fn generation_usage(&self) -> super::GenerationUsage {
        super::GenerationUsage {
            input_tokens: Some(self.input_tokens),
            output_tokens: self.output_tokens,
            total_tokens: self.total_tokens,
            cached_tokens: self
                .input_tokens_details
                .as_ref()
                .and_then(|details| details.cached_tokens),
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ResponseItem {
    Reasoning {
        id: Option<String>,
        encrypted_content: Option<String>,
    },
    Message {
        phase: Option<MessagePhase>,
        status: Option<String>,
        content: Vec<ResponseContent>,
    },
    FunctionCall {
        call_id: String,
        name: String,
        namespace: Option<String>,
        arguments: String,
    },
    ToolSearchCall {
        call_id: String,
        execution: String,
        arguments: serde_json::Value,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ResponseContent {
    OutputText { text: String },
    Refusal { refusal: String },
}

#[derive(Debug)]
struct PermanentFailure(String);
impl std::fmt::Display for PermanentFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for PermanentFailure {}

#[derive(Debug)]
struct TemporaryProviderFailure(String);
impl std::fmt::Display for TemporaryProviderFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for TemporaryProviderFailure {}

#[derive(Debug)]
enum CompactionFailure {
    Temporary,
    Permanent,
}

impl std::fmt::Display for CompactionFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Incomplete or refused compaction response; history was preserved")
    }
}
impl std::error::Error for CompactionFailure {}

fn temporary_provider_code(code: &str) -> bool {
    matches!(
        code,
        "server_error" | "internal_error" | "internal_server_error" | "service_unavailable"
            | "overloaded" | "rate_limit_exceeded" | "rate_limit_error" | "timeout"
            | "request_timeout" | "temporarily_unavailable" | "engine_overloaded"
    )
}

impl StreamEvent {
    fn error_code(&self) -> Option<&str> {
        match self {
            Self::Error { code, error, .. } => {
                code.as_deref().or_else(|| error.as_ref()?["code"].as_str())
            }
            Self::Failed { response } => response.error.as_ref()?["code"].as_str(),
            _ => None,
        }
    }

    async fn accept(
        self,
        tx: Option<&mpsc::Sender<AgentEvent>>,
    ) -> anyhow::Result<Option<ResponseOutput>> {
        let event = match self {
            Self::TextDelta { delta } if !delta.is_empty() => AgentEvent::TextDelta(delta),
            Self::Summary { delta } => AgentEvent::ReasoningDelta(delta),
            Self::Added { output_index, item } if item["type"] == "function_call" => {
                AgentEvent::ToolCallStarted {
                    index: output_index,
                    name: item["name"].as_str().unwrap_or_default().into(),
                }
            }
            Self::Arguments {
                output_index: Some(index),
                delta,
            } => AgentEvent::ToolArgumentsDelta { index, delta },
            Self::Completed { response } => return Ok(Some(response)),
            Self::Incomplete { mut response } => {
                response.status = Some("incomplete".into());
                return Ok(Some(response));
            }
            Self::Failed { mut response } => {
                response.status = Some("failed".into());
                return Ok(Some(response));
            }
            Self::Error {
                ref message,
                ref error,
                ..
            } => {
                let code = self.error_code();
                if is_overflow_code(code) {
                    return Err(super::ContextOverflow.into());
                }
                let detail = message
                    .as_deref()
                    .or_else(|| error.as_ref()?["message"].as_str())
                    .unwrap_or("unknown provider error");
                return Err(provider_error(code, detail));
            }
            _ => return Ok(None),
        };
        if let Some(tx) = tx {
            let _ = tx.send(event).await;
        }
        Ok(None)
    }
}

fn provider_error(code: Option<&str>, detail: &str) -> anyhow::Error {
    let message = format!("Response stream error: {detail}");
    match code {
        Some(code) if temporary_provider_code(code) => TemporaryProviderFailure(message).into(),
        Some(
            "invalid_request_error"
            | "invalid_api_key"
            | "insufficient_quota"
            | "content_filter"
            | "model_not_found"
            | "unsupported_parameter",
        ) => PermanentFailure(message).into(),
        _ => anyhow::anyhow!(message),
    }
}

impl ResponseOutput {
    fn validate(&self) -> anyhow::Result<()> {
        let partial = self.output.iter().any(|item| {
            matches!(item, ResponseItem::Message { status: Some(status), .. } if status != "completed")
        });
        if partial
            || self.status.as_deref() == Some("incomplete")
            || self.incomplete_details.is_some()
        {
            let reason = self
                .incomplete_details
                .as_ref()
                .and_then(|v| v["reason"].as_str())
                .unwrap_or("unknown");
            return Err(PermanentFailure(format!("Response stream incomplete: {reason}")).into());
        }
        if let Some(error) = &self.error {
            return Err(provider_error(
                error["code"].as_str(),
                error["message"].as_str().unwrap_or("response failed"),
            ));
        }
        anyhow::ensure!(
            self.status.as_deref().is_none_or(|s| s == "completed"),
            "Response stream failed: response did not complete"
        );

        Ok(())
    }

    fn validate_compaction(&self) -> anyhow::Result<()> {
        let status = self.status.as_deref();
        let reason = self.incomplete_details.as_ref().and_then(|v| v["reason"].as_str());
        let mut messages = 0;
        let mut reasoning = 0;
        let mut calls = 0;
        let mut searches = 0;
        let mut other = 0;
        let mut refusals = 0;
        let mut partial = 0;
        let mut has_text = false;
        let mut permanent = !matches!(status, None | Some("completed" | "failed" | "incomplete"))
            || reason.is_some_and(|r| r != "max_output_tokens" && !temporary_provider_code(r));
        for item in &self.output {
            match item {
                ResponseItem::Message { status, content, .. } => {
                    messages += 1;
                    match status.as_deref() {
                        None | Some("completed") => {}
                        Some("incomplete" | "failed") => partial += 1,
                        _ => permanent = true,
                    }
                    for part in content {
                        match part {
                            ResponseContent::Refusal { .. } => refusals += 1,
                            ResponseContent::OutputText { text } => has_text |= !text.trim().is_empty(),
                        }
                    }
                }
                ResponseItem::Reasoning { .. } => reasoning += 1,
                ResponseItem::FunctionCall { .. } => calls += 1,
                ResponseItem::ToolSearchCall { .. } => searches += 1,
                ResponseItem::Other => other += 1,
            }
        }
        let invalid = matches!(status, Some("failed" | "incomplete"))
            || self.incomplete_details.is_some() || self.error.is_some() || partial > 0
            || calls + searches > 0 || messages != 1 || !has_text;
        permanent |= refusals > 0;
        let code = self.error.as_ref().and_then(|error| {
            error["code"].as_str().or_else(|| error["type"].as_str())
        });
        if self.error.is_some() || status == Some("failed") {
            permanent |= !code.is_some_and(temporary_provider_code);
        }
        if !invalid && !permanent {
            return Ok(());
        }

        // Only fixed labels and counts: even unknown status/reason fields can contain secrets.
        let status = match status {
            None => "missing",
            Some("completed") => "completed",
            Some("incomplete") => "incomplete",
            Some("failed") => "failed",
            Some("cancelled") => "cancelled",
            _ => "other",
        };
        let reason = match reason {
            None => "missing",
            Some("max_output_tokens") => "max_output_tokens",
            Some("content_filter") => "content_filter",
            Some(code) if temporary_provider_code(code) => "temporary",
            _ => "other",
        };
        log::warn!(
            "Invalid compaction: status={status} incomplete_reason={reason} items={} message={messages} partial={partial} refusal={refusals} reasoning={reasoning} function_call={calls} tool_search_call={searches} other={other} has_text={has_text} retryable={}",
            self.output.len(), !permanent
        );
        if status != "cancelled" && refusals == 0 && reason != "content_filter" && is_overflow_code(code) {
            return Err(super::ContextOverflow.into());
        }
        Err(if permanent { CompactionFailure::Permanent } else { CompactionFailure::Temporary }.into())
    }

    fn into_messages(self, scope: &str) -> anyhow::Result<Vec<Message>> {
        let carry = self.output.iter().any(|item| {
            matches!(
                item,
                ResponseItem::FunctionCall { .. } | ResponseItem::ToolSearchCall { .. }
            )
        });
        self.output
            .into_iter()
            .filter_map(|item| match item {
                ResponseItem::Reasoning {
                    id,
                    encrypted_content: Some(data),
                } if carry && !data.is_empty() => Some(Ok(Message::Reasoning {
                    scope: scope.into(),
                    id,
                    encrypted_content: data,
                })),
                ResponseItem::Reasoning { .. } => None,
                ResponseItem::Message { content, phase, .. } => {
                    let content = content
                        .into_iter()
                        .map(|content| match content {
                            ResponseContent::OutputText { text } => text,
                            ResponseContent::Refusal { refusal } => refusal,
                        })
                        .collect::<String>();
                    Some(Ok(Message::Assistant(AssistantMessage { phase, content })))
                }
                ResponseItem::FunctionCall {
                    call_id,
                    name,
                    namespace,
                    arguments,
                } => Some(
                    serde_json::from_str(&arguments)
                        .map(|arguments| {
                            Message::ToolCall(ToolCall {
                                call_id,
                                name: match namespace {
                                    Some(namespace)
                                        if namespace.starts_with("mcp__")
                                            && !name.starts_with(&format!("{namespace}__")) =>
                                    {
                                        format!("{namespace}__{name}")
                                    }
                                    _ => name,
                                },
                                arguments,
                            })
                        })
                        .map_err(anyhow::Error::from),
                ),
                ResponseItem::ToolSearchCall {
                    call_id,
                    execution,
                    arguments,
                } => Some((|| {
                    anyhow::ensure!(execution == "client", "Unexpected server-side tool search");
                    let arguments = match arguments {
                        serde_json::Value::String(text) => serde_json::from_str(&text)?,
                        arguments => arguments,
                    };
                    Ok(Message::ToolCall(ToolCall {
                        call_id,
                        name: "mcp_search".into(),
                        arguments,
                    }))
                })()),
                ResponseItem::Other => None,
            })
            .collect()
    }
}

fn retry_after(value: &str) -> Option<std::time::Duration> {
    value
        .parse::<u64>()
        .ok()
        .map(std::time::Duration::from_secs)
        .or_else(|| {
            let at = chrono::DateTime::parse_from_rfc2822(value)
                .ok()?
                .with_timezone(&chrono::Utc);
            Some((at - chrono::Utc::now()).to_std().unwrap_or_default())
        })
}

#[derive(Clone)]
pub struct OpenAiLlm {
    client: reqwest::Client,
    base: String,
    headers: Option<reqwest::header::HeaderMap>,
    protocol: OpenAiProtocol,
    socket: std::sync::Arc<tokio::sync::Mutex<Option<websocket::Connection>>>,
    model: String,
    context_window_tokens: std::num::NonZeroU32,
    rates: Option<crate::billing::Rates>,
    max_output_tokens: Option<u32>,
    reasoning_effort: Option<ReasoningEffort>,
    tool_discovery: super::ToolDiscovery,
    retries: u32,
    compaction: bool,
    access: Option<(crate::web::auth::AuthStore, u64)>,
}

fn image_content(text: String, images: &[Image]) -> Vec<Value> {
    let mut parts = vec![json!({"type":"input_text","text":text})];
    parts.extend(
        images
            .iter()
            .map(|image| json!({"type":"input_image","image_url":image.data_url,"detail":"high"})),
    );
    parts
}

fn is_overflow_code(code: Option<&str>) -> bool {
    code == Some("context_length_exceeded")
}

fn retryable(error: &anyhow::Error) -> bool {
    !error.is::<super::ContextOverflow>() && !error.is::<PermanentFailure>()
}

pub(super) fn compaction_delay(error: &anyhow::Error) -> Option<std::time::Duration> {
    http::delay(error)
}

pub(super) fn retryable_compaction(error: &anyhow::Error) -> bool {
    if !retryable(error) {
        return false;
    }
    if let Some(failure) = error.downcast_ref::<CompactionFailure>() {
        return matches!(failure, CompactionFailure::Temporary);
    }
    if error.is::<http::TransientFailure>() || error.is::<TemporaryProviderFailure>() {
        return true;
    }
    error.chain().any(|cause| {
        cause.downcast_ref::<reqwest::Error>().is_some_and(|e| {
                e.is_timeout() || e.is_connect() || e.is_request() || e.is_body() || e.is_decode()
                    || e.status().is_some_and(|status| {
                        status.is_server_error() || matches!(status.as_u16(), 408 | 429)
                    })
            })
            || matches!(
                cause.downcast_ref::<tokio_tungstenite::tungstenite::Error>(),
                Some(tokio_tungstenite::tungstenite::Error::ConnectionClosed
                    | tokio_tungstenite::tungstenite::Error::Io(_))
            )
    })
}

fn assistant_input(text: &str, phase: Option<MessagePhase>) -> Value {
    let mut item = json!({"type":"message","role":"assistant","content":text});
    if let Some(phase) = phase.filter(|p| *p != MessagePhase::Unknown) {
        item["phase"] = json!(phase);
    }
    item
}

impl OpenAiLlm {
    pub fn new(
        api_key: impl Into<String>,
        model: Option<impl Into<String>>,
        api_base: Option<impl Into<String>>,
    ) -> Self {
        Self {
            client: reqwest::Client::new(),
            base: crate::config::openai_base(api_base.map(Into::into))
                .trim_end_matches('/')
                .into(),
            headers: http::headers(api_key.into()).ok(),
            protocol: Default::default(),
            socket: Default::default(),
            context_window_tokens: crate::config::DEFAULT_CONTEXT_WINDOW_TOKENS,
            rates: None,
            max_output_tokens: None,
            reasoning_effort: None,
            tool_discovery: Default::default(),
            retries: 3,
            compaction: false,
            access: None,
            model: match model {
                Some(model) => model.into(),
                None => String::from("gpt-6-sol"),
            },
        }
    }

    pub(crate) fn with_protocol(mut self, protocol: OpenAiProtocol) -> Self {
        self.protocol = protocol;
        self
    }

    pub(crate) fn with_rates(mut self, rates: Option<crate::billing::Rates>) -> Self {
        self.rates = rates;
        self
    }

    pub(crate) fn with_context_window_tokens(mut self, tokens: std::num::NonZeroU32) -> Self {
        self.context_window_tokens = tokens;
        self
    }

    pub(crate) fn for_compaction(mut self) -> Self {
        self.retries = 0;
        self.compaction = true;
        self
    }

    pub(crate) fn with_access(
        mut self,
        access: Option<(crate::web::auth::AuthStore, u64)>,
    ) -> Self {
        self.access = access;
        self
    }

    fn check_access(&self) -> anyhow::Result<()> {
        if let Some((auth, user)) = &self.access {
            anyhow::ensure!(auth.allowed_user(*user)?, "Access requires an invitation");
        }
        Ok(())
    }

    pub(crate) fn with_max_output_tokens(mut self, tokens: u32) -> Self {
        self.max_output_tokens = Some(tokens);
        self
    }

    pub fn with_reasoning_effort(mut self, effort: Option<ReasoningEffort>) -> Self {
        self.reasoning_effort = effort;
        self
    }

    pub fn with_tool_discovery(mut self, mode: super::ToolDiscovery) -> Self {
        self.tool_discovery = mode;
        self
    }

    pub(crate) fn without_retries(mut self) -> Self {
        self.retries = 0;
        self
    }
}

impl OpenAiLlm {
    fn model_options(&self, request: &mut Value, official: bool) {
        let gpt5 = self.model.starts_with("gpt-5") && !self.model.contains("chat");
        let defaults = official && gpt5 && !self.model.contains("pro");
        if let Some(effort) = self.reasoning_effort.as_ref() {
            request["reasoning"] = json!({"effort":effort});
        } else if defaults {
            request["reasoning"] = json!({"effort":"medium"});
        }
        if !official {
            return;
        }
        request["store"] = json!(false);
        if self.protocol == OpenAiProtocol::ChatCompletions {
            return;
        }
        if gpt5
            || self.model.starts_with("gpt-6")
            || self.model.starts_with("o3")
            || self.model.starts_with("o4")
            || self.reasoning_effort.is_some()
        {
            request["include"] = json!(["reasoning.encrypted_content"]);
            if defaults && request["reasoning"]["effort"] != "none" {
                request["reasoning"]["summary"] = json!("auto");
            }
        }
    }

    async fn generate_once(
        &self,
        context: &LlmContext<'_>,
        tools: &[&dyn Tool],
        progress: Option<&mpsc::Sender<AgentEvent>>,
    ) -> anyhow::Result<(Vec<Message>, super::GenerationUsage)> {
        let file_bytes = context
            .messages
            .iter()
            .filter_map(|message| match message {
                Message::User(user) => Some(&user.files),
                _ => None,
            })
            .flatten()
            .try_fold(0usize, |size, file| {
                size.checked_add(file.size)
                    .context("Attachment sizes overflow")
            })?;
        anyhow::ensure!(
            file_bytes <= crate::agent::file::MAX_REQUEST_FILE_BYTES,
            "Files in this conversation exceed the 50 MB request limit. Start a new session with /new."
        );
        let base = &self.base;
        let official = base == crate::config::OPENAI_API_BASE;
        let chat = self.protocol == OpenAiProtocol::ChatCompletions;
        let scope = format!("{:x}", Sha256::digest(format!("{base}\0{}", self.model)));
        let mut input = Vec::new();
        let mut notes = context.turn_clocks.iter().peekable();
        let developer = |note: &str| json!({"type":"message","role":"developer","content":note});
        for (index, message) in context.messages.iter().enumerate() {
            while let Some((_, note)) = notes.next_if(|(position, _)| *position == index) {
                input.push(developer(note));
            }
            let item = match message {
                // context_read uses persisted indices, including private provider items.
                Message::Reasoning { .. } if self.compaction => {
                    developer("[Private reasoning omitted. Count this message for indexing only.]")
                }
                Message::Reasoning {
                    scope: origin,
                    id,
                    encrypted_content,
                } => {
                    if chat || *origin != scope {
                        continue;
                    }
                    json!({"type":"reasoning","id":id,"summary":[],"encrypted_content":encrypted_content})
                }
                Message::User(msg) => {
                    let content = if msg.images.is_empty()
                        && msg.files.is_empty()
                        && msg.browser_context.is_none()
                    {
                        Value::String(msg.content.clone())
                    } else {
                        let mut parts = image_content(msg.content.clone(), &msg.images);
                        if let Some(browser) = &msg.browser_context {
                            parts.push(json!({"type":"input_text","text":browser.model_text()}));
                        }
                        for file in &msg.files {
                            parts.push(json!({"type":"input_file","filename":file.filename,"file_data":file.data_url().await?}));
                        }
                        Value::Array(parts)
                    };
                    let mut user = json!({"type":"message","role":"user"});
                    user["content"] = content;
                    user
                }
                Message::Assistant(msg) => {
                    assistant_input(&msg.content, if chat { None } else { msg.phase })
                }
                // Chat merges adjacent calls and moves result images into separate messages.
                // Keep one source position per item when summarizing.
                Message::ToolCall(call) if chat && self.compaction => {
                    let text = serde_json::to_string(call)?;
                    json!({"type":"message","role":"assistant","content":format!("[Tool call] {text}")})
                }
                Message::ToolResult(result) if chat && self.compaction => {
                    let text = format!(
                        "[Tool result call_id={}] {}",
                        result.call_id, result.content.output
                    );
                    let mut item = json!({"type":"message","role":"user"});
                    item["content"] = Value::Array(image_content(text, &result.content.images));
                    item
                }
                Message::ToolCall(call) => json!({
                    "type":"function_call","call_id":call.call_id,"name":call.name,"arguments":call.arguments.to_string()
                }),
                Message::ToolResult(result) => {
                    let text = result.content.output.to_string();
                    let mut item = json!({"type":"function_call_output","call_id":result.call_id});
                    item["output"] = if result.content.images.is_empty() {
                        Value::String(text)
                    } else {
                        Value::Array(image_content(text, &result.content.images))
                    };
                    item
                }
            };
            input.push(item);
        }
        input.extend(notes.map(|(_, note)| developer(note)));
        let mut request = json!({"model":self.model,"instructions":context.instructions});
        request["input"] = Value::Array(input);
        request["tools"] = Value::Array(
            tools
                .iter()
                .filter(|tool| !official || tool.name() != "report_progress")
                .map(|tool| {
                    let mut parameters = tool.parameters();
                    if let Some(schema) = parameters.as_object_mut() {
                        // schemars omits empty properties; LM Studio requires the field.
                        schema.entry("properties").or_insert_with(|| json!({}));
                    }
                    json!({
                        "type": "function",
                        "name": tool.name(),
                        "description": tool.description(),
                        "parameters": parameters,
                        "strict": tool.strict_schema()
                    })
                })
                .collect(),
        );
        if let Some(limit) = self.max_output_tokens {
            request["max_output_tokens"] = json!(limit);
        }
        if let Some((id, generation)) = context.cache_scope {
            // Route repeats consistently without exposing internal conversation identifiers.
            let mut hash = Sha256::new();
            hash.update(b"kodrik-prompt-cache-v1");
            for value in [id, generation, self.model.as_str()] {
                hash.update((value.len() as u64).to_be_bytes());
                hash.update(value.as_bytes());
            }
            request["prompt_cache_key"] = Value::String(format!("{:x}", hash.finalize()));
        }
        self.model_options(&mut request, official);
        let discovery = if chat {
            super::ToolDiscovery::Compatible
        } else {
            self.tool_discovery
        };
        super::discovery::project(&mut request, tools, discovery)?;
        if !official && tools.iter().any(|tool| tool.name() == "report_progress") {
            request["instructions"] = json!(format!("{}\nFor multi-step work use report_progress instead of the commentary channel, before the first tool call in the same batch.", context.instructions));
        }
        // Sizes only: never log prompts, tool arguments or attachment contents.
        log::debug!(
            "LLM request context: instructions_bytes={} tools_bytes={} messages_bytes={} tools_count={}",
            context.instructions.len(),
            serde_json::to_vec(&request["tools"])?.len(),
            serde_json::to_vec(&request["input"])?.len(),
            request["tools"].as_array().map_or(0, Vec::len),
        );

        // Persist an unknown attempt first: cancellation can occur after the provider accepted it.
        let charge = super::charge::Charge::current()
            .map(|charge| (charge, uuid::Uuid::new_v4().to_string(), self.identity()));
        if let Some((charge, id, model)) = &charge {
            charge
                .record(id, model, self.rates, Default::default())
                .await;
        }
        let response = if chat {
            self.chat(request, progress).await?
        } else if self.protocol == OpenAiProtocol::Websocket
            && let Some(output) = self.websocket(&request, progress).await?
        {
            output
        } else if let Some(tx) = progress {
            request["stream"] = json!(true);
            let mut stream = self.stream::<StreamEvent>("responses", &request).await?;
            loop {
                let event = stream
                    .next()
                    .await
                    .context("Response stream ended before completion")??;
                if let Some(output) = event.accept(Some(tx)).await? {
                    break output;
                }
            }
        } else {
            self.send("responses", Some(&request)).await?.json().await?
        };
        let usage = response
            .usage
            .as_ref()
            .map(ResponseUsage::generation_usage)
            .unwrap_or_default();
        log::debug!(
            "LLM token usage: input_tokens={:?} cached_tokens={:?} output_tokens={:?}",
            usage.input_tokens,
            usage.cached_tokens,
            usage.output_tokens
        );
        if let Some((charge, id, model)) = &charge {
            charge.record(id, model, self.rates, usage).await;
        }
        if self.compaction {
            response.validate_compaction()?;
        }
        if is_overflow_code(
            response
                .error
                .as_ref()
                .and_then(|e| e.get("code"))
                .and_then(|c| c.as_str()),
        ) {
            return Err(super::ContextOverflow.into());
        }
        response.validate()?;
        let mut messages = response.into_messages(&scope)?;
        super::discovery::normalize_calls(&mut messages, tools);
        Ok((messages, usage))
    }
}

#[async_trait::async_trait]
impl LlmProvider<crate::agent::llm::Kodrik> for OpenAiLlm {
    fn append_developer_note(&self, context: &mut LlmContext<'_>, note: String) {
        // Request-local notes would move past each new tool result and invalidate the WS prefix.
        if self.protocol == OpenAiProtocol::Websocket {
            context.instructions.to_mut().push_str("\n\n");
            context.instructions.to_mut().push_str(&note);
        } else {
            context.append_developer_note(note);
        }
    }

    async fn list_models(&self) -> anyhow::Result<Vec<String>> {
        self.check_access()?;
        #[derive(Deserialize)]
        struct Model {
            id: String,
            created: Option<u64>,
        }
        #[derive(Deserialize)]
        struct Models {
            data: Vec<Model>,
        }
        let Models { mut data } = self.send("models", None).await?.json().await?;
        data.sort_unstable_by(|a, b| {
            b.created
                .unwrap_or_default()
                .cmp(&a.created.unwrap_or_default())
                .then_with(|| a.id.cmp(&b.id))
        });
        let mut seen = std::collections::HashSet::new();
        Ok(data
            .iter()
            .filter(|model| seen.insert(model.id.as_str()))
            .map(|model| model.id.clone())
            .collect())
    }

    fn with_model(&self, model: &str) -> anyhow::Result<std::sync::Arc<DynProvider>> {
        anyhow::ensure!(
            !model.trim().is_empty() && !model.chars().any(char::is_control),
            "Invalid model ID"
        );
        let mut selected = self.clone();
        if selected.model != model {
            selected.rates = None;
            selected.reasoning_effort = None;
            selected.context_window_tokens = crate::config::DEFAULT_CONTEXT_WINDOW_TOKENS;
        }
        selected.model = model.into();
        Ok(std::sync::Arc::new(selected))
    }

    fn identity(&self) -> String {
        format!("openai:{}", self.model)
    }

    fn context_window_tokens(&self) -> Option<u32> {
        Some(self.context_window_tokens.get())
    }

    async fn generate_attempt(
        &self,
        context: &LlmContext<'_>,
        tools: &[&dyn Tool],
        progress: Option<&mpsc::Sender<AgentEvent>>,
    ) -> anyhow::Result<(Vec<Message>, Option<u64>)> {
        let (messages, usage) = self
            .generate_attempt_with_usage(context, tools, progress)
            .await?;
        Ok((messages, usage.input_tokens))
    }

    async fn generate(
        &self,
        context: &LlmContext<'_>,
        tools: &[&dyn Tool],
        progress: Option<&mpsc::Sender<AgentEvent>>,
    ) -> anyhow::Result<(Vec<Message>, Option<u64>)> {
        let (messages, usage) = self.generate_with_usage(context, tools, progress).await?;
        Ok((messages, usage.input_tokens))
    }

    async fn generate_attempt_with_usage(
        &self,
        context: &LlmContext<'_>,
        tools: &[&dyn Tool],
        progress: Option<&mpsc::Sender<AgentEvent>>,
    ) -> anyhow::Result<(Vec<Message>, super::GenerationUsage)> {
        self.check_access()?;
        self.generate_once(context, tools, progress)
            .await
            .map_err(|error| {
                if self.retries == 0 || !retryable(&error) {
                    return error;
                }
                super::provider::GenerationRetry {
                    limit: self.retries,
                    retry_after: http::delay(&error),
                    error,
                }
                .into()
            })
    }

    async fn generate_with_usage(
        &self,
        context: &LlmContext<'_>,
        tools: &[&dyn Tool],
        progress: Option<&mpsc::Sender<AgentEvent>>,
    ) -> anyhow::Result<(Vec<Message>, super::GenerationUsage)> {
        let mut retries = 0;
        loop {
            self.check_access()?;
            match self.generate_once(context, tools, progress).await {
                Ok(response) => return Ok(response),
                Err(error) if retries < self.retries && retryable(&error) => {
                    let delay = http::delay(&error).map_or(1 << retries, |d| d.as_secs());
                    retries += 1;
                    log::warn!("LLM request failed; retry {retries}/3 in {delay}s: {error:#}");
                    if let Some(tx) = progress {
                        let _ = tx
                            .send(AgentEvent::Retrying(format!(
                                "Request failed. Retry {retries}/3 in {delay} sec"
                            )))
                            .await;
                    }
                    // Retry only generation: completed tool calls remain in the context.
                    tokio::time::sleep(std::time::Duration::from_secs(delay)).await;
                }
                Err(error) => return Err(error),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::{
        io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
        sync::oneshot,
    };

    #[tokio::test]
    async fn responses_request_keeps_previous_turn_clock_and_recall_in_the_input_prefix() {
        use crate::agent::{ContextBuilder, session::Session};

        let builder = ContextBuilder::new("base");
        let recall = "2026-12-01\nSource: {\"session_id\":\"past\",\"generation\":\"g1\",\"message_index\":0}\nUser: An old question\nAssistant: An old answer";
        let mut saved = json!({
            "id": "clock",
            "messages": [{"User": {"content": "first"}}],
            "message_times": ["2026-11-27T10:00:00Z"],
            "recall_notes": {"0": recall}
        });
        let mut requests = Vec::new();
        for _ in 0..2 {
            let session: Session = serde_json::from_value(saved.clone()).unwrap();
            let (llm, finish, server) = streaming_server(Some(json!({
                "type": "response.completed", "response": {"output": []}
            })))
            .await;
            let (progress, _events) = mpsc::channel(32);
            finish.send(()).unwrap();
            llm.generate(&builder.build(&session), &[], Some(&progress))
                .await
                .unwrap();
            requests.push(server.await.unwrap());
            saved["messages"] = json!([
                {"User": {"content": "first"}},
                {"Assistant": {"content": "answer", "phase":"final_answer"}},
                {"User": {"content": "next"}}
            ]);
            saved["message_times"] = json!(["2026-11-27T10:00:00Z", null, "2026-11-27T11:00:00Z"]);
        }
        let first = requests[0]["input"].as_array().unwrap();
        let second = requests[1]["input"].as_array().unwrap();
        assert_eq!(requests[0]["instructions"], requests[1]["instructions"]);
        assert_eq!(
            requests[0]["prompt_cache_key"],
            requests[1]["prompt_cache_key"]
        );
        assert_eq!(first.len(), 3);
        assert_eq!(first, &second[..3]);
        assert_eq!(second.len(), 6);
        assert_eq!(second[3]["phase"], "final_answer");
        assert_eq!(second[2]["role"], "developer");
        assert_eq!(second[2]["content"], recall);
        for (index, clock, text) in [(0, "10:00:00", "first"), (4, "11:00:00", "next")] {
            assert_eq!(second[index]["role"], "developer");
            assert!(second[index]["content"].as_str().unwrap().contains(clock));
            assert_eq!(second[index + 1]["role"], "user");
            assert_eq!(second[index + 1]["content"], text);
        }
    }

    #[tokio::test]
    async fn prompt_cache_key_is_stable_for_a_conversation_and_model() {
        use crate::agent::{ContextBuilder, session::Session};

        let builder = ContextBuilder::new("base");
        let mut keys = Vec::new();
        for (id, generation, text, model) in [
            ("dialogue-a", "generation-a", "first", "test"),
            ("dialogue-a", "generation-a", "follow-up", "test"),
            ("dialogue-b", "generation-a", "first", "test"),
            ("dialogue-a", "generation-a", "first", "other-model"),
            ("dialogue-a", "generation-b", "first", "test"),
        ] {
            let session: Session = serde_json::from_value(json!({
                "id": id, "generation": generation, "messages": [{"User": {"content": text}}]
            }))
            .unwrap();
            let (llm, finish, server) = streaming_server(Some(json!({
                "type": "response.completed", "response": {"output": []}
            })))
            .await;
            let llm = llm.with_model(model).unwrap();
            let (progress, _events) = mpsc::channel(32);
            finish.send(()).unwrap();
            llm.generate(&builder.build(&session), &[], Some(&progress))
                .await
                .unwrap();
            let request = server.await.unwrap();
            let key = request["prompt_cache_key"]
                .as_str()
                .expect("conversation request must carry a prompt cache key");
            assert!(!key.is_empty() && key.len() <= 64);
            assert!(!key.contains(id) && !key.contains(generation));
            keys.push(key.to_owned());
        }
        // Preserve the v1 routing key across provider migrations.
        assert_eq!(
            keys[0],
            "5f732579c4b11bf39e330d8f3ed0f9366b857a040ba8b597c0b66916b519affb"
        );
        assert_eq!(keys[0], keys[1]);
        for other in &keys[2..] {
            assert_ne!(&keys[0], other);
        }
    }

    #[tokio::test]
    async fn changing_audit_mode_only_changes_the_final_developer_message() {
        use crate::agent::{ContextBuilder, session::Session};

        let session: Session = serde_json::from_value(json!({
            "id": "audit-cache",
            "messages": [{"User": {"content": "Inspect this"}}],
            "message_times": ["2026-11-27T10:00:00Z"]
        }))
        .unwrap();
        let builder = ContextBuilder::new("base");
        let mut requests = Vec::new();
        for mode in ["review", "read_only"] {
            let mut context = builder.build(&session);
            context.append_developer_note(format!("## Current tool audit mode\n{mode}"));
            let (llm, finish, server) = streaming_server(Some(json!({
                "type": "response.completed", "response": {"output": []}
            })))
            .await;
            let (progress, _events) = mpsc::channel(32);
            finish.send(()).unwrap();
            llm.generate(&context, &[], Some(&progress)).await.unwrap();
            let mut request = server.await.unwrap();
            let note = request["input"].as_array_mut().unwrap().pop().unwrap();
            assert_eq!(note["role"], "developer");
            assert_eq!(
                note["content"],
                format!("## Current tool audit mode\n{mode}")
            );
            assert_eq!(request["input"][1]["content"], "Inspect this");
            requests.push(request);
        }
        assert_eq!(requests[0], requests[1]);
    }

    #[tokio::test]
    async fn reasoning_effort_is_serialized_only_when_configured() {
        use axum::{Router, http::header, routing::post};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let llm = OpenAiLlm::new(
            "test",
            Some("test"),
            Some(format!("http://{}", listener.local_addr().unwrap())),
        )
        .without_retries();
        let (capture, mut requests) = mpsc::unbounded_channel();
        let app = Router::new().route(
            "/responses",
            post(move |axum::Json(body): axum::Json<serde_json::Value>| async move {
                let stream = body["stream"] == true;
                capture.send(body).unwrap();
                if stream {
                    (
                        [(header::CONTENT_TYPE, "text/event-stream")],
                        "data: {\"type\":\"response.completed\",\"response\":{\"output\":[]}}\n\n",
                    )
                } else {
                    ([(header::CONTENT_TYPE, "application/json")], "{\"output\":[]}")
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let context = LlmContext {
            instructions: "test".into(),
            messages: (&[][..]).into(),
            cache_scope: None,
            turn_clocks: Vec::new(),
        };
        let (tx, _rx) = mpsc::channel(8);

        // The default client must work for backends without reasoning support.
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            llm.generate(&context, &[], None),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(requests.try_recv().unwrap().get("reasoning").is_none());

        for (effort, expected) in [
            (None, None),
            (Some(ReasoningEffort::None), Some("none")),
            (Some(ReasoningEffort::Minimal), Some("minimal")),
            (Some(ReasoningEffort::Low), Some("low")),
            (Some(ReasoningEffort::Medium), Some("medium")),
            (Some(ReasoningEffort::High), Some("high")),
            (Some(ReasoningEffort::Xhigh), Some("xhigh")),
            (Some(ReasoningEffort::Max), Some("max")),
        ] {
            let configured = llm.clone().with_reasoning_effort(effort);
            let expected = expected.map(|effort| json!({"effort": effort}));
            for stream in [false, true] {
                tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    configured.generate(&context, &[], stream.then_some(&tx)),
                )
                .await
                .unwrap()
                .unwrap();
                let body = requests.try_recv().unwrap();
                assert_eq!(body["stream"] == true, stream);
                assert_eq!(body.get("reasoning"), expected.as_ref(), "stream={stream}");
            }
        }
        let configured = llm.with_reasoning_effort(Some(ReasoningEffort::High));
        for (model, expected) in [("test", Some(json!({"effort":"high"}))), ("other", None)] {
            configured
                .with_model(model)
                .unwrap()
                .generate(&context, &[], None)
                .await
                .unwrap();
            assert_eq!(
                requests.try_recv().unwrap().get("reasoning"),
                expected.as_ref()
            );
        }
        server.abort();
    }

    #[tokio::test]
    async fn model_selection_lists_primary_models_and_isolates_override() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let llm = OpenAiLlm::new(
            "test",
            Some("default"),
            Some(format!("http://{}", listener.local_addr().unwrap())),
        );
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(socket);
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            assert_eq!(line, "GET /models HTTP/1.1\r\n");
            loop {
                line.clear();
                reader.read_line(&mut line).await.unwrap();
                if line == "\r\n" {
                    break;
                }
            }
            let body = json!({"data": [
                {"id": "z", "created": 100},
                {"id": "a"},
                {"id": "y", "created": 200},
                {"id": "z", "created": 200},
                {"id": "b", "created": 0},
                {"id": "c", "created": 150}
            ]})
            .to_string();
            reader.get_mut().write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
        });
        assert_eq!(
            llm.list_models().await.unwrap(),
            vec!["y", "z", "c", "a", "b"]
        );
        server.await.unwrap();
        let selected = llm.with_model("chosen").unwrap();
        assert_eq!(selected.identity(), "openai:chosen");
        assert_eq!(llm.identity(), "openai:default");
        assert!(llm.with_model("  ").is_err());
    }

    #[tokio::test]
    async fn revoked_user_cannot_make_new_provider_attempts_or_background_calls() {
        let root = tempfile::tempdir().unwrap();
        let auth = crate::web::auth::AuthStore::new(root.path());
        auth.grant_test_user(7).unwrap();
        let llm = OpenAiLlm::new("test", Some("test"), Some("http://127.0.0.1:9"))
            .with_access(Some((auth.clone(), 7)));
        llm.check_access().unwrap();
        auth.revoke_user(7).unwrap();
        let context = LlmContext {
            instructions: "test".into(),
            messages: (&[] as &[Message]).into(),
            cache_scope: None,
            turn_clocks: Vec::new(),
        };
        for result in [
            llm.generate_attempt(&context, &[], None).await,
            llm.generate(&context, &[], None).await,
        ] {
            assert_eq!(
                result.unwrap_err().to_string(),
                "Access requires an invitation"
            );
        }
        auth.grant_test_user(7).unwrap();
        llm.check_access().unwrap();
    }

    #[tokio::test]
    async fn overflow_and_other_bad_requests_do_not_use_generic_retry() {
        for (code, streaming, durable) in [
            ("context_length_exceeded", false, true),
            ("invalid_request", false, true),
            ("context_length_exceeded", false, false),
            ("invalid_request", false, false),
            ("context_length_exceeded", true, true),
            ("context_length_exceeded", true, false),
        ] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let (socket, _) = listener.accept().await.unwrap();
                let mut reader = BufReader::new(socket);
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    assert!(reader.read_line(&mut line).await.unwrap() > 0);
                    if line == "\r\n" {
                        break;
                    }
                    if let Some((key, value)) = line.split_once(':')
                        && key.eq_ignore_ascii_case("content-length")
                    {
                        length = value.trim().parse::<usize>().unwrap();
                    }
                }
                reader.read_exact(&mut vec![0; length]).await.unwrap();
                let (status, kind, body) = if streaming {
                    let event = if durable {
                        json!({"type":"response.failed","response":{"error":{"code":code,"message":"bad input"}}})
                    } else {
                        json!({"type":"error","code":code,"message":"bad input"})
                    };
                    (
                        "200 OK",
                        "text/event-stream",
                        format!("data: {event}\n\ndata: [DONE]\n\n"),
                    )
                } else {
                    ("400 Bad Request","application/json",json!({"error":{"message":"bad input", "type":"invalid_request_error", "code":code}}).to_string())
                };
                reader.get_mut().write_all(format!("HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
            });
            let llm = OpenAiLlm::new("test", Some("test"), Some(format!("http://{address}")));
            let context = LlmContext {
                instructions: "rules".into(),
                messages: (&[][..]).into(),
                cache_scope: None,
                turn_clocks: Vec::new(),
            };
            let (tx, _rx) = mpsc::channel(8);
            let progress = streaming.then_some(&tx);
            let error = tokio::time::timeout(std::time::Duration::from_secs(2), async {
                if durable {
                    llm.generate_attempt(&context, &[], progress).await
                } else {
                    llm.generate(&context, &[], progress).await
                }
            })
            .await
            .expect("no hidden retry")
            .unwrap_err();
            assert!(
                error
                    .downcast_ref::<super::super::GenerationRetry>()
                    .is_none(),
                "must not retry {code}: {error:?}"
            );
            assert_eq!(
                error.is::<super::super::ContextOverflow>(),
                code == "context_length_exceeded"
            );
            server.await.unwrap();
        }
    }

    #[test]
    fn token_usage_preserves_missing_fields_and_cached_subset() {
        for (body, output, cached, total) in [
            (
                r#"{"input_tokens":100,"output_tokens":20,"total_tokens":120,"input_tokens_details":{"cached_tokens":40}}"#,
                Some(20),
                Some(40),
                Some(120),
            ),
            (r#"{"input_tokens":100}"#, None, None, None),
        ] {
            let usage: ResponseUsage = serde_json::from_str(body).unwrap();
            let usage = usage.generation_usage();
            assert_eq!(usage.input_tokens, Some(100));
            assert_eq!(usage.output_tokens, output);
            assert_eq!(usage.cached_tokens, cached);
            assert_eq!(usage.total_tokens, total);
        }
    }

    #[test]
    fn overflow_classification_never_matches_free_text_or_attachment_errors() {
        for code in [None, Some("image_too_large"), Some("invalid_request_body")] {
            let error = http::rejection(
                reqwest::StatusCode::PAYLOAD_TOO_LARGE,
                &json!({"error":{"message":"context_length_exceeded","code":code}}),
                None,
            );
            assert!(!error.is::<super::super::ContextOverflow>());
            assert!(!retryable(&error));
        }
    }

    #[tokio::test]
    async fn durable_attempt_returns_retry_after_without_hidden_retry() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(&mut socket);
            let mut length = 0;
            loop {
                let mut line = String::new();
                assert!(reader.read_line(&mut line).await.unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                if let Some((key, value)) = line.split_once(':')
                    && key.eq_ignore_ascii_case("content-length")
                {
                    length = value.trim().parse::<usize>().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).await.unwrap();
            drop(reader);
            let body =
                r#"{"error":{"message":"slow down","type":"rate_limit","param":null,"code":null}}"#;
            socket.write_all(format!("HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nRetry-After: 30\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body).as_bytes()).await.unwrap();
        });
        let llm = OpenAiLlm::new("test", Some("test"), Some(format!("http://{address}")));
        let error = llm
            .generate_attempt(
                &LlmContext {
                    instructions: "test".into(),
                    messages: (&[][..]).into(),
                    cache_scope: None,
                    turn_clocks: Vec::new(),
                },
                &[],
                None,
            )
            .await
            .unwrap_err();
        let retry = error
            .downcast_ref::<super::super::provider::GenerationRetry>()
            .unwrap();
        assert_eq!(retry.retry_after, Some(std::time::Duration::from_secs(30)));
        assert_eq!(retry.limit, 3);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn retries_generation_with_same_context_and_stops_at_limit() {
        for (streaming, recover) in [(true, true), (false, true), (true, false)] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let llm = OpenAiLlm::new(
                "test",
                Some("test"),
                Some(format!("http://{}", listener.local_addr().unwrap())),
            );
            let server = tokio::spawn(async move {
                let mut requests = Vec::new();
                for attempt in 0..4 {
                    let (socket, _) = listener.accept().await.unwrap();
                    let mut reader = BufReader::new(socket);
                    let mut length = 0;
                    loop {
                        let mut line = String::new();
                        reader.read_line(&mut line).await.unwrap();
                        if line == "\r\n" {
                            break;
                        }
                        if let Some(value) =
                            line.to_ascii_lowercase().strip_prefix("content-length:")
                        {
                            length = value.trim().parse().unwrap();
                        }
                    }
                    let mut body = vec![0; length];
                    reader.read_exact(&mut body).await.unwrap();
                    requests.push(serde_json::from_slice::<serde_json::Value>(&body).unwrap());
                    let success = recover && attempt == 3;
                    let response = json!({"output":[{"type":"message","content":[{"type":"output_text","text":"recovered"}]}],"usage":{"input_tokens":42}});
                    let (status, kind, body) = if streaming {
                        let terminal = if success {
                            json!({"type":"response.completed","response":response})
                        } else if attempt == 0 {
                            json!({"type":"response.failed","response":{"error":{"message":"provider unavailable"}}})
                        } else if attempt == 1 {
                            json!({"type":"response.created"})
                        } else {
                            json!({"type":"error","message":"provider unavailable"})
                        };
                        (
                            "200 OK",
                            "text/event-stream",
                            format!(
                                "data: {{\"type\":\"response.output_text.delta\",\"delta\":\"partial\"}}\n\ndata: {terminal}\n\ndata: [DONE]\n\n"
                            ),
                        )
                    } else if success {
                        ("200 OK", "application/json", response.to_string())
                    } else {
                        ("500 Internal Server Error", "application/json", json!({"error":{"message":"provider unavailable","type":"invalid_request_error"}}).to_string())
                    };
                    reader.get_mut().write_all(format!("HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
                }
                requests
            });
            let messages: Vec<Message> = serde_json::from_value(json!([
                {"User":{"content":"continue"}},
                {"ToolCall":{"call_id":"done","name":"exec_command","arguments":{"cmd":"echo done"}}},
                {"ToolResult":{"call_id":"done","output":{"exit_code":0}}}
            ])).unwrap();
            let (tx, mut rx) = mpsc::channel(32);
            let result = tokio::time::timeout(
                std::time::Duration::from_secs(15),
                llm.generate(
                    &LlmContext {
                        instructions: "test".into(),
                        messages: messages.as_slice().into(),
                        cache_scope: None,
                        turn_clocks: Vec::new(),
                    },
                    &[],
                    streaming.then_some(&tx),
                ),
            )
            .await
            .unwrap();
            if recover {
                let (messages, tokens) = result.unwrap();
                assert!(
                    matches!(&messages[0], Message::Assistant(message) if message.content == "recovered")
                );
                assert_eq!(tokens, Some(42));
            } else {
                assert!(
                    result
                        .unwrap_err()
                        .to_string()
                        .contains("provider unavailable")
                );
            }
            let requests = tokio::time::timeout(std::time::Duration::from_secs(1), server)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(requests.len(), 4);
            assert!(requests.iter().all(|request| request == &requests[0]));
            let mut retries = 0;
            while let Ok(event) = rx.try_recv() {
                if matches!(event, AgentEvent::Retrying(_)) {
                    retries += 1;
                }
            }
            assert_eq!(retries, if streaming { 3 } else { 0 });
        }
    }

    #[tokio::test]
    async fn retry_wait_can_be_cancelled() {
        let (llm, finish, server) = streaming_server(None).await;
        let (tx, mut rx) = mpsc::channel(32);
        finish.send(()).unwrap();
        let task = tokio::spawn(async move {
            llm.generate(
                &LlmContext {
                    instructions: "test".into(),
                    messages: (&[][..]).into(),
                    cache_scope: None,
                    turn_clocks: Vec::new(),
                },
                &[],
                Some(&tx),
            )
            .await
        });
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while !matches!(rx.recv().await.unwrap(), AgentEvent::Retrying(_)) {}
            task.abort();
            assert!(task.await.unwrap_err().is_cancelled());
        })
        .await
        .unwrap();
        server.await.unwrap();
    }

    async fn streaming_server(
        terminal: Option<serde_json::Value>,
    ) -> (
        OpenAiLlm,
        oneshot::Sender<()>,
        tokio::task::JoinHandle<serde_json::Value>,
    ) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let llm = OpenAiLlm::new(
            "test",
            Some("test"),
            Some(format!("http://{}", listener.local_addr().unwrap())),
        );
        let (finish, finished) = oneshot::channel();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(socket);
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).await.unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).await.unwrap();
            let socket = reader.get_mut();
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n").await.unwrap();
            for event in [
                json!({"type":"response.created"}),
                json!({"type":"response.reasoning_text.delta", "delta":"private reasoning"}),
                json!({"type":"response.function_call_arguments.delta", "delta":"tool arguments"}),
                json!({"type":"response.output_text.delta", "delta":"При"}),
                json!({"type":"response.refusal.delta", "delta":"вет"}),
            ] {
                socket
                    .write_all(format!("data: {event}\n\n").as_bytes())
                    .await
                    .unwrap();
            }
            finished.await.unwrap();
            if let Some(terminal) = terminal {
                socket
                    .write_all(format!("data: {terminal}\n\n").as_bytes())
                    .await
                    .unwrap();
            }
            socket.write_all(b"data: [DONE]\n\n").await.unwrap();
            serde_json::from_slice(&body).unwrap()
        });
        (llm, finish, server)
    }

    #[tokio::test]
    async fn rejects_oversized_file_history_before_loading_files_or_sending_request() {
        let messages: Vec<Message> = serde_json::from_value(json!([
            {"User":{"content":"Analyze", "files":[
                {"filename":"a.pdf","mime_type":"application/pdf","path":"/missing-a","size":20_000_000,"sha256":"unused"},
                {"filename":"b.pdf","mime_type":"application/pdf","path":"/missing-b","size":20_000_000,"sha256":"unused"},
                {"filename":"c.pdf","mime_type":"application/pdf","path":"/missing-c","size":20_000_000,"sha256":"unused"}
            ]}}
        ])).unwrap();
        let llm =
            OpenAiLlm::new("test", Some("test"), Some("http://127.0.0.1:9")).without_retries();
        let error = llm
            .generate(
                &LlmContext {
                    instructions: "test".into(),
                    messages: messages.as_slice().into(),
                    cache_scope: None,
                    turn_clocks: Vec::new(),
                },
                &[],
                None,
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("50 MB"), "{error:#}");
    }

    #[tokio::test]
    async fn sends_stored_documents_after_session_reload() {
        let dir = tempfile::tempdir().unwrap();
        let file =
            crate::agent::FileAttachment::save(dir.path(), "report.pdf", None, b"%PDF-1.7\ntest")
                .unwrap();
        let path = file.path.clone();
        let messages: Vec<Message> = serde_json::from_value(json!([
            {"User":{"content":"Summarize", "files":[file]}},
            {"User":{"content":"plain text"}}
        ]))
        .unwrap();
        let messages: Vec<Message> =
            serde_json::from_str(&serde_json::to_string(&messages).unwrap()).unwrap();
        let (llm, finish, server) = streaming_server(Some(json!({
            "type":"response.completed", "response":{"output":[]}
        })))
        .await;
        let (tx, _rx) = mpsc::channel(32);
        finish.send(()).unwrap();
        llm.generate(
            &LlmContext {
                instructions: "test".into(),
                messages: messages.as_slice().into(),
                cache_scope: None,
                turn_clocks: Vec::new(),
            },
            &[],
            Some(&tx),
        )
        .await
        .unwrap();
        let request = server.await.unwrap();
        assert_eq!(request["input"][0]["content"][1]["type"], "input_file");
        assert_eq!(request["input"][0]["content"][1]["filename"], "report.pdf");
        assert_eq!(
            request["input"][0]["content"][1]["file_data"],
            "data:application/pdf;base64,JVBERi0xLjcKdGVzdA=="
        );
        assert_eq!(request["input"][1]["content"], "plain text");
        assert!(!request.to_string().contains(path.to_str().unwrap()));
    }

    #[tokio::test]
    async fn sends_user_and_tool_images_as_content_blocks() {
        let image = json!({"data_url":"data:image/png;base64,cG5n", "width":1, "height":1});
        let messages: Vec<Message> = serde_json::from_value(json!([
            {"User":{"content":"Describe this", "images":[image.clone()]}},
            {"ToolCall":{"call_id":"image_1","name":"view_image","arguments":{"path":"screen.png"}}},
            {"ToolResult":{"call_id":"image_1","output":{"path":"screen.png"},"images":[image]}},
            {"User":{"content":"plain text"}},
            {"ToolResult":{"call_id":"old","output":{"ok":true}}}
        ])).unwrap();
        // Image bytes must survive session serialization, not rely on a file still existing.
        let messages: Vec<Message> =
            serde_json::from_str(&serde_json::to_string(&messages).unwrap()).unwrap();
        let (llm, finish, server) = streaming_server(Some(json!({
            "type":"response.completed", "response":{"output":[]}
        })))
        .await;
        let (tx, _rx) = mpsc::channel(32);
        finish.send(()).unwrap();
        llm.generate(
            &LlmContext {
                instructions: "test".into(),
                messages: messages.as_slice().into(),
                cache_scope: None,
                turn_clocks: Vec::new(),
            },
            &[],
            Some(&tx),
        )
        .await
        .unwrap();
        let request = server.await.unwrap();
        assert_eq!(request["input"][0]["content"][0]["text"], "Describe this");
        for content in [
            &request["input"][0]["content"],
            &request["input"][2]["output"],
        ] {
            assert_eq!(content[1]["type"], "input_image");
            assert_eq!(content[1]["image_url"], "data:image/png;base64,cG5n");
        }
        assert_eq!(request["input"][2]["call_id"], "image_1");
        assert_eq!(request["input"][3]["content"], "plain text");
        assert_eq!(request["input"][4]["output"], "{\"ok\":true}");
    }

    #[tokio::test]
    async fn streaming_attempt_updates_one_persisted_charge() {
        use crate::agent::session::{Session, SessionId, SqliteSessionStore};
        let directory = tempfile::tempdir().unwrap();
        let store = SqliteSessionStore::open(directory.path().into()).unwrap();
        let session = Session::new(SessionId::new("cost"));
        let child = Session::new(SessionId::new("child-cost"));
        let (llm, finish, server) = streaming_server(Some(json!({"type":"response.completed",
            "response":{"output":[],"usage":{"input_tokens":100,"output_tokens":20,"total_tokens":120,"input_tokens_details":{"cached_tokens":40}}}
        }))).await;
        let llm = llm.with_rates(Some(crate::billing::Rates {
            input_usd_per_million: Some(1.0),
            cached_input_usd_per_million: Some(0.5),
            output_usd_per_million: Some(2.0),
        }));
        use super::super::charge::{Charge, child_scope, scope};
        let parent = Charge::new(&store, &session, Some("run"), "subagent");
        let charge = child_scope(Some(parent), async {
            Charge::new(&store, &child, Some("child-run"), "chat")
        })
        .await;
        let (tx, mut rx) = mpsc::channel(32);
        let request = tokio::spawn(scope(Some(charge), async move {
            llm.generate(
                &LlmContext {
                    instructions: "test".into(),
                    messages: (&[][..]).into(),
                    cache_scope: None,
                    turn_clocks: Vec::new(),
                },
                &[],
                Some(&tx),
            )
            .await
        }));
        assert!(rx.recv().await.is_some());
        let cost = crate::billing::session_cost(&store, "cost", session.generation())
            .await
            .unwrap();
        assert_eq!(cost.calls.len(), 1);
        assert!(cost.partial);
        assert_eq!(cost.calls[0].cost_usd, None);
        finish.send(()).unwrap();
        request.await.unwrap().unwrap();
        server.await.unwrap();
        let cost = crate::billing::session_cost(&store, "cost", session.generation())
            .await
            .unwrap();
        assert_eq!(cost.calls.len(), 1);
        assert!(!cost.partial);
        assert!((cost.total_usd - 0.00012).abs() < 1e-12);
        let child_cost = crate::billing::session_cost(&store, "child-cost", child.generation())
            .await
            .unwrap();
        assert_eq!(child_cost.calls[0].id, cost.calls[0].id);
        assert_eq!(child_cost.calls[0].run_id.as_deref(), Some("child-run"));
        assert_eq!(child_cost.total_usd, cost.total_usd);
    }

    #[tokio::test]
    async fn compatible_progress_preserves_original_calls() {
        let (llm, finish, server) = streaming_server(Some(json!({
            "type":"response.completed", "response":{"output":[
                {"type":"function_call","name":"report_progress","call_id":"p","arguments":"{\"text\":\"Checking files.\"}"},
                {"type":"function_call","name":"update_plan","call_id":"a","arguments":"{}"}
            ]}
        }))).await;
        let (tx, _rx) = mpsc::channel(32);
        finish.send(()).unwrap();
        let context = LlmContext { instructions: include_str!("../progress_guidance.md").into(), messages: (&[][..]).into(), cache_scope: None, turn_clocks: Vec::new() };
        let (messages, _) = llm.generate(&context, &[&crate::agent::tools::UpdatePlanTool, &crate::agent::tools::report_progress::ReportProgress], Some(&tx)).await.unwrap();
        assert!(server.await.unwrap()["tools"].as_array().unwrap().iter().any(|t| t["name"] == "report_progress"));
        assert!(matches!(&messages[..], [Message::ToolCall(a), Message::ToolCall(c)] if a.call_id == "p" && a.arguments["text"] == "Checking files." && c.call_id == "a"));
    }

    #[tokio::test]
    async fn streams_text_before_completion_and_preserves_final_tool_calls() {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let (llm, finish, server) = streaming_server(Some(json!({
                "type":"response.completed",
                "response": {"output":[
                    {"type":"message","phase":"commentary","content":[{"type":"output_text","text":"Привет!"}]},
                    {"type":"function_call","call_id":"call_1","name":"datetime","arguments":"{\"timezone\":null}"}
                ], "usage":{"input_tokens":42}}
            }))).await;
            let (tx, mut rx) = mpsc::channel(32);
            let request = tokio::spawn(async move {
                llm.generate(&LlmContext { instructions: "test".into(), messages: (&[][..]).into(), cache_scope: None, turn_clocks: Vec::new() }, &[], Some(&tx)).await
            });
            for expected in ["При", "вет"] {
                assert!(matches!(rx.recv().await, Some(AgentEvent::TextDelta(delta)) if delta == expected));
            }
            assert!(!request.is_finished());
            finish.send(()).unwrap();
            let (messages, tokens) = request.await.unwrap().unwrap();
            assert_eq!(tokens, Some(42));
            assert_eq!(serde_json::to_value(&messages[0]).unwrap()["Assistant"]["phase"], "commentary");
            assert!(matches!(&messages[0], Message::Assistant(message) if message.content == "Привет!"));
            assert!(matches!(&messages[1], Message::ToolCall(call) if call.call_id == "call_1" && call.arguments == json!({"timezone":null})));
            assert!(rx.recv().await.is_none());
            assert_eq!(server.await.unwrap()["stream"], true);
        }).await.unwrap();
    }

    #[tokio::test]
    async fn rejects_failed_incomplete_and_truncated_streams() {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let context_error = r#"Engine protocol predict request returned 400: {"error":{"code":400,"message":"request (50012 tokens) exceeds the available context size (8192 tokens), try increasing it","type":"exceed_context_size_error","n_prompt_tokens":50012,"n_ctx":8192}}"#;
            for (terminal, expected) in [
                (None, "ended before completion"),
                (Some(json!({"type":"response.failed","response":{"error":{"message":"backend failed"}}})), "backend failed"),
                (Some(json!({"type":"response.incomplete","response":{"incomplete_details":{"reason":"max_output_tokens"}}})), "max_output_tokens"),
                (Some(json!({"type":"error","message":"stream error"})), "stream error"),
                (Some(json!({"type":"error","error":{"message":context_error,"type":"internal_error","code":"unknown","param":null},"sequence_number":2})), context_error),
            ] {
                let (llm, finish, server) = streaming_server(terminal).await;
                let (tx, _rx) = mpsc::channel(32);
                finish.send(()).unwrap();
                let error = llm.generate_once(&LlmContext { instructions: "test".into(), messages: (&[][..]).into(), cache_scope: None, turn_clocks: Vec::new() }, &[], Some(&tx)).await.unwrap_err();
                assert!(error.to_string().contains(expected), "{error:#}");
                assert!(error.to_string().starts_with("Response stream"), "{error:#}");
                server.await.unwrap();
            }
        }).await.unwrap();
    }

    #[test]
    fn accepts_provider_message_without_status() {
        let body = r#"{
            "id":"resp_02226c12be149a2f016abfb8a3e36087d2aed131930cf51fd2",
            "object":"response","created_at":1790949539,"model":"gpt-6-sol",
            "status":"completed","background":false,"error":null,
            "output":[{"id":"msg_02226c12be149a2f016abfb8a5645887d2bb6bd18cf408dcce",
                "type":"message","role":"assistant","content":[{
                    "type":"output_text","annotations":[],"logprobs":[],
                    "text":"Версия проекта изменена на 0.1.1 в Cargo.toml и Cargo.lock."
                }]}],
            "output_text":"Версия проекта изменена на 0.1.1 в Cargo.toml и Cargo.lock.",
            "usage":{"input_tokens":2623,"output_tokens":42,"total_tokens":2665,
                "input_tokens_details":{"cache_write_tokens":0,"cached_tokens":0},
                "output_tokens_details":{"reasoning_tokens":0}}
        }"#;
        let response: ResponseOutput = serde_json::from_str(body).unwrap();
        assert_eq!(
            response.usage.as_ref().map(|usage| usage.input_tokens),
            Some(2623)
        );
        let messages = response.into_messages("test").unwrap();
        assert_eq!(messages.len(), 1);
        let Message::Assistant(message) = &messages[0] else {
            panic!("expected assistant text")
        };
        assert_eq!(
            message.content,
            "Версия проекта изменена на 0.1.1 в Cargo.toml и Cargo.lock."
        );
    }

    #[test]
    fn preserves_mcp_tool_namespace_from_provider() {
        for (namespace, name, expected) in [
            (
                Some("mcp__rustrak"),
                "mcp__helper",
                "mcp__rustrak__mcp__helper",
            ),
            (
                Some("mcp__rustrak"),
                "search_issues",
                "mcp__rustrak__search_issues",
            ),
            (
                Some("mcp__rustrak"),
                "mcp__rustrak__search_issues",
                "mcp__rustrak__search_issues",
            ),
            (Some("functions"), "mcp_search", "mcp_search"),
            (
                None,
                "mcp__rustrak__search_issues",
                "mcp__rustrak__search_issues",
            ),
        ] {
            let response: ResponseOutput = serde_json::from_value(json!({"output":[{
                "type":"function_call","call_id":"call","namespace":namespace,
                "name":name,"arguments":"{\"project\":7}"
            }]}))
            .unwrap();
            let messages = response.into_messages("test").unwrap();
            let Message::ToolCall(call) = &messages[0] else {
                panic!("expected tool call")
            };
            assert_eq!(call.name, expected);
            assert_eq!(call.arguments, json!({"project":7}));
        }
    }

    #[test]
    fn preserves_tool_calls_and_rejects_malformed_payloads() {
        let body = json!({"output": [
            {"type": "reasoning", "summary": []},
            {"type": "message", "status": "completed", "content": [
                {"type": "output_text", "text": "hello "},
                {"type": "refusal", "refusal": "refusal"},
            ]},
            {"type": "function_call", "call_id": "call_1", "name": "datetime", "arguments": "{\"timezone\":null}"},
        ]});
        let response: ResponseOutput = serde_json::from_value(body).unwrap();
        let messages = response.into_messages("test").unwrap();
        assert_eq!(messages.len(), 2);
        let Message::Assistant(message) = &messages[0] else {
            panic!("expected assistant text")
        };
        assert_eq!(message.content, "hello refusal");
        let Message::ToolCall(call) = &messages[1] else {
            panic!("expected tool call")
        };
        assert_eq!(call.call_id, "call_1");
        assert_eq!(call.name, "datetime");
        assert_eq!(call.arguments, json!({"timezone": null}));

        assert!(
            serde_json::from_value::<ResponseOutput>(
                json!({"output": [{"type": "message", "content": [{"type": "output_text"}]}]})
            )
            .is_err()
        );
        assert!(serde_json::from_value::<ResponseOutput>(json!({"output": [{"type": "function_call", "call_id": "call_1", "arguments": "{}"}]})).is_err());
        let response: ResponseOutput = serde_json::from_value(json!({"output": [{"type": "function_call", "call_id": "call_1", "name": "datetime", "arguments": "invalid json"}]})).unwrap();
        assert!(response.into_messages("test").is_err());
    }
}
