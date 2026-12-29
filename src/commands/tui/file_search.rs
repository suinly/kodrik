use std::{
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use tokio::task::JoinHandle;

#[derive(Default)]
pub(super) struct FileSearch {
    root: Option<PathBuf>,
    pub project: String,
    scan: Option<Scan>,
    files: Option<FileIndex>,
}

// The scan owns both spellings and its cache. Replacing or dropping the
// index invalidates all rankings, even when the next query is identical.
#[derive(Default)]
struct FileIndex {
    entries: Vec<Entry>,
    last: Mutex<Option<Ranking>>,
}

struct Entry {
    path: String,
    folded: String,
}

struct Ranking {
    query: String,
    order: Arc<[usize]>,
}

// Only the visible rows need path lookups. A bare @ uses scan order directly.
pub(super) struct Matches<'a> {
    entries: &'a [Entry],
    order: Option<Arc<[usize]>>,
}

impl Matches<'_> {
    pub fn len(&self) -> usize {
        self.order
            .as_ref()
            .map_or(self.entries.len(), |order| order.len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn path(&self, index: usize) -> &str {
        let index = self.order.as_ref().map_or(index, |order| order[index]);
        &self.entries[index].path
    }
}

impl FileIndex {
    fn new(files: Vec<String>) -> Self {
        let entries = files
            .into_iter()
            .map(|path| Entry {
                folded: path.to_lowercase(),
                path,
            })
            .collect();
        Self {
            entries,
            last: Mutex::default(),
        }
    }

    fn rank(&self, query: &str) -> Arc<[usize]> {
        let query = query.replace('\\', "/").to_lowercase();
        let mut last = self.last.lock().unwrap();
        if let Some(hit) = last.as_ref()
            && hit.query == query
        {
            return Arc::clone(&hit.order);
        }
        let mut scored = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| Some((match_score(&entry.folded, &query)?, index)))
            .collect::<Vec<_>>();
        scored.sort_unstable_by_key(|&(score, index)| (score, self.entries[index].path.as_str()));
        let order: Arc<[usize]> = scored.into_iter().map(|(_, index)| index).collect();
        *last = Some(Ranking {
            query,
            order: Arc::clone(&order),
        });
        order
    }
}

struct Scan {
    canceled: Arc<AtomicBool>,
    task: JoinHandle<FileIndex>,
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
            files: Some(FileIndex::new(files)),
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
            let task =
                tokio::task::spawn_blocking(move || FileIndex::new(project_files(&root, &flag)));
            self.scan = Some(Scan { canceled, task });
        }
        false
    }

    pub fn matches(&self, query: &str) -> Option<Matches<'_>> {
        let files = self.files.as_ref()?;
        Some(Matches {
            entries: &files.entries,
            order: (!query.is_empty()).then(|| files.rank(query)),
        })
    }
}

fn match_score(path: &str, query: &str) -> Option<(u8, usize)> {
    let name = path.rsplit('/').next().unwrap_or(path);
    if name == query {
        return Some((0, 0));
    }
    if name.contains(query) {
        return Some((1, 0));
    }
    if path.contains(query) {
        return Some((2, 0));
    }
    let gaps = |text: &str| {
        let mut chars = text.chars();
        let mut skipped = 0;
        for (index, ch) in query.chars().enumerate() {
            let distance = chars.position(|candidate| candidate == ch)?;
            if index > 0 {
                skipped += distance;
            }
        }
        Some(skipped)
    };
    // shortcut: score the first subsequence; look for the best window if repeated letters hurt ranking.
    gaps(name)
        .map(|gaps| (3, gaps))
        .or_else(|| gaps(path).map(|gaps| (4, gaps)))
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

    impl Matches<'_> {
        fn paths(&self) -> Vec<&str> {
            (0..self.len()).map(|i| self.path(i)).collect()
        }
    }

    #[test]
    fn normalized_queries_share_one_ranking_including_misses() {
        let search = FileSearch::from_files(vec!["Src/Ответ.rs".into(), "Src/Other.rs".into()]);
        let first = search.matches(r"SRC\ОТВ").unwrap();
        assert_eq!(first.path(0), "Src/Ответ.rs");
        let again = search.matches("src/отв").unwrap();
        assert!(Arc::ptr_eq(
            first.order.as_ref().unwrap(),
            again.order.as_ref().unwrap()
        ));
        let missing = search.matches("absent").unwrap();
        assert!(missing.is_empty());
        let repeat = search.matches("ABSENT").unwrap();
        assert!(Arc::ptr_eq(
            missing.order.as_ref().unwrap(),
            repeat.order.as_ref().unwrap()
        ));
        let reranked = search.matches("src/отв").unwrap();
        assert!(!Arc::ptr_eq(
            first.order.as_ref().unwrap(),
            reranked.order.as_ref().unwrap()
        ));
        assert!(search.matches("").unwrap().order.is_none());
    }

    #[tokio::test]
    async fn closing_and_rescanning_drops_ranking_for_the_same_query() {
        let mut search = FileSearch::from_files(vec!["old.rs".into()]);
        assert_eq!(search.matches("rs").unwrap().len(), 1);
        search.refresh(false).await;
        assert!(search.matches("rs").is_none());
        search.files = Some(FileIndex::new(vec!["new.rs".into(), "more.rs".into()]));
        let paths = search.matches("rs").unwrap();
        assert_eq!(paths.len(), 2);
        assert_eq!(paths.path(0), "more.rs");
    }

    #[test]
    fn file_search_ranks_exact_and_compact_matches_first() {
        let search = FileSearch::from_files(
            ["a/f___l___s.rs", "b/fls-help.rs", "c/f_ls.rs", "z/fls.rs"]
                .map(str::to_owned)
                .into(),
        );
        assert_eq!(
            search.matches("FLS.RS").unwrap().paths(),
            ["z/fls.rs", "c/f_ls.rs", "b/fls-help.rs", "a/f___l___s.rs"]
        );
        assert!(search.matches("slf").unwrap().is_empty());
    }

    #[test]
    fn file_search_keeps_all_results_and_ranks_exact_matches_first() {
        let mut files = (0..6)
            .map(|i| format!("{i}/file_search.rs"))
            .collect::<Vec<_>>();
        files.push("z/flsrch.rs".into());
        let search = FileSearch::from_files(files);
        let unfiltered = search.matches("").unwrap();
        assert_eq!(unfiltered.len(), 7);
        assert_eq!(unfiltered.path(6), "z/flsrch.rs");
        let matches = search.matches("flsrch.rs").unwrap();
        assert_eq!(matches.len(), 7);
        assert_eq!(matches.path(0), "z/flsrch.rs");
    }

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
            FileSearch::from_files(files)
                .matches(r"SRC\ОТВ")
                .unwrap()
                .paths(),
            ["src/Ответ с пробелами.rs"]
        );
    }
}
