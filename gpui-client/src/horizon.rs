//! One append-only projection (timeline or thread). Never mix their cursors.
use std::collections::{BTreeMap, HashSet};
#[cfg(target_family = "wasm")]
use wasm_bindgen::prelude::*;

struct Event {
    body: String,
    title: String,
    encoded: String,
}

#[derive(Default)]
#[cfg_attr(target_family = "wasm", wasm_bindgen)]
pub struct Journal {
    ordered: BTreeMap<u64, Event>,
    seen: HashSet<String>,
    draft: String,
    reply: Option<String>,
}

#[cfg_attr(target_family = "wasm", wasm_bindgen)]
impl Journal {
    #[cfg_attr(target_family = "wasm", wasm_bindgen(constructor))]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, seq: u64, id: String, body: String, title: String, encoded: String) {
        if !self.ordered.contains_key(&seq) && self.seen.insert(id) {
            self.ordered.insert(
                seq,
                Event {
                    body,
                    title,
                    encoded,
                },
            );
        }
    }

    pub fn matches(&self, query: &str) -> Vec<String> {
        let needle = query.trim().to_lowercase();
        self.ordered
            .values()
            .filter(|e| {
                needle.is_empty()
                    || e.body.to_lowercase().contains(&needle)
                    || e.title.to_lowercase().contains(&needle)
            })
            .map(|e| e.encoded.clone())
            .collect()
    }

    pub fn compose(&mut self, draft: String, reply: Option<String>) {
        self.draft = draft;
        self.reply = reply;
    }
    pub fn draft(&self) -> String {
        self.draft.clone()
    }
    pub fn reply(&self) -> Option<String> {
        self.reply.clone()
    }
}

#[test]
fn projection_replay_and_search() {
    let mut view = Journal::new();
    for (seq, id) in [(3, "b"), (1, "a"), (2, "b")] {
        view.insert(seq, id.into(), "Тест".into(), id.into(), id.into());
    }
    assert_eq!(view.matches("тест"), ["a", "b"]);
    assert_eq!(view.matches("B"), ["b"]);
}
