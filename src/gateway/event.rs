use std::fmt;

pub(crate) const TELEGRAM_QUESTION_CALLBACK: &str = "aq:";
// Literal suffixes identify expired prompts in replies, even when Telegram omits
// the nested message's keyboard. They never authorize an answer.
pub(crate) const TELEGRAM_QUESTION_REPLY_EN: &str =
    "Choose an option or reply directly to this message with your answer.";
pub(crate) const TELEGRAM_QUESTION_REPLY_RU: &str =
    "Выберите вариант или ответьте на это сообщение своим текстом.";

pub enum Event {
    Message(IncomingMessage),
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct IncomingMessage {
    pub source: MessageSource,
    pub request_id: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) from_tui: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) async_answer_generation: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) interactive_cli: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) tui_directory: Option<String>,
    // Keep ordinary messages small inside nested runtime futures.
    #[serde(skip)]
    pub(crate) callback: Option<Box<SessionCallback>>,
    #[serde(skip)]
    pub(crate) admission:
        Option<std::sync::Arc<std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_context: Option<crate::agent::BrowserContext>,
    pub text: String,
    pub is_group: bool,
    pub guest_query_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) guest_user_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) webhook: Option<Box<serde_json::Value>>,
    pub(crate) telegram_group: Option<crate::agent::telegram_group::TelegramGroup>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) telegram_reply_to: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) telegram_sender_id: Option<u64>,
    #[serde(skip)]
    pub(crate) telegram_question_reply: Option<String>,
    // Live, access-checked Telegram update only, never restored from an inbox payload.
    #[serde(skip)]
    pub(crate) telegram_private_input: Option<Box<(i64, String)>>,
    pub images: Vec<crate::agent::Image>,
    pub files: Vec<crate::agent::file::FileAttachment>,
}

impl IncomingMessage {
    pub(crate) fn telegram_question_recipient(&self) -> Option<String> {
        if self.guest_query_id.is_some() || !self.source.interface.0.starts_with("telegram:") {
            return None;
        }
        let chat = self.source.conversation_id.parse::<i64>().ok()?;
        let sender = self.telegram_sender_id.filter(|id| *id != 0)?;
        if (self.is_group && chat < 0) || (!self.is_group && chat > 0 && sender == chat as u64) {
            Some(format!("{}:{chat}:{sender}", self.source.interface))
        } else {
            None
        }
    }

    pub(crate) fn is_telegram_question_response(&self) -> bool {
        self.telegram_question_reply.is_some()
            || self
                .callback
                .as_ref()
                .is_some_and(|callback| callback.data.starts_with(TELEGRAM_QUESTION_CALLBACK))
    }

    pub(crate) fn is_web_chat(&self) -> bool {
        self.source.interface.0 == "web" && !self.from_tui
    }

    pub(crate) fn acknowledge(&self) {
        if let Some(receipt) = &self.admission
            && let Some(sender) = receipt.lock().unwrap().take()
        {
            let _ = sender.send(());
        }
    }
    pub fn new(
        interface: InterfaceId,
        conversation_id: impl Into<String>,
        text: impl Into<String>,
    ) -> Self {
        Self {
            request_id: uuid::Uuid::new_v4().to_string(),
            from_tui: false,
            async_answer_generation: None,
            interactive_cli: false,
            tui_directory: None,
            callback: None,
            admission: None,
            source: MessageSource {
                interface,
                conversation_id: conversation_id.into(),
            },
            browser_client_id: None,
            browser_context: None,
            text: text.into(),
            is_group: false,
            guest_query_id: None,
            guest_user_id: None,
            webhook: None,
            telegram_group: None,
            telegram_reply_to: None,
            telegram_sender_id: None,
            telegram_question_reply: None,
            telegram_private_input: None,
            images: Vec::new(),
            files: Vec::new(),
        }
    }

    pub(crate) fn session_id(&self) -> crate::agent::session::SessionId {
        if let Some((first, second)) = self.guest_participants() {
            return crate::agent::session::SessionId::new(format!(
                "{}:{first}:{second}:guest",
                self.source.interface
            ));
        }
        let mut id = format!("{}:{}", self.source.interface, self.source.conversation_id);
        if self.guest_query_id.is_some() {
            if let Some(user) = self.guest_user_id {
                id.push_str(&format!(":{user}"));
            }
            id.push_str(":guest");
        }
        crate::agent::session::SessionId::new(id)
    }

    pub(crate) fn guest_participants(&self) -> Option<(u64, u64)> {
        self.guest_query_id.as_ref()?;
        if self.is_group {
            return None;
        }
        let user = self
            .guest_user_id
            .filter(|user| *user > 0 && *user <= i64::MAX as u64)?;
        let peer = self
            .source
            .conversation_id
            .parse::<u64>()
            .ok()
            .filter(|peer| *peer > 0 && *peer <= i64::MAX as u64)?;
        Some((user.min(peer), user.max(peer)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_guest_session_is_the_same_from_both_sides_and_separate_from_personal() {
        let guest = |user, chat: &str| {
            let mut message =
                IncomingMessage::new(InterfaceId("telegram:main".into()), chat, "hello");
            message.guest_query_id = Some("query".into());
            message.guest_user_id = Some(user);
            message.session_id()
        };
        assert_eq!(guest(7, "8"), guest(8, "7"));
        assert_ne!(guest(7, "8"), guest(7, "9"));
        assert_ne!(guest(7, "8"), guest(9, "8"));
        assert_ne!(
            guest(7, "8"),
            IncomingMessage::new(InterfaceId("telegram:main".into()), "8", "personal").session_id()
        );
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SessionCallback {
    pub id: String,
    pub message_id: crate::MessageId,
    pub data: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct MessageSource {
    pub interface: InterfaceId,
    pub conversation_id: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, PartialOrd, Eq, Ord)]
pub struct InterfaceId(pub String);

impl fmt::Display for InterfaceId {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.0)
    }
}
