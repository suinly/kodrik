use crate::agent::{AgentEvent, LlmContext, message::Message, tools::Tool};

pub use agent_llm::{ContextOverflow, GenerationRetry, GenerationUsage};

pub use agent_llm::Provider as LlmProvider;

pub struct Kodrik;
pub type DynProvider = dyn LlmProvider<Kodrik>;

impl agent_llm::Spec for Kodrik {
    type Context<'a> = LlmContext<'a>;
    type Tool<'a> = dyn Tool + 'a;
    type Message = Message;
    type Event = AgentEvent;

    fn append_developer_note(context: &mut LlmContext<'_>, note: String) {
        context.append_developer_note(note);
    }
}
