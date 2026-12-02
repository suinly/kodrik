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

#[derive(Default)]
pub struct ExecCommandTool;

#[async_trait::async_trait]
impl Tool for ExecCommandTool {
    fn name(&self) -> String {
        "exec_command".into()
    }

    fn description(&self) -> String {
        "Run a shell command through /bin/sh -c on Unix or PowerShell on Windows with Kodrik's process permissions. Returns stdout, stderr, exit_code (null if signaled), timed_out, stdout_truncated and stderr_truncated. Retains the first and last 512 KiB per stream with a marker when the middle is omitted. Full raw output of truncated streams is saved in private temporary files, returned as stdout_path/stderr_path (null for untruncated streams). Read sections with sed or tail through exec_command; files remain until removed or the OS cleans its temporary directory. Timeout defaults to 30 seconds; returns captured output on timeout. Timeout and cancellation stop the process group. No interactive input or persistent sessions.".into()
    }

    fn parameters(&self) -> serde_json::Value {
        let mut schema = schema_for!(ExecCommandArgs);
        // OpenAI strict mode requires nullable fields to be present as well.
        schema.insert(
            "required".into(),
            serde_json::json!(["cmd", "workdir", "timeout_ms"]),
        );
        schema.to_value()
    }

    async fn execute(&self, properties: serde_json::Value) -> anyhow::Result<ToolOutput> {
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
    let args: ExecCommandArgs = serde_json::from_value(properties)?;
    anyhow::ensure!(!args.cmd.trim().is_empty(), "cmd must not be empty");
    let timeout_ms = args.timeout_ms.unwrap_or(30_000);
    anyhow::ensure!(timeout_ms > 0, "timeout_ms must be positive");
    let deadline = tokio::time::Instant::now()
        .checked_add(Duration::from_millis(timeout_ms))
        .context("timeout_ms is too large")?;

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
    let mut stdout_output = CommandOutput::new()?;
    let mut stderr_output = CommandOutput::new()?;
    let mut child = command.spawn().context("Failed to start shell command")?;
    let pid = child.id().context("Shell has no process ID")?;
    let mut group = ProcessGroup {
        pid: Some(pid),
        supervisor: supervisor.clone(),
    };
    if let Some(supervisor) = &supervisor {
        supervisor.register_group(pid)?;
        use tokio::io::AsyncWriteExt;
        child
            .stdin
            .take()
            .context("Missing launch gate")?
            .write_all(b"GO\n")
            .await?;
    }
    let mut stdout = child.stdout.take().context("Shell stdout is unavailable")?;
    let mut stderr = child.stderr.take().context("Shell stderr is unavailable")?;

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
    fn new() -> std::io::Result<Self> {
        Ok(Self {
            file: Some(
                tempfile::Builder::new()
                    .prefix("kodrik-output-")
                    .tempfile()?,
            ),
            head: Vec::new(),
            tail: VecDeque::new(),
            truncated: false,
        })
    }

    fn persist_if_truncated(&mut self) -> anyhow::Result<Option<std::path::PathBuf>> {
        if !self.truncated {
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
        self.file
            .as_mut()
            .expect("capture file exists while reading")
            .write_all(bytes)?;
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
    use crate::agent::tools::{ExecCommandTool, Tool};
    use serde_json::json;
    use std::time::Duration;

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
            let mut output = super::CommandOutput::new().unwrap();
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
