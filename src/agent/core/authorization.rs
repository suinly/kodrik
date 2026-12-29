use super::*;

use crate::agent::{command_audit::Permission, message::ToolCall, tools::ReplayPolicy};

impl ToolContext {
    pub(super) async fn authorize(
        &self,
        agent: &Agent,
        session: &Session,
        mut checkpoint: Option<&mut Checkpoint>,
        call: &ToolCall,
        replay: ReplayPolicy,
    ) -> anyhow::Result<Permission> {
        let Self {
            verdicts,
            audit_charge,
            ..
        } = self;
        let permission = loop {
            if !self.registry.permits_call(&call.name) {
                return Ok(Permission::ToolUnavailable);
            }
            let permission = if let Some(auditor) = &agent.command_auditor {
                if let Some(cp) = checkpoint.as_deref_mut() {
                    // Only the interactive auditor needs a borrowed slice of the reply's tools.
                    let tools: Vec<_> = self.advertised.values().map(Arc::as_ref).collect();
                    charge::scope(
                        audit_charge.clone(),
                        crate::agent::command_audit::wait_for_decision(
                            auditor,
                            cp,
                            session,
                            call,
                            agent.isolated(),
                            &tools,
                            &self.registry,
                        ),
                    )
                    .await?
                } else {
                    if verdicts
                        .get(&call.call_id)
                        .is_some_and(|verdict| verdict == "safe")
                    {
                        Permission::Allowed
                    } else {
                        Permission::Unavailable
                    }
                }
            } else {
                Permission::Allowed
            };
            let allowed = matches!(permission, Permission::Allowed);
            if allowed && let Some(cp) = checkpoint.as_deref_mut() {
                let saved = cp
                    .save(
                        session,
                        RunPhase::ExecutingTool {
                            call_id: call.call_id.clone(),
                            replay,
                        },
                        Some(ToolExecution {
                            call: call.clone(),
                            replay,
                            result: None,
                        }),
                    )
                    .await;
                if saved
                    .as_ref()
                    .is_err_and(|error| error.is::<crate::agent::command_audit::AuditChanged>())
                {
                    continue;
                }
                saved?;
            }
            break permission;
        };
        Ok(permission)
    }
}
