//! One call per client connection. The host owns authentication, media and grants.
pub use agent_realtime::live::commentary;
use agent_realtime::live::{Conversation, Delegation};
use serde_json::{Value, json};
use std::{collections::VecDeque, time::Duration};
use tokio::time::{Instant, timeout};

#[derive(Default)]
pub struct Call {
    conversation: Conversation,
    pending: VecDeque<(Instant, Delegation)>,
}

pub struct Job {
    pub id: String,
    pub prompt: Option<String>,
}

impl Call {
    /// Voice events never authorize local actions. Return a status for the client.
    pub fn receive(&mut self, event: &Value) -> Option<Value> {
        let task = self.conversation.receive(event)?;
        if self.pending.len() >= 4 {
            return Some(commentary(
                &task.id,
                "The agent is busy. Please ask again later.",
            ));
        }
        // Transcript fragments may arrive after the corresponding delegation.
        self.pending
            .push_back((Instant::now() + Duration::from_millis(400), task));
        Some(json!({"type":"working"}))
    }
    pub fn deadline(&self) -> Option<Instant> {
        self.pending.front().map(|(at, _)| *at)
    }
    pub fn take_ready(&mut self) -> Option<Job> {
        if self.deadline()? > Instant::now() {
            return None;
        }
        let (_, task) = self.pending.pop_front()?;
        Some(Job {
            prompt: self.conversation.prompt(&task),
            id: task.id,
        })
    }
    /// Drop queued work but preserve replay protection. Drop the running future too.
    pub fn cancel(&mut self) {
        self.pending.clear();
    }
}

impl Job {
    /// The delegate is supplied by the host and may borrow its existing session.
    pub async fn run<F, E>(self, delegate: impl FnOnce(String) -> F) -> (String, String)
    where
        F: Future<Output = Result<String, E>>,
    {
        let result = match self.prompt {
            None => "Please ask the caller to repeat the request.".to_owned(),
            Some(prompt) => match timeout(Duration::from_secs(90), delegate(prompt)).await {
                Ok(Ok(text)) if !text.trim().is_empty() => text,
                _ => "Kodrik could not verify the result. Do not claim success.".to_owned(),
            },
        };
        (self.id, result)
    }
}

pub fn session_offer(sdp: &str, model: &str) -> Value {
    json!({
        "session": {
            "model":model,
            "instructions": "You are Kodrik. Speak concisely in the user's language. Delegate requests involving complex reasoning to the local Kodrik agent. Use only currently shared video for visual questions. Delegate window clicks, typing and scrolling for local confirmation. Delegate profile questions and Mac output mute requests. Never assume permissions. Mac output changes need a local click. Ask when uncertain. Never report success before the agent confirms it.",
            "delegation":{"type":"client"}
        },
        "transport":{"type":"webrtc","sdp":sdp}
    })
}

pub fn voice_offer(sdp: &str, mut video: bool) -> bool {
    let mut lines = sdp.lines();
    if lines.next() != Some("v=0") {
        return false;
    }
    let mut audio = false;
    for line in lines {
        if line.contains('\r') || line.trim_start() != line {
            return false;
        }
        if line.starts_with("m=audio ") {
            audio = true;
        } else if video && line.starts_with("m=video ") {
            video = false;
        } else if line.starts_with("m=") && !line.starts_with("m=application ") {
            return false;
        }
    }
    audio
}
