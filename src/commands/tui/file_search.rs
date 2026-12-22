use std::{
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use tokio::task::JoinHandle;

pub(super) const RESULT_LIMIT: usize = 6;

#[derive(Default)]
pub(super) struct FileSearch {
    root: Option<PathBuf>,
    pub project: String,
    scan: Option<Scan>,
    files: Option<Vec<String>>,
}

struct Scan {
    canceled: Arc<AtomicBool>,
    task: JoinHandle<Vec<String>>,
}

impl Drop for Scan {
    fn drop(&mut self) {
        self.canceled.store(true, Ordering::Relaxed);
    }
}

impl FileSearch {
    pub fn new(root: PathBuf) -> Self {
        let mut project = std::env::home_dir()
            .and_then(|home| root.strip_prefix(home).ok())
            .map_or_else(
                || root.display().to_string(),
                |path| format!("~/{}", path.display()),
            );
        if let Ok(output) = std::process::Command::new("git")
            .current_dir(&root)
            .args(["symbolic-ref", "--quiet", "--short", "HEAD"])
            .output()
            && output.status.success()
        {
            project.push_str(" · ");
            project.push_str(String::from_utf8_lossy(&output.stdout).trim());
        }
        Self {
            project,
            root: Some(root),
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub fn from_files(files: Vec<String>) -> Self {
        Self {
            files: Some(files),
            ..Self::default()
        }
    }

    pub fn enabled(&self) -> bool {
        self.root.is_some() || self.files.is_some()
    }

    pub async fn refresh(&mut self, open: bool) -> bool {
        if !open {
            self.scan = None;
            self.files = None;
        } else if let Some(scan) = &mut self.scan {
            if scan.task.is_finished() {
                self.files = Some((&mut scan.task).await.unwrap_or_default());
                self.scan = None;
                return true;
            }
        } else if self.files.is_none()
            && let Some(root) = self.root.clone()
        {
            let canceled = Arc::new(AtomicBool::new(false));
            let flag = Arc::clone(&canceled);
            let task = tokio::task::spawn_blocking(move || project_files(&root, &flag));
            self.scan = Some(Scan { canceled, task });
        }
        false
    }

    pub fn matches(&self, query: &str) -> Option<Vec<&str>> {
        let query = query.to_lowercase();
        Some(
            self.files
                .as_ref()?
                .iter()
                .filter(|path| query.is_empty() || path.to_lowercase().contains(&query))
                .take(RESULT_LIMIT)
                .map(String::as_str)
                .collect(),
        )
    }
}

pub(super) fn token(input: &str, cursor: usize) -> Option<(Range<usize>, &str)> {
    let before = input.get(..cursor)?;
    let start = before
        .rfind(char::is_whitespace)
        .map_or(0, |i| i + before[i..].chars().next().unwrap().len_utf8());
    let query = before[start..].strip_prefix('@')?;
    let after = &input[cursor..];
    let end = cursor + after.find(char::is_whitespace).unwrap_or(after.len());
    Some((start..end, query))
}

fn project_files(root: &Path, canceled: &AtomicBool) -> Vec<String> {
    let mut files = ignore::WalkBuilder::new(root)
        .require_git(false)
        .git_global(false)
        .build()
        .take_while(|_| !canceled.load(Ordering::Relaxed))
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_some_and(|kind| kind.is_file()))
        .filter_map(|entry| {
            let path = entry.path().strip_prefix(root).ok()?;
            let parts = path
                .components()
                .map(|part| part.as_os_str().to_str())
                .collect::<Option<Vec<_>>>()?;
            let path = parts.join("/");
            (!path.chars().any(char::is_control)).then_some(path)
        })
        .collect::<Vec<_>>();
    files.sort_unstable();
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_search_indexes_only_visible_project_files_respecting_nested_gitignore() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir(root.join("src")).unwrap();
        for (path, text) in [
            (".gitignore", "ignored.txt\n"),
            ("ignored.txt", ""),
            (".hidden", ""),
            ("src/.gitignore", "*.tmp\n!keep.tmp\n"),
            ("src/ignored.txt", ""),
            ("src/drop.tmp", ""),
            ("src/keep.tmp", ""),
            ("src/Ответ с пробелами.rs", ""),
        ] {
            std::fs::write(root.join(path), text).unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(root, root.join("link")).unwrap();
        let canceled = AtomicBool::new(false);
        let files = project_files(root, &canceled);
        assert_eq!(files, ["src/keep.tmp", "src/Ответ с пробелами.rs"]);
        assert_eq!(
            project_files(&root.join("src"), &canceled),
            ["keep.tmp", "Ответ с пробелами.rs"]
        );
        assert_eq!(
            FileSearch::from_files(files).matches("SRC/ОТВ"),
            Some(vec!["src/Ответ с пробелами.rs"])
        );
    }
}
