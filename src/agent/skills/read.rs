use std::{collections::BTreeMap, path::PathBuf};

use anyhow::{Context, ensure};
use serde_json::{Value, json};

use crate::agent::tools::{Tool, ToolOutput};

pub(in crate::agent) type Paths = BTreeMap<String, PathBuf>;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    pub name: String,
    pub path: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_resource_must_be_relative_and_portable() {
        let file = |path| {
            Request {
                name: "review".into(),
                path,
            }
            .file()
            .map(str::to_owned)
        };
        assert_eq!(file(None).unwrap(), "SKILL.md");
        assert_eq!(
            file(Some("./references/example.md".into())).unwrap(),
            "references/example.md"
        );
        for path in [
            "/SKILL.md",
            "../SKILL.md",
            "references/../SKILL.md",
            "C:/SKILL.md",
            "..\\SKILL.md",
            "refs/.. /SKILL.md",
            "",
        ] {
            assert!(file(Some(path.into())).is_err(), "allowed {path:?}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn server_reader_rejects_symlink_outside_skill() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let directory = root.join("review");
        std::fs::create_dir(&directory).unwrap();
        let secret = root.join("outside.txt");
        std::fs::write(&secret, "outside").unwrap();
        std::os::unix::fs::symlink(secret, directory.join("link.txt")).unwrap();
        let reader = ReadSkill(Paths::from([("review".into(), directory.join("SKILL.md"))]));
        assert!(
            reader
                .execute(json!({"name":"review","path":"link.txt"}))
                .await
                .is_err()
        );
    }
}

impl Request {
    pub fn file(&self) -> anyhow::Result<&str> {
        let path = self.path.as_deref().unwrap_or("SKILL.md");
        let path = path.strip_prefix("./").unwrap_or(path);
        ensure!(
            path.len() <= 4096
                && !path.contains(['\\', ':', '\0'])
                && path
                    .split('/')
                    .all(|part| !matches!(part, "" | "." | "..") && !part.ends_with(['.', ' '])),
            "Expected a relative skill file path using '/' without traversal"
        );
        Ok(path)
    }
}

pub(in crate::agent) struct ReadSkill(pub Paths);

#[async_trait::async_trait]
impl Tool for ReadSkill {
    fn name(&self) -> String {
        "read_skill".into()
    }
    fn description(&self) -> String {
        "Read SKILL.md by catalog name, or a supporting UTF-8 file by its relative path. Do not call again if the full, unchanged file is already in context unless explicitly asked to reread it. A shared device skill takes precedence; use server:NAME or device:NAME to pin the source. Never pass an absolute path.".into()
    }
    fn strict_schema(&self) -> bool {
        false
    }
    fn parameters(&self) -> Value {
        json!({"type":"object","properties":{"name":{"type":"string"},"path":{"type":["string","null"],"description":"Optional path relative to the skill directory, e.g. references/example.md. Defaults to SKILL.md."}},"required":["name"],"additionalProperties":false})
    }
    async fn execute(&self, arguments: Value) -> anyhow::Result<ToolOutput> {
        let request: Request = serde_json::from_value(arguments)?;
        let name = request
            .name
            .strip_prefix("server:")
            .unwrap_or(&request.name);
        if request.name.starts_with("device:") {
            anyhow::bail!("Device skill unavailable on the current connection: {name}");
        }
        super::validate_name(name)?;
        let entry = self
            .0
            .get(name)
            .context("Skill not in the server catalog")?;
        let directory = entry
            .parent()
            .context("Missing skill directory")?
            .to_path_buf();
        let file = request.file()?.to_owned();
        let path = directory.join(&file);
        let bytes = tokio::task::spawn_blocking(move || {
            let root = directory
                .ancestors()
                .last()
                .context("Missing filesystem root")?;
            crate::remote::local::read_scoped(&[root.to_path_buf()], &path, 1024 * 1024)
        })
        .await??;
        Ok(
            json!({"name":format!("server:{name}"),"path":file,"text":String::from_utf8(bytes)?})
                .into(),
        )
    }
}
