use crate::agent::{message::ToolOutput, session::SessionId, tools::exec_command::LiveOutput};
use anyhow::ensure;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use uuid::Uuid;

pub(crate) const MAX_FRAME_BYTES: usize = 256 * 1024;
pub(crate) const MAX_CHUNK_BYTES: usize = 64 * 1024;
pub(crate) const MAX_OUTPUT_BYTES: usize = 16 * 1024 * 1024;
// Advertised only by gateways that accept ExecPreview. Strict v1 Hello/Welcome stay unchanged.
pub(crate) const LIVE_PREVIEW_HEADER: &str = "x-kodrik-exec-preview";
pub(super) const PREVIEW_INTERVAL: std::time::Duration = std::time::Duration::from_millis(150);
const MAX_PREVIEW_STREAM_BYTES: usize = 8 * 1024;
const MAX_PREVIEW_ID_BYTES: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EnvironmentKey {
    pub connection_id: Uuid,
    pub generation: Uuid,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EnvironmentManifest {
    pub label: String,
    pub project_root: String,
    pub tools: Vec<ToolDescriptor>,
    pub skills: Vec<SkillDescriptor>,
    pub project_instructions: Option<ProjectInstructions>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ToolDescriptor {
    pub id: String,
    pub kind: ToolKind,
    pub description: String,
    pub parameters: Value,
    pub deferred: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ToolKind {
    Exec,
    Patch,
    Image,
    ReadFile,
    SearchFiles,
    Mcp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SkillDescriptor {
    pub id: String,
    pub name: String,
    pub description: String,
    pub path: String,
    pub content_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProjectInstructions {
    pub path: String,
    pub content: String,
    pub content_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Invocation {
    pub environment: EnvironmentKey,
    pub session_id: SessionId,
    pub run_id: String,
    pub call_id: String,
    pub tool_id: String,
    pub arguments: Value,
    pub deadline: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum OperationState {
    NotSent,
    Accepted,
    Running,
    Completed,
    Stopped,
    Unknown,
    Rejected,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OperationReceipt {
    pub invocation: Invocation,
    pub arguments_hash: String,
    pub state: OperationState,
    pub result: Option<ToolOutput>,
}

/// Ephemeral cumulative tails, never receipt evidence or input to the model.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExecPreview {
    pub environment: EnvironmentKey,
    pub run_id: String,
    pub call_id: String,
    pub output: LiveOutput,
}

impl ExecPreview {
    pub(super) fn supported_call(call: &Invocation) -> bool {
        call.tool_id == "exec_command" && Self::bounded_ids(&call.run_id, &call.call_id)
    }

    pub(super) fn new(call: &Invocation, mut output: LiveOutput) -> Self {
        for stream in [&mut output.stdout, &mut output.stderr] {
            let start =
                stream.ceil_char_boundary(stream.len().saturating_sub(MAX_PREVIEW_STREAM_BYTES));
            stream.drain(..start);
        }
        Self {
            environment: call.environment.clone(),
            run_id: call.run_id.clone(),
            call_id: call.call_id.clone(),
            output,
        }
    }

    fn bounded_ids(run_id: &str, call_id: &str) -> bool {
        run_id.len() <= MAX_PREVIEW_ID_BYTES && call_id.len() <= MAX_PREVIEW_ID_BYTES
    }

    pub(super) fn validate(&self) -> anyhow::Result<()> {
        ensure!(
            Self::bounded_ids(&self.run_id, &self.call_id),
            "Preview identity exceeds limit"
        );
        ensure!(
            self.output.stdout.len() <= MAX_PREVIEW_STREAM_BYTES
                && self.output.stderr.len() <= MAX_PREVIEW_STREAM_BYTES,
            "Preview output exceeds limit"
        );
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EnvironmentStatus {
    pub session_id: SessionId,
    pub environment: Option<EnvironmentKey>,
    pub label: String,
    pub project_root: String,
    pub state: String,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum ClientFrame {
    Hello {
        session_id: SessionId,
        manifest: EnvironmentManifest,
    },
    Heartbeat {
        environment: EnvironmentKey,
    },
    Receipt {
        receipt: OperationReceipt,
    },
    ExecPreview {
        preview: ExecPreview,
    },
    ResultChunk {
        environment: EnvironmentKey,
        run_id: String,
        call_id: String,
        arguments_hash: String,
        sequence: u32,
        final_chunk: bool,
        data: Vec<u8>,
    },
    Close {
        environment: EnvironmentKey,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum ServerFrame {
    Welcome {
        environment: EnvironmentKey,
        heartbeat_seconds: u64,
        lease_seconds: u64,
    },
    Invoke {
        invocation: Invocation,
    },
    Cancel {
        environment: EnvironmentKey,
        run_id: String,
        call_id: String,
    },
    ReceiptAck {
        environment: EnvironmentKey,
        run_id: String,
        call_id: String,
        arguments_hash: String,
    },
    HeartbeatAck {
        environment: EnvironmentKey,
    },
    Revoke {
        environment: EnvironmentKey,
        reason: String,
    },
    Error {
        message: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RemoteChatSnapshot {
    pub session_id: SessionId,
    pub revision: i64,
    pub environment_revision: u64,
    pub messages: Vec<Value>,
    pub previous_cursor: Option<String>,
    pub run: Option<Value>,
    pub versions: Value,
    pub environment: Option<EnvironmentStatus>,
}

pub(crate) const MAX_IMAGE_COMMAND_BYTES: usize = 56 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum ChatCommand {
    Models,
    SetModel {
        model: Option<String>,
    },
    Send {
        request_id: Uuid,
        text: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        follow_up: bool,
    },
    SendImages {
        request_id: Uuid,
        text: String,
        images: Vec<crate::agent::Image>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        follow_up: bool,
    },
    SubmissionStatus {
        request_id: Uuid,
    },
    RecallQueued {
        request_id: Uuid,
    },
    AnswerQuestion {
        question_id: Uuid,
        answer: crate::agent::tools::ask_user::Answer,
    },
    Stop,
    New,
    Select {
        session_id: SessionId,
    },
    Edit {
        request_id: Uuid,
        user_turn: usize,
        text: String,
    },
    SelectVersion {
        session_id: SessionId,
        user_turn: usize,
    },
    DecideApproval {
        approval_id: String,
        allow: bool,
    },
    TrustApproval {
        approval_id: String,
    },
    SetAuditMode {
        mode: String,
    },
}

#[test]
fn chat_send_follow_up_is_optional_on_the_wire() {
    use serde_json::json;

    let request_id = Uuid::new_v4();
    for legacy in [
        json!({"kind":"send", "request_id":request_id, "text":"hello"}),
        json!({"kind":"send_images", "request_id":request_id, "text":"hello", "images":[]}),
    ] {
        let command = serde_json::from_value::<ChatCommand>(legacy.clone()).unwrap();
        assert!(matches!(
            command,
            ChatCommand::Send {
                follow_up: false,
                ..
            } | ChatCommand::SendImages {
                follow_up: false,
                ..
            }
        ));
        assert_eq!(serde_json::to_value(command).unwrap(), legacy);

        let mut queued = legacy;
        queued["follow_up"] = json!(true);
        let command = serde_json::from_value::<ChatCommand>(queued.clone()).unwrap();
        assert_eq!(serde_json::to_value(command).unwrap(), queued);
    }
}

// Remote paths describe the device filesystem, not the gateway's filesystem.
fn is_absolute_device_path(path: &str) -> bool {
    fn drive_root(path: &str, separator: impl Fn(u8) -> bool) -> bool {
        matches!(path.as_bytes(), [drive, b':', sep, ..] if drive.is_ascii_alphabetic() && separator(*sep))
    }

    fn unc_root(path: &str, separator: impl Fn(char) -> bool) -> bool {
        let mut parts = path.split(separator);
        let valid = |part: &str| !matches!(part, "" | "." | ".." | "?");
        parts.next().is_some_and(valid) && parts.next().is_some_and(valid)
    }

    if path.contains('\0') {
        return false;
    }
    if let Some(path) = path.strip_prefix(r"\\?\") {
        return drive_root(path, |c| c == b'\\')
            || path
                .strip_prefix(r"UNC\")
                .is_some_and(|path| unc_root(path, |c| c == '\\'))
            || path.strip_prefix("Volume{").is_some_and(|path| {
                path.split_once(r"}\")
                    .is_some_and(|(id, _)| Uuid::parse_str(id).is_ok())
            });
    }
    path.starts_with('/')
        || drive_root(path, |c| matches!(c, b'\\' | b'/'))
        || path
            .strip_prefix(r"\\")
            .is_some_and(|path| unc_root(path, |c| matches!(c, '\\' | '/')))
}

pub(crate) fn validate_manifest(manifest: &EnvironmentManifest) -> anyhow::Result<()> {
    ensure!(
        serde_json::to_vec(manifest)?.len() <= MAX_FRAME_BYTES,
        "Manifest exceeds 256 KiB"
    );
    ensure!(
        manifest.tools.len() <= 256 && manifest.skills.len() <= 64,
        "Too many capabilities"
    );
    ensure!(!manifest.label.trim().is_empty(), "Missing device label");
    ensure!(
        is_absolute_device_path(&manifest.project_root),
        "Project root must be absolute"
    );
    let mut ids = HashSet::new();
    for tool in &manifest.tools {
        ensure!(
            valid_id(&tool.id) && ids.insert(&tool.id),
            "Invalid or duplicate tool ID"
        );
        ensure!(tool.parameters.is_object(), "Tool schema must be an object");
    }
    ids.clear();
    for skill in &manifest.skills {
        ensure!(
            valid_id(&skill.id) && ids.insert(&skill.id),
            "Invalid or duplicate skill ID"
        );
        ensure!(
            is_absolute_device_path(&skill.path),
            "Skill path must be absolute"
        );
        ensure!(valid_hash(&skill.content_hash), "Invalid skill hash");
    }
    if let Some(project) = &manifest.project_instructions {
        ensure!(
            project.content.len() <= 64 * 1024,
            "Project instructions exceed 64 KiB"
        );
        ensure!(
            is_absolute_device_path(&project.path),
            "Instructions path must be absolute"
        );
        ensure!(
            valid_hash(&project.content_hash),
            "Invalid instructions hash"
        );
    }
    Ok(())
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

pub(crate) fn valid_hash(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(crate) fn arguments_hash(arguments: &Value) -> anyhow::Result<String> {
    fn canonical(value: &Value) -> Value {
        match value {
            Value::Object(fields) => {
                let mut keys: Vec<_> = fields.keys().collect();
                keys.sort();
                Value::Object(
                    keys.into_iter()
                        .map(|key| (key.clone(), canonical(&fields[key])))
                        .collect(),
                )
            }
            Value::Array(values) => Value::Array(values.iter().map(canonical).collect()),
            other => other.clone(),
        }
    }
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&canonical(arguments))?)
    ))
}

pub(crate) trait WireFrame: Serialize + DeserializeOwned {
    fn validate(&self) -> anyhow::Result<()>;
}

impl WireFrame for ClientFrame {
    fn validate(&self) -> anyhow::Result<()> {
        match self {
            Self::Hello { manifest, .. } => validate_manifest(manifest)?,
            Self::ExecPreview { preview } => preview.validate()?,
            Self::ResultChunk {
                data,
                arguments_hash,
                ..
            } => {
                ensure!(data.len() <= MAX_CHUNK_BYTES, "Chunk exceeds 64 KiB");
                ensure!(valid_hash(arguments_hash), "Invalid arguments hash");
            }
            Self::Receipt { receipt } => {
                ensure!(
                    valid_hash(&receipt.arguments_hash),
                    "Invalid arguments hash"
                );
                if let Some(result) = &receipt.result {
                    ensure!(
                        serde_json::to_vec(result)?.len() <= MAX_OUTPUT_BYTES,
                        "Output exceeds 16 MiB"
                    );
                }
            }
            _ => {}
        }
        Ok(())
    }
}

impl WireFrame for ServerFrame {
    fn validate(&self) -> anyhow::Result<()> {
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope<T> {
    version: u8,
    frame: T,
}

pub(crate) fn encode_frame<T: WireFrame>(frame: &T) -> anyhow::Result<Vec<u8>> {
    frame.validate()?;
    let bytes = serde_json::to_vec(&Envelope { version: 1, frame })?;
    ensure!(bytes.len() <= MAX_FRAME_BYTES, "Frame exceeds 256 KiB");
    Ok(bytes)
}

pub(crate) fn decode_frame<T: WireFrame>(bytes: &[u8]) -> anyhow::Result<T> {
    ensure!(bytes.len() <= MAX_FRAME_BYTES, "Frame exceeds 256 KiB");
    let envelope: Envelope<T> = serde_json::from_slice(bytes)?;
    ensure!(envelope.version == 1, "Unsupported remote protocol version");
    envelope.frame.validate()?;
    Ok(envelope.frame)
}
