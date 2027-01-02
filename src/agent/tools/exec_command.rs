use super::exec_jobs::{CURRENT_EXEC_SCOPE, HOST_JOBS, is_job_call};
use crate::agent::tools::{Tool, ToolOutput};
use anyhow::Context;
use schemars::{JsonSchema, schema_for};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    io::Write,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
};

const LIVE_BYTES_PER_STREAM: usize = 2048;

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct LiveOutput {
    pub stdout: String,
    pub stderr: String,
}

#[derive(Clone, Default)]
pub(crate) struct LiveCapture(Arc<Mutex<Capture>>);

#[derive(Default)]
struct Capture {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    changed: bool,
}

tokio::task_local! {
    pub(crate) static LIVE_OUTPUT: LiveCapture;
}

impl LiveCapture {
    fn push(&self, stdout: &[u8], stderr: &[u8]) {
        fn append(buffer: &mut Vec<u8>, bytes: &[u8]) {
            let bytes = &bytes[bytes.len().saturating_sub(LIVE_BYTES_PER_STREAM)..];
            let excess = (buffer.len() + bytes.len()).saturating_sub(LIVE_BYTES_PER_STREAM);
            buffer.drain(..excess);
            buffer.extend_from_slice(bytes);
        }
        if stdout.is_empty() && stderr.is_empty() {
            return;
        }
        let mut capture = self.0.lock().unwrap();
        append(&mut capture.stdout, stdout);
        append(&mut capture.stderr, stderr);
        capture.changed = true;
    }

    pub(crate) fn snapshot(&self) -> Option<LiveOutput> {
        let mut capture = self.0.lock().unwrap();
        if !std::mem::take(&mut capture.changed) {
            return None;
        }
        Some(LiveOutput {
            stdout: String::from_utf8_lossy(&capture.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&capture.stderr).into_owned(),
        })
    }

    pub(crate) fn tail(&self) -> LiveOutput {
        let capture = self.0.lock().unwrap();
        LiveOutput {
            stdout: String::from_utf8_lossy(&capture.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&capture.stderr).into_owned(),
        }
    }
}

