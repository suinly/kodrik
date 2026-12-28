//! GPT-Live client delegation. One conversation per WebRTC connection.
use serde_json::{Value, json};
use std::collections::{HashSet, VecDeque};

#[derive(Default)]
pub struct Conversation {
    fragments: VecDeque<Fragment>,
    bytes: usize,
    seen: HashSet<String>,
    last_offset: Option<u64>,
}

struct Fragment {
    user: bool,
    start: u64,
    end: u64,
    text: String,
}

impl Fragment {
    // Timed fragments occupy [start, end). A fragment spanning a boundary
    // belongs to the first request only, even when the words overlap.
    fn included(&self, at: u64) -> bool {
        self.start < at || (self.start == at && self.end == self.start)
    }
}

pub struct Delegation {
    pub id: String,
    offset: u64,
    previous: Option<u64>,
}

impl Conversation {
    pub fn receive(&mut self, event: &Value) -> Option<Delegation> {
        let user = match event["type"].as_str()? {
            "session.input_transcript.delta" => true,
            "session.output_transcript.delta" => false,
            "session.delegation.created" if event["delegation"]["target"] == "client" => {
                let id = event["delegation"]["id"].as_str()?;
                let offset = event["offset_ms"].as_u64()?;
                // Never evict an ID: replay must stay impossible until disconnect.
                if self.seen.len() >= 4096
                    || id.is_empty()
                    || id.len() > 256
                    || !self.seen.insert(id.into())
                {
                    return None;
                }
                let previous = self.last_offset;
                self.last_offset = Some(offset.max(previous.unwrap_or(0)));
                return Some(Delegation {
                    id: id.into(),
                    offset,
                    previous,
                });
            }
            _ => return None,
        };
        let start = event["start_ms"].as_u64()?;
        let text = event["delta"].as_str()?;
        if text.is_empty() {
            return None;
        }
        let end = event["end_ms"].as_u64().unwrap_or(start);
        if end < start {
            return None;
        }
        let index = self.fragments.partition_point(|f| f.start <= start);
        self.fragments.insert(
            index,
            Fragment {
                user,
                start,
                end,
                text: text.into(),
            },
        );
        self.bytes += text.len();
        while self.bytes > 12_000 || self.fragments.len() > 512 {
            self.bytes -= self.fragments.pop_front().unwrap().text.len();
        }
        None
    }

    /// Include speech already received locally without rewriting the server event.
    pub fn include_received(&mut self, job: &mut Delegation) {
        if let Some(last) = self.fragments.iter().rev().find(|f| f.user) {
            // A server offset ahead of transcription must not swallow a late continuation.
            job.offset = last.end.max(job.previous.unwrap_or(0));
            self.last_offset = Some(job.offset);
        }
    }

    /// Extend an active delegation with settled speech, without inventing a new delegation ID.
    pub fn continuation(&mut self, offset: u64) -> Option<String> {
        let previous = self.last_offset?;
        if offset <= previous {
            return None;
        }
        let prompt = self.prompt(&Delegation {
            id: String::new(),
            offset,
            previous: Some(previous),
        })?;
        self.last_offset = Some(offset);
        Some(prompt)
    }

    /// Only caller speech since the previous delegation can authorize a shortcut.
    pub fn current_speech(&self, job: &Delegation) -> String {
        self.fragments
            .iter()
            .filter(|part| {
                part.user
                    && part.included(job.offset)
                    && job.previous.is_none_or(|at| !part.included(at))
            })
            .map(|part| part.text.as_str())
            .collect()
    }

    /// Build after a short grace period for late transcript deltas. Use
    /// session time, separating earlier dialogue from the current request.
    pub fn prompt(&self, job: &Delegation) -> Option<String> {
        let mut lines: Vec<(&str, bool, String)> = Vec::new();
        for part in self
            .fragments
            .iter()
            .filter(|part| part.included(job.offset))
        {
            let role = if part.user { "user" } else { "assistant" };
            let current = job.previous.is_none_or(|at| !part.included(at));
            if let Some((last, recent, text)) = lines.last_mut()
                && *last == role
                && *recent == current
            {
                text.push_str(&part.text);
            } else {
                lines.push((role, current, part.text.clone()));
            }
        }
        if !lines
            .iter()
            .any(|(role, current, text)| *role == "user" && *current && !text.trim().is_empty())
        {
            return None;
        }
        let messages: Vec<_> = lines
            .into_iter()
            .map(|(role, current, text)| json!({ "role":role, "current":current, "text":text }))
            .collect();
        Some(json!({"voice_transcript": messages}).to_string())
    }
}

pub fn commentary(id: &str, content: &str) -> Value {
    // At most 500 UTF-8 bytes keeps even byte-level tokenization within the append limit.
    let content = if content.len() > 500 {
        format!("{}…", &content[..content.floor_char_boundary(497)])
    } else {
        content.to_owned()
    };
    json!({"type":"session.commentary.append", "delegation_id":id, "content":content})
}
