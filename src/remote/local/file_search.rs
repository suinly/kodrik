use super::*;
use serde::Deserialize;

const MAX_HITS: usize = 100;
const MAX_ENTRIES: usize = 10_000;
const MAX_FILE: usize = 1024 * 1024;
const MAX_BYTES: usize = 32 * MAX_FILE;

pub(super) fn descriptor() -> ToolDescriptor {
    ToolDescriptor {
        id: "search_files".into(),
        kind: ToolKind::SearchFiles,
        description: "Find a case-sensitive literal substring in project text or file names, without shell. Returns project-relative paths and, for text, one-based line numbers and snippets. Searches are bounded and skip hidden paths and symlinks.".into(),
        parameters: json!({"type":"object","properties":{
            "query":{"type":"string","minLength":1,"maxLength":512},
            "path":{"type":"string","description":"Optional project-relative directory"},
            "mode":{"enum":["content","name"],"default":"content"},
            "limit":{"type":"integer","minimum":1,"maximum":MAX_HITS,"default":30}
        },"required":["query"],"additionalProperties":false}),
        deferred: false,
    }
}

pub(super) fn validate_lines(args: &Value) -> anyhow::Result<()> {
    for key in ["start_line", "end_line"] {
        ensure!(
            args.get(key)
                .is_none_or(|v| v.as_u64().is_some_and(|n| n > 0)),
            "{key} must be a positive integer"
        );
    }
    ensure!(
        args["start_line"].as_u64().unwrap_or(1) <= args["end_line"].as_u64().unwrap_or(u64::MAX),
        "start_line must not exceed end_line"
    );
    Ok(())
}

