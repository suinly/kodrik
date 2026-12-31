#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn decision_is_explicit_and_final() {
        let mut task = Task::default();
        assert!(!task.advance("approve"));
        assert!(task.advance("backup"));
        assert!(!task.advance("finish"));
        assert!(task.advance("approve"));
        assert!(!task.advance("approve"));
        assert!(task.advance("finish"));
        assert!(!task.advance("cancel"));
        assert_eq!(task, Task::Done);
    }
    #[test]
    fn cancelled_task_ignores_late_events() {
        for mut task in [Task::Backup, Task::Waiting, Task::Installing] {
            assert!(task.advance("cancel"));
            for event in ["backup", "approve", "finish", "cancel"] {
                assert!(!task.advance(event));
            }
            assert_eq!(task, Task::Cancelled);
        }
    }
    #[test]
    fn overlapping_replies_are_isolated() {
        let mut feed = Feed::default();
        let a = feed.send("one\ntwo");
        let b = feed.send("three");
        feed.append(b, "new");
        feed.append(a, "old");
        assert_eq!(feed.rows[0].text, "one\ntwo");
        assert_eq!(feed.rows[a].text, "old");
        assert_eq!(feed.rows[b].text, "new");
    }
}
#[derive(Default)]
pub struct Feed {
    pub rows: Vec<Row>,
}
pub struct Row {
    pub user: bool,
    pub text: String,
}
impl Feed {
    pub fn push(&mut self, user: bool, text: &str) {
        self.rows.push(Row {
            user,
            text: text.into(),
        });
    }
    pub fn send(&mut self, text: &str) -> usize {
        self.push(true, text);
        self.push(false, "");
        self.rows.len() - 1
    }
    pub fn append(&mut self, id: usize, chunk: &str) {
        self.rows[id].text.push_str(chunk);
    }
}
#[cfg(target_family = "wasm")]
mod preview;

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Task {
    #[default]
    Backup,
    Waiting,
    Installing,
    Done,
    Cancelled,
}
impl Task {
    pub fn advance(&mut self, event: &str) -> bool {
        use Task::*;
        *self = match (*self, event) {
            (Backup, "backup") => Waiting,
            (Waiting, "approve") => Installing,
            (Installing, "finish") => Done,
            (Backup | Waiting | Installing, "cancel") => Cancelled,
            _ => return false,
        };
        true
    }
}

pub mod horizon;