pub(crate) fn replace_live(output: LiveOutput) {
    let _ = LIVE_OUTPUT.try_with(|capture| {
        let mut capture = capture.0.lock().unwrap();
        let tail = |text: String| {
            let offset = text.ceil_char_boundary(text.len().saturating_sub(LIVE_BYTES_PER_STREAM));
            text.as_bytes()[offset..].to_vec()
        };
        capture.stdout = tail(output.stdout);
        capture.stderr = tail(output.stderr);
        capture.changed = true;
    });
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExecCommandArgs {
    /// Shell command: /bin/sh -c on Unix, PowerShell on Windows.
    pub(crate) cmd: String,
    /// Working directory for this call only. Null uses Kodrik's current directory,
    /// not a directory selected by cd in an earlier call. Prefer setting workdir
    /// explicitly over prefixing commands with cd.
    pub(crate) workdir: Option<String>,
    /// Positive timeout in milliseconds. Null uses 30000.
    pub(crate) timeout_ms: Option<u64>,
}

pub(crate) fn foreground_parameters() -> serde_json::Value {
    let mut schema = schema_for!(ExecCommandArgs);
    schema.insert(
        "required".into(),
        serde_json::json!(["cmd", "workdir", "timeout_ms"]),
    );
    schema.to_value()
}

pub(crate) fn parse_command(properties: serde_json::Value) -> anyhow::Result<ExecCommandArgs> {
    let args: ExecCommandArgs = serde_json::from_value(properties)?;
    anyhow::ensure!(!args.cmd.trim().is_empty(), "cmd must not be empty");
    deadline(&args)?;
    Ok(args)
}

fn deadline(args: &ExecCommandArgs) -> anyhow::Result<tokio::time::Instant> {
    let timeout_ms = args.timeout_ms.unwrap_or(30_000);
    anyhow::ensure!(timeout_ms > 0, "timeout_ms must be positive");
    tokio::time::Instant::now()
        .checked_add(Duration::from_millis(timeout_ms))
        .context("timeout_ms is too large")
}

#[derive(Default)]
pub struct ExecCommandTool;

#[async_trait::async_trait]
impl Tool for ExecCommandTool {
    fn name(&self) -> String {
        "exec_command".into()
    }

    fn description(&self) -> String {
        "Run a shell command through /bin/sh -c on Unix or PowerShell on Windows with Kodrik's process permissions. Default foreground: returns stdout/stderr (first and last 512 KiB per stream), exit_code, timeout and truncation flags, and private stdout_path/stderr_path for the full streams if truncated. Timeout defaults to 30 seconds. Set background=true to return a job_id after launch. Use exec_job on the same execution target to check, wait for or stop it. Jobs belong to this conversation and execution target, are not restored on restart, and device jobs stop when their lease ends. Foreground cancellation, job stop and timeout stop the process group. No interactive input.".into()
    }

    fn parameters(&self) -> serde_json::Value {
        let mut schema = foreground_parameters();
        schema["properties"]["cmd"]["type"] = serde_json::json!(["string", "null"]);
        schema["properties"]["background"] = serde_json::json!({"type":["boolean","null"]});
        schema["required"] = serde_json::json!(["cmd", "workdir", "timeout_ms", "background"]);
        schema
    }

    async fn execute(&self, properties: serde_json::Value) -> anyhow::Result<ToolOutput> {
        if is_job_call(&properties) {
            let scope = CURRENT_EXEC_SCOPE
                .try_with(Clone::clone)
                .context("Background commands require an active conversation")?;
            return HOST_JOBS.execute(scope, properties, None).await;
        }
        execute(properties, None).await
    }
}

pub(crate) async fn execute(
    properties: serde_json::Value,
    supervisor: Option<std::sync::Arc<crate::remote::supervisor::Supervisor>>,
) -> anyhow::Result<ToolOutput> {
    execute_until(properties, supervisor, std::future::pending())
        .await
        .map(|(output, _)| output)
}

pub(crate) async fn execute_until(
    properties: serde_json::Value,
    supervisor: Option<std::sync::Arc<crate::remote::supervisor::Supervisor>>,
    stop: impl std::future::Future<Output = ()>,
) -> anyhow::Result<(ToolOutput, bool)> {
    let mut properties = properties;
    if let Some(fields) = properties.as_object_mut() {
        for key in ["background", "job_id", "action"] {
            if fields.get(key).is_some_and(|value| {
                value.is_null() || (key == "background" && value.as_bool() == Some(false))
            }) {
                fields.remove(key);
            }
        }
    }
    run(parse_command(properties)?, supervisor, stop, None).await
}

pub(crate) async fn run(
    args: ExecCommandArgs,
    supervisor: Option<Arc<crate::remote::supervisor::Supervisor>>,
    stop: impl std::future::Future<Output = ()>,
    started: Option<tokio::sync::oneshot::Sender<()>>,
) -> anyhow::Result<(ToolOutput, bool)> {
    let deadline = deadline(&args)?;
    let background = started.is_some();
    tokio::pin!(stop);
    #[cfg(windows)]
    let supervisor = Some(match supervisor {
        Some(supervisor) => supervisor,
        None => std::sync::Arc::new(crate::remote::supervisor::Supervisor::spawn()?),
    });
    let mut command = if supervisor.is_some() {
        Command::from(crate::remote::supervisor::prepared_command(
            &args.cmd,
            std::path::Path::new(args.workdir.as_deref().unwrap_or(".")),
        ))
    } else {
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", &args.cmd])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        command.process_group(0);
        command
    };
    command.kill_on_drop(true);
    command.env("KODRIK_EXEC_PID", std::process::id().to_string());
    if let Ok(request) = crate::web::chat::WEB_REQUEST.try_with(Clone::clone) {
        command.env("KODRIK_WEB_REQUEST", request);
    }
    if let Some(home) = std::env::var_os("HOME") {
        let local_bin = std::path::PathBuf::from(home).join(".local/bin");
        if local_bin.is_dir() {
            let mut paths = vec![local_bin];
            paths.extend(std::env::split_paths(
                &std::env::var_os("PATH").unwrap_or_default(),
            ));
            command.env("PATH", std::env::join_paths(paths)?);
        }
    }
    if let Some(workdir) = &args.workdir {
        command.current_dir(workdir);
    }
    let mut stdout_output = CommandOutput::new(background)?;
    let mut stderr_output = CommandOutput::new(background)?;
    let mut child = command.spawn().context("Failed to start shell command")?;
    let pid = child.id().context("Shell has no process ID")?;
    let mut group = ProcessGroup {
        pid: Some(pid),
        supervisor: supervisor.clone(),
    };
    if let Some(supervisor) = &supervisor {
        supervisor.register_group(pid)?;
        use tokio::io::AsyncWriteExt;
        let mut gate = child.stdin.take().context("Missing launch gate")?;
        if let Some(started) = &started {
            anyhow::ensure!(!started.is_closed(), "Background launch cancelled");
            tokio::select! {
                biased;
                _ = &mut stop => anyhow::bail!("Background launch cancelled"),
                _ = tokio::time::sleep_until(deadline) => anyhow::bail!("Background launch timed out"),
                result = gate.write_all(b"GO\n") => result?,
            }
        } else {
            gate.write_all(b"GO\n").await?;
        }
    }
    let mut stdout = child.stdout.take().context("Shell stdout is unavailable")?;
    let mut stderr = child.stderr.take().context("Shell stderr is unavailable")?;
    if let Some(started) = started {
        started
            .send(())
            .map_err(|_| anyhow::anyhow!("Background launch cancelled"))?;
    }

    let collection = tokio::time::timeout_at(deadline, async {
        tokio::try_join!(
            child.wait(),
            read_limited(&mut stdout, &mut stdout_output, false),
            read_limited(&mut stderr, &mut stderr_output, true),
        )
    });
    let (result, interrupted) = tokio::select! {
        result = collection => (Some(result), false),
        _ = stop => (None, true),
    };
    let (status, timed_out) = match result {
        Some(Ok(result)) => (result.context("Failed to collect shell output")?.0, false),
        _ => {
            if supervisor.is_some() {
                group
                    .terminate()
                    .await
                    .context("Failed to terminate remote command")?;
            }
            group.stop().context("Failed to stop timed-out command")?;
            let status = child
                .wait()
                .await
                .context("Failed to reap timed-out shell")?;
            // ponytail: detached descendants can hold pipes; cap draining at 1s,
            // use OS isolation if commands must not escape their process group.
            if let Ok(result) = tokio::time::timeout(Duration::from_secs(1), async {
                tokio::try_join!(
                    read_limited(&mut stdout, &mut stdout_output, false),
                    read_limited(&mut stderr, &mut stderr_output, true),
                )
            })
            .await
            {
                result.context("Failed to collect timed-out shell output")?;
            }
            (status, !interrupted)
        }
    };
    group
        .stop()
        .context("Failed to clean up command process group")?;

    let stdout_path = stdout_output.persist_if_truncated()?;
    let stderr_path = stderr_output.persist_if_truncated()?;

    Ok((
        serde_json::json!({
            "stdout": stdout_output.text(),
            "stdout_path": stdout_path,
            "stderr_path": stderr_path,
            "stderr": stderr_output.text(),
            "exit_code": status.code(),
            "timed_out": timed_out,
            "stdout_truncated": stdout_output.truncated,
            "stderr_truncated": stderr_output.truncated,
        })
        .into(),
        interrupted,
    ))
}

// Stop the Unix process group or Windows Job Object, including descendants.
struct ProcessGroup {
    pid: Option<u32>,
    supervisor: Option<std::sync::Arc<crate::remote::supervisor::Supervisor>>,
}

impl ProcessGroup {
    async fn terminate(&mut self) -> std::io::Result<()> {
        if let Some(pid) = self.pid {
            #[cfg(unix)]
            {
                crate::remote::supervisor::signal_group(pid, libc::SIGTERM)?;
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            #[cfg(windows)]
            crate::remote::supervisor::signal_group(pid, 0)?;
        }
        Ok(())
    }

    fn stop(&mut self) -> std::io::Result<()> {
        if let Some(pid) = self.pid {
            #[cfg(unix)]
            crate::remote::supervisor::signal_group(pid, libc::SIGKILL)?;
            #[cfg(windows)]
            crate::remote::supervisor::signal_group(pid, 0)?;
            self.pid = None;
            if let Some(supervisor) = &self.supervisor {
                supervisor
                    .unregister_group(pid)
                    .map_err(std::io::Error::other)?;
            }
        }
        Ok(())
    }
}

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        if let Err(error) = self.stop() {
            log::warn!("Failed to stop command process group: {error}");
        }
    }
}