pub(super) fn select_lines<'a>(text: &'a str, args: &Value) -> &'a str {
    let start = args["start_line"].as_u64().unwrap_or(1);
    let end = args["end_line"].as_u64().unwrap_or(u64::MAX);
    if start == 1 && end == u64::MAX {
        return text;
    }
    let offset = |lines: u64| {
        if lines == 0 {
            return 0;
        }
        text.match_indices('\n')
            .nth(usize::try_from(lines - 1).unwrap_or(usize::MAX))
            .map_or(text.len(), |(i, _)| i + 1)
    };
    &text[offset(start - 1)..offset(end)]
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Mode {
    #[default]
    Content,
    Name,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SearchArgs {
    query: String,
    #[serde(default)]
    path: PathBuf,
    #[serde(default)]
    mode: Mode,
    limit: Option<usize>,
}

fn visible(name: &str) -> bool {
    !name.starts_with('.') && !name.contains([':', '\\'])
}

impl SearchArgs {
    pub(super) fn parse(value: Value) -> anyhow::Result<Self> {
        let args: Self = serde_json::from_value(value)?;
        ensure!(
            !args.query.is_empty() && args.query.len() <= 512,
            "query must contain 1–512 bytes"
        );
        ensure!(
            args.limit.is_none_or(|n| (1..=MAX_HITS).contains(&n)),
            "limit must be 1–100"
        );
        ensure!(
            args.path.as_os_str().len() <= 4096
                && args.path.components().all(|c| match c {
                    Component::CurDir => true,
                    Component::Normal(name) => name.to_str().is_some_and(visible),
                    _ => false,
                }),
            "path must be a visible project-relative directory"
        );
        Ok(args)
    }

    pub(super) fn execute(
        self,
        root: &Path,
        cancelled: impl Fn() -> bool,
    ) -> anyhow::Result<Value> {
        let initial: PathBuf = self
            .path
            .components()
            .filter(|c| matches!(c, Component::Normal(_)))
            .collect();
        let mut dirs = vec![initial];
        let (mut entries, mut bytes) = (0, 0);
        let mut hits = Vec::new();
        let limit = self.limit.unwrap_or(30);
        let mut truncated = false;
        'scan: while let Some(dir) = dirs.pop() {
            if cancelled() {
                anyhow::bail!("Search interrupted");
            }
            let names = match children(root, &dir, MAX_ENTRIES - entries) {
                Ok(names) => names,
                Err(error) if entries == 0 => return Err(error),
                Err(_) => {
                    truncated = true;
                    continue;
                }
            };
            entries += names.len();
            for name in names {
                if cancelled() {
                    anyhow::bail!("Search interrupted");
                }
                if !visible(&name) {
                    continue;
                }
                let path = dir.join(&name);
                let Ok(metadata) = metadata(root, &path) else {
                    continue;
                };
                if metadata.is_dir() {
                    dirs.push(path);
                } else if metadata.is_file() {
                    let display = path
                        .components()
                        .map(|c| c.as_os_str().to_string_lossy())
                        .collect::<Vec<_>>()
                        .join("/");
                    if display.len() > 4096 {
                        truncated = true;
                        continue;
                    }
                    let mut add = |value| {
                        if hits.len() == limit {
                            truncated = true;
                            false
                        } else {
                            hits.push(value);
                            true
                        }
                    };
                    match self.mode {
                        Mode::Name if name.contains(&self.query) => {
                            if !add(json!({"path":display})) {
                                break 'scan;
                            }
                        }
                        Mode::Content if metadata.len() <= MAX_FILE as u64 => {
                            if bytes + MAX_FILE > MAX_BYTES {
                                truncated = true;
                                break 'scan;
                            }
                            let Ok(data) =
                                read_scoped(&[root.to_path_buf()], &root.join(&path), MAX_FILE)
                            else {
                                continue;
                            };
                            bytes += data.len();
                            if data.contains(&0) {
                                continue;
                            }
                            let Ok(text) = std::str::from_utf8(&data) else {
                                continue;
                            };
                            for (i, line) in text.lines().enumerate() {
                                if let Some(pos) = line.find(&self.query) {
                                    let start = line.ceil_char_boundary(pos.saturating_sub(96));
                                    let end = line.floor_char_boundary(
                                        (pos + self.query.len() + 96).min(line.len()),
                                    );
                                    if !add(
                                        json!({"path":display,"line":i+1,"snippet":&line[start..end]}),
                                    ) {
                                        break 'scan;
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            if entries == MAX_ENTRIES {
                truncated = true;
                break;
            }
        }
        Ok(json!({"matches":hits,"truncated":truncated}))
    }
}

#[cfg(unix)]
fn metadata(root: &Path, relative: &Path) -> anyhow::Result<std::fs::Metadata> {
    Ok(open_scoped_unix(root, relative, false)?.metadata()?)
}

#[cfg(unix)]
fn children(root: &Path, relative: &Path, limit: usize) -> anyhow::Result<Vec<String>> {
    use std::{ffi::CStr, os::fd::IntoRawFd};
    struct Directory(*mut libc::DIR);
    impl Drop for Directory {
        fn drop(&mut self) {
            // SAFETY: this wrapper owns the live directory stream.
            unsafe { libc::closedir(self.0) };
        }
    }
    let fd = open_scoped_unix(root, relative, true)?.into_raw_fd();
    // SAFETY: fd is an owned directory descriptor. On success the stream owns it.
    let stream = unsafe { libc::fdopendir(fd) };
    if stream.is_null() {
        let error = std::io::Error::last_os_error();
        // SAFETY: fdopendir failed without consuming fd.
        unsafe { libc::close(fd) };
        return Err(error.into());
    }
    let stream = Directory(stream);
    let mut names = Vec::new();
    for _ in 0..limit {
        // SAFETY: readdir yields a valid entry until the next call on this stream.
        let entry = unsafe { libc::readdir(stream.0) };
        if entry.is_null() {
            break;
        }
        // Count invalid UTF-8 entries too, without exposing a lossy path.
        let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) }
            .to_str()
            .unwrap_or(".");
        names.push(name.to_owned());
    }
    names.sort_unstable();
    Ok(names)
}

#[cfg(windows)]
fn metadata(root: &Path, relative: &Path) -> anyhow::Result<std::fs::Metadata> {
    Ok(pin_scoped_windows(&root.join(relative))?
        .last()
        .context("Missing path")?
        .metadata()?)
}

#[cfg(windows)]
fn children(root: &Path, relative: &Path, limit: usize) -> anyhow::Result<Vec<String>> {
    let path = root.join(relative);
    let _pinned = pin_scoped_windows(&path)?;
    let mut names = std::fs::read_dir(path)?
        .take(limit)
        .map(|entry| {
            Ok(entry?
                .file_name()
                .into_string()
                .unwrap_or_else(|_| ".".into()))
        })
        .collect::<std::io::Result<Vec<_>>>()?;
    names.sort_unstable();
    Ok(names)
}