struct CommandOutput {
    file: Option<tempfile::NamedTempFile>,
    head: Vec<u8>,
    tail: VecDeque<u8>,
    truncated: bool,
}

impl CommandOutput {
    fn new(background: bool) -> std::io::Result<Self> {
        Ok(Self {
            file: if background {
                None
            } else {
                Some(
                    tempfile::Builder::new()
                        .prefix("kodrik-output-")
                        .tempfile()?,
                )
            },
            head: Vec::new(),
            tail: VecDeque::new(),
            truncated: false,
        })
    }

    fn persist_if_truncated(&mut self) -> anyhow::Result<Option<std::path::PathBuf>> {
        if !self.truncated || self.file.is_none() {
            return Ok(None);
        }
        let (_, path) = self
            .file
            .take()
            .context("Output file is unavailable")?
            .keep()
            .context("Failed to retain full command output")?;
        Ok(Some(path))
    }

    fn push(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        // Write before updating the preview so a disk error cannot silently lose output.
        // ponytail: synchronous 8 KiB writes avoid cancellation midway through a write;
        // move capture to a dedicated worker if slow temporary storage becomes a problem.
        let Some(file) = self.file.as_mut() else {
            self.tail.extend(bytes);
            if self.tail.len() > LIVE_BYTES_PER_STREAM {
                self.tail.drain(..self.tail.len() - LIVE_BYTES_PER_STREAM);
                self.truncated = true;
            }
            return Ok(());
        };
        file.write_all(bytes)?;
        const HALF_LIMIT: usize = 524_288;
        let head_count = bytes.len().min(HALF_LIMIT - self.head.len());
        self.head.extend_from_slice(&bytes[..head_count]);
        self.tail.extend(&bytes[head_count..]);
        if self.tail.len() > HALF_LIMIT {
            self.tail.drain(..self.tail.len() - HALF_LIMIT);
            self.truncated = true;
        }
        Ok(())
    }

    fn text(&self) -> String {
        let mut bytes = self.head.clone();
        if self.truncated {
            bytes.extend_from_slice(b"\n... [output truncated] ...\n");
        }
        bytes.extend(&self.tail);
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

async fn read_limited(
    mut stream: impl AsyncRead + Unpin,
    output: &mut CommandOutput,
    stderr: bool,
) -> std::io::Result<()> {
    let mut buffer = [0; 8192];
    loop {
        let count = stream.read(&mut buffer).await?;
        if count == 0 {
            break;
        }
        output.push(&buffer[..count])?;
        let bytes = &buffer[..count];
        if stderr {
            report_live(&[], bytes);
        } else {
            report_live(bytes, &[]);
        }
    }
    Ok(())
}

pub(crate) fn report_live(stdout: &[u8], stderr: &[u8]) {
    let _ = LIVE_OUTPUT.try_with(|capture| capture.push(stdout, stderr));
}

#[cfg(all(test, unix))]
mod tests {
    use crate::agent::tools::{ExecCommandTool, ExecJobTool, Tool};
    use serde_json::json;
    use std::time::Duration;

    #[tokio::test]
    async fn background_job_returns_before_exit_and_is_private_to_the_conversation() {
        use super::CURRENT_EXEC_SCOPE;
        let directory = tempfile::tempdir().unwrap();
        let session = ("dialogue".to_owned(), uuid::Uuid::new_v4().to_string());
        let started = tokio::time::timeout(
            Duration::from_secs(3),
            CURRENT_EXEC_SCOPE.scope(session.clone(), ExecCommandTool.execute(json!({
                "cmd": "printf ready; while [ ! -f release ]; do sleep 0.02; done; printf done >&2; exit 7",
                "workdir": directory.path(), "timeout_ms": 10_000, "background": true,
            }))),
        ).await.unwrap().unwrap().output;
        let id = started["job_id"].as_str().unwrap();
        let status = json!({"job_id":id,"action":"status"});
        assert!(
            CURRENT_EXEC_SCOPE
                .scope(
                    (session.0.clone(), "other generation".into()),
                    ExecJobTool.execute(status.clone())
                )
                .await
                .is_err()
        );
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let output = CURRENT_EXEC_SCOPE
                    .scope(session.clone(), ExecJobTool.execute(status.clone()))
                    .await
                    .unwrap()
                    .output;
                if output["stdout"] == "ready" {
                    assert_eq!(output["status"], "running");
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            super::HOST_JOBS
                .snapshot(&session.0, Some(&session.1))
                .active,
            1
        );
        assert_eq!(
            super::HOST_JOBS
                .snapshot(&session.0, Some("other generation"))
                .active,
            0
        );
        std::fs::write(directory.path().join("release"), "").unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while super::HOST_JOBS
                .snapshot(&session.0, Some(&session.1))
                .active
                != 0
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let output = CURRENT_EXEC_SCOPE
            .scope(
                session,
                ExecJobTool.execute(json!({"job_id":id,"action":"wait"})),
            )
            .await
            .unwrap()
            .output;
        assert_eq!(output["status"], "exited");
        assert_eq!(output["exit_code"], 7);
        assert_eq!(output["stderr"], "done");
    }

    #[tokio::test]
    async fn background_job_stop_reaps_and_timeout_keeps_only_bounded_output() {
        use super::CURRENT_EXEC_SCOPE;
        let scope = ("test".into(), uuid::Uuid::new_v4().to_string());
        CURRENT_EXEC_SCOPE.scope(scope, async {
            let started = ExecCommandTool.execute(json!({"cmd":"sleep 60","background":true})).await.unwrap().output;
            let id = &started["job_id"];
            assert!(ExecCommandTool.execute(json!({"cmd":"exit 0","job_id":id,"action":"stop"})).await.is_err());
            let stopped = ExecJobTool.execute(json!({"job_id":id,"action":"stop"})).await.unwrap().output;
            assert_eq!(stopped["status"], "stopped");
            assert_eq!(stopped["timed_out"], false);

            let started = ExecCommandTool.execute(json!({"cmd":"head -c 8192 /dev/zero | tr '\\000' x; printf end; sleep 60","background":true,"timeout_ms":600})).await.unwrap().output;
            let result = ExecJobTool.execute(json!({"job_id":started["job_id"],"action":"wait"})).await.unwrap().output;
            assert_eq!(result["status"], "timed_out");
            assert_eq!(result["stdout_truncated"], true);
            assert!(result["stdout_path"].is_null());
            let stdout = result["stdout"].as_str().unwrap();
            assert!(stdout.ends_with("end"));
            assert!(stdout.len() < 2200);
        }).await;
    }

    #[tokio::test]
    async fn executes_in_workdir_and_returns_output_and_exit_code() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("input.txt"), "hello").unwrap();
        let output = ExecCommandTool
            .execute(json!({
                "cmd": "cat input.txt; printf error >&2; exit 7",
                "workdir": directory.path(),
                "timeout_ms": null,
            }))
            .await
            .unwrap()
            .output;
        assert_eq!(output["stdout"], "hello");
        assert_eq!(output["stderr"], "error");
        assert_eq!(output["exit_code"], 7);
        assert_eq!(output["timed_out"], false);
        assert_eq!(output["stdout_truncated"], false);
        assert_eq!(output["stderr_truncated"], false);
        assert!(output["stdout_path"].is_null());
        assert!(output["stderr_path"].is_null());
        assert!(
            ExecCommandTool
                .execute(json!({"cmd": "pwd", "workdir": directory.path().join("missing")}))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn rejects_invalid_arguments_before_executing() {
        for arguments in [
            json!({"cmd": "  "}),
            json!({"cmd": "true", "timeout_ms": 0}),
            json!({"cmd": "true", "extra": true}),
        ] {
            assert!(ExecCommandTool.execute(arguments).await.is_err());
        }
    }

    #[tokio::test]
    async fn drains_and_limits_large_output_on_both_streams() {
        let output = ExecCommandTool
            .execute(json!({"cmd": "printf BEGIN; head -c 1500000 /dev/zero; printf END; { printf ERROR-BEGIN; head -c 1500000 /dev/zero; printf ERROR-END; } >&2"}))
            .await
            .unwrap().output;
        for (stream, start, end) in [
            ("stdout", "BEGIN", "END"),
            ("stderr", "ERROR-BEGIN", "ERROR-END"),
        ] {
            let (head, tail) = output[stream]
                .as_str()
                .unwrap()
                .split_once("\n... [output truncated] ...\n")
                .unwrap();
            assert!(head.starts_with(start));
            assert!(tail.ends_with(end));
            assert_eq!((head.len(), tail.len()), (524_288, 524_288));
            let path = output[format!("{stream}_path")].as_str().unwrap();
            let full = std::fs::read(path).unwrap();
            assert_eq!(full.len(), start.len() + 1_500_000 + end.len());
            assert_eq!(&full[..start.len()], start.as_bytes());
            assert!(
                full[start.len()..start.len() + 1_500_000]
                    .iter()
                    .all(|&b| b == 0)
            );
            assert_eq!(&full[start.len() + 1_500_000..], end.as_bytes());
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            std::fs::remove_file(path).unwrap();
        }
        assert_eq!(output["stdout_truncated"], true);
        assert_eq!(output["stderr_truncated"], true);
        assert_eq!(output["exit_code"], 0);
    }

    #[tokio::test]
    async fn preserves_large_output_on_timeout() {
        let output = ExecCommandTool
            .execute(json!({
                "cmd": "head -c 1500000 /dev/zero; printf END; sleep 10",
                "timeout_ms": 500,
            }))
            .await
            .unwrap()
            .output;
        assert_eq!(output["timed_out"], true);
        let path = output["stdout_path"].as_str().unwrap();
        let full = std::fs::read(path).unwrap();
        assert_eq!(full.len(), 1_500_003);
        assert!(full.ends_with(b"END"));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn removes_unpublished_capture_files_on_drop() {
        for size in [10, 1_500_000] {
            let mut output = super::CommandOutput::new(false).unwrap();
            let path = output.file.as_ref().unwrap().path().to_owned();
            output.push(&vec![0xff; size]).unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), vec![0xff; size]);
            drop(output);
            assert!(!path.exists());
        }
    }

    #[tokio::test]
    async fn timeout_stops_shell_descendants() {
        let directory = tempfile::tempdir().unwrap();
        let output = tokio::time::timeout(
            Duration::from_secs(5),
            ExecCommandTool.execute(json!({
                "cmd": "printf partial; printf diagnostic >&2; (sleep 0.3; printf leaked > marker) & wait",
                "workdir": directory.path(),
                "timeout_ms": 50,
            })),
        )
        .await
        .expect("tool must finish within its timeout")
        .unwrap().output;
        assert_eq!(output["timed_out"], true);
        assert_eq!(output["stdout"], "partial");
        assert_eq!(output["stderr"], "diagnostic");
        assert_eq!(output["exit_code"], serde_json::Value::Null);
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(!directory.path().join("marker").exists());
    }

    #[tokio::test]
    async fn cancellation_stops_shell_descendants() {
        let directory = tempfile::tempdir().unwrap();
        let arguments = json!({
            "cmd": "(sleep 0.3; printf leaked > marker) & printf ready > ready; wait",
            "workdir": directory.path(),
        });
        let task = tokio::spawn(async move { ExecCommandTool.execute(arguments).await });
        tokio::time::timeout(Duration::from_secs(5), async {
            while !directory.path().join("ready").exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(!directory.path().join("marker").exists());
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn powershell_returns_output_and_explicit_exit_status() {
        let output = execute(
            json!({"cmd": "[Console]::Write('Привет'); [Console]::Error.Write('Ошибка'); exit 7"}),
            None,
        )
        .await
        .unwrap()
        .output;
        assert_eq!(output["stdout"], "Привет");
        assert_eq!(output["stderr"], "Ошибка");
        assert_eq!(output["exit_code"], 7);
        assert_eq!(output["timed_out"], false);
    }

    #[tokio::test]
    async fn timeout_stops_powershell_and_descendants() {
        let directory = tempfile::tempdir().unwrap();
        let output = execute(json!({
            "cmd": "[Console]::Write('ready'); Start-Process powershell.exe -ArgumentList '-NoProfile -NonInteractive -Command \"Start-Sleep -Seconds 3; Set-Content marker leaked\"' -NoNewWindow -Wait",
            "workdir": directory.path(),
            "timeout_ms": 1500,
        }), None).await.unwrap().output;
        assert_eq!(output["timed_out"], true);
        tokio::time::sleep(Duration::from_secs(4)).await;
        assert!(!directory.path().join("marker").exists());
    }
}
