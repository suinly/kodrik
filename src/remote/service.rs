use super::{protocol::*, transport::Peer};
use crate::{
    agent::session::{SessionId, SessionStore, SqliteSessionStore},
    agent::tools::exec_command::{LIVE_OUTPUT, replace_live},
    web::auth::{AuthStore, devices::DeviceIdentity},
};
use anyhow::ensure;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{Mutex, watch},
    time::Instant,
};
use uuid::Uuid;

pub(crate) const HEARTBEAT: Duration = Duration::from_secs(5);
pub(crate) const LEASE: Duration = Duration::from_secs(15);

struct Binding {
    device: Uuid,
    key: EnvironmentKey,
    manifest: EnvironmentManifest,
    expires: Instant,
    peer: Option<Arc<super::transport::Peer>>,
    scope_lease: Arc<super::tools::ScopeLease>,
}

impl Drop for Binding {
    fn drop(&mut self) {
        self.scope_lease.revoke();
    }
}

pub(crate) struct EnvironmentService {
    store: SqliteSessionStore,
    auth: AuthStore,
    account: Option<u64>,
    bindings: Mutex<HashMap<SessionId, Binding>>,
    // Display evidence only: retired keys never enter authorize/invoke/heartbeat.
    retired: Mutex<VecDeque<EnvironmentStatus>>,
    revision: watch::Sender<u64>,
    closed: AtomicBool,
}

impl EnvironmentService {
    pub(crate) fn new(store: SqliteSessionStore, auth: AuthStore, account: Option<u64>) -> Self {
        Self {
            store,
            auth,
            account,
            bindings: Mutex::new(HashMap::new()),
            retired: Mutex::new(VecDeque::new()),
            revision: watch::channel(0).0,
            closed: AtomicBool::new(false),
        }
    }

    fn changed(&self) {
        self.revision
            .send_modify(|revision| *revision = revision.wrapping_add(1));
    }

    async fn remember(&self, session: &SessionId, binding: &Binding, reason: &str) {
        let mut retired = self.retired.lock().await;
        retired.retain(|status| status.session_id != *session);
        retired.push_back(EnvironmentStatus {
            session_id: session.clone(),
            environment: Some(binding.key.clone()),
            label: binding.manifest.label.clone(),
            project_root: binding.manifest.project_root.clone(),
            state: "disconnected".into(),
            reason: Some(reason.chars().take(1024).collect()),
        });
        while retired.len() > 64 {
            retired.pop_front();
        }
    }

    pub(crate) fn revisions(&self) -> watch::Receiver<u64> {
        self.revision.subscribe()
    }

    // Weak ownership ensures the maintenance task cannot keep a gateway alive.
    pub(crate) fn monitor(self: &Arc<Self>, mut shutdown: watch::Receiver<bool>) {
        let service = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = async { let _ = shutdown.wait_for(|stopped| *stopped).await; } => {
                        if let Some(service) = service.upgrade() { service.close().await; }
                        break;
                    }
                    _ = tokio::time::sleep(Duration::from_millis(250)) => {
                        let Some(service) = service.upgrade() else { break; };
                        if !service.bindings.lock().await.is_empty() {
                            let _ = service.prune().await;
                        }
                    }
                }
            }
        });
    }

    pub(crate) async fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.clear().await;
    }

    async fn clear(&self) {
        let mut bindings = self.bindings.lock().await;
        if !bindings.is_empty() {
            for binding in bindings.values() {
                binding.scope_lease.revoke();
                if let Some(peer) = &binding.peer {
                    peer.close();
                }
            }
            for (session, binding) in bindings.iter() {
                self.remember(session, binding, "Gateway authority closed")
                    .await;
                if let Err(error) = self
                    .store
                    .revoke_remote_approvals(binding.key.clone())
                    .await
                {
                    log::warn!("Cannot invalidate remote approvals: {error:#}");
                }
            }
            bindings.clear();
            self.changed();
        }
    }

    async fn prune(&self) -> anyhow::Result<HashSet<Uuid>> {
        let auth = self.auth.clone();
        let account = self.account;
        let devices = tokio::task::spawn_blocking(move || {
            auth.active_device_ids(account, chrono::Utc::now().timestamp())
        })
        .await;
        let allowed = match devices {
            Ok(Ok(devices)) => devices,
            _ => {
                self.clear().await;
                anyhow::bail!("Device authority unavailable");
            }
        };
        let mut bindings = self.bindings.lock().await;
        let before = bindings.len();
        let now = Instant::now();
        let mut revoked = Vec::new();
        let expired: Vec<_> = bindings
            .iter()
            .filter(|(_, binding)| {
                !binding.scope_lease.live()
                    || binding.expires <= now
                    || !allowed.contains(&binding.device)
            })
            .map(|(session, _)| session.clone())
            .collect();
        for session in &expired {
            let binding = &bindings[session];
            binding.scope_lease.revoke();
            if let Some(peer) = &binding.peer {
                peer.close();
            }
        }
        for session in expired {
            let binding = bindings.remove(&session).expect("locked binding");
            let reason = if !allowed.contains(&binding.device) {
                "Device revoked or expired"
            } else {
                "TUI lease expired or local clock suspended"
            };
            self.remember(&session, &binding, reason).await;
            revoked.push(binding.key.clone());
        }
        for key in revoked {
            self.store.revoke_remote_approvals(key).await?;
        }
        if before != bindings.len() {
            self.changed();
        }
        Ok(allowed)
    }

    async fn personal(&self, session: &SessionId) -> anyhow::Result<()> {
        let session = self
            .store
            .load(session)
            .await?
            .ok_or_else(|| anyhow::anyhow!("Conversation not found"))?;
        ensure!(
            crate::web::chat::personal_session(&session)
                && session.webhook_instruction.is_none()
                && !session
                    .id()
                    .as_str()
                    .starts_with(crate::agent::subagents::PREFIX),
            "Personal conversation required"
        );
        Ok(())
    }

    pub(crate) async fn attach(
        &self,
        device: DeviceIdentity,
        session: SessionId,
        manifest: EnvironmentManifest,
    ) -> anyhow::Result<EnvironmentKey> {
        ensure!(device.account == self.account, "Device account mismatch");
        validate_manifest(&manifest)?;
        let draft = Uuid::parse_str(session.as_str())
            .is_ok_and(|id| id.to_string() == session.as_str())
            && self.store.is_draft(session.as_str()).await?;
        if !draft {
            self.personal(&session).await?;
        }
        let allowed = self.prune().await?;
        ensure!(
            allowed.contains(&device.device_id),
            "Device authority revoked"
        );
        let mut bindings = self.bindings.lock().await;
        ensure!(!self.closed.load(Ordering::SeqCst), "Gateway is stopping");
        ensure!(
            !bindings.contains_key(&session),
            "Conversation already has an environment"
        );
        ensure!(bindings.len() < 16, "Too many environments");
        let key = EnvironmentKey {
            connection_id: Uuid::new_v4(),
            generation: Uuid::new_v4(),
        };
        if !draft {
            self.store
                .remote_binding(
                    device.device_id,
                    key.clone(),
                    session.clone(),
                    manifest.clone(),
                )
                .await?;
        }
        bindings.insert(
            session,
            Binding {
                device: device.device_id,
                key: key.clone(),
                manifest,
                expires: Instant::now() + LEASE,
                peer: None,
                scope_lease: Arc::new(super::tools::ScopeLease::new()),
            },
        );
        self.changed();
        Ok(key)
    }

    pub(crate) async fn heartbeat(&self, key: &EnvironmentKey) -> anyhow::Result<()> {
        self.prune().await?;
        let mut bindings = self.bindings.lock().await;
        let binding = bindings
            .values_mut()
            .find(|b| b.key == *key)
            .ok_or_else(|| anyhow::anyhow!("Environment unavailable"))?;
        ensure!(
            !self.closed.load(Ordering::SeqCst) && binding.expires > Instant::now(),
            "Environment expired"
        );
        binding.expires = Instant::now() + LEASE;
        ensure!(
            binding.scope_lease.renew(),
            "Environment expired after suspend"
        );
        Ok(())
    }

    pub(crate) async fn revoke(&self, key: &EnvironmentKey, reason: &str) -> anyhow::Result<()> {
        let mut bindings = self.bindings.lock().await;
        let session = bindings
            .iter()
            .find(|(_, b)| b.key == *key)
            .map(|(session, _)| session.clone());
        if let Some(session) = session {
            let binding = bindings.remove(&session).expect("locked binding");
            binding.scope_lease.revoke();
            self.remember(&session, &binding, reason).await;
            if let Some(peer) = &binding.peer {
                peer.close();
            }
            drop(binding);
            self.changed();
        }
        self.store.revoke_remote_approvals(key.clone()).await?;
        Ok(())
    }

    pub(crate) async fn revoke_device(&self, device: Uuid) {
        let mut bindings = self.bindings.lock().await;
        let mut revoked = Vec::new();
        let sessions: Vec<_> = bindings
            .iter()
            .filter(|(_, b)| b.device == device)
            .map(|(session, _)| session.clone())
            .collect();
        for session in sessions {
            let binding = bindings.remove(&session).expect("locked binding");
            binding.scope_lease.revoke();
            self.remember(&session, &binding, "Device revoked").await;
            revoked.push(binding.key.clone());
            if let Some(peer) = &binding.peer {
                peer.close();
            }
        }
        if !revoked.is_empty() {
            self.changed();
        }
        for key in revoked {
            if let Err(error) = self.store.revoke_remote_approvals(key).await {
                log::warn!("Cannot invalidate remote approvals: {error:#}");
            }
        }
    }

    pub(crate) async fn status(&self, session: &SessionId) -> Option<EnvironmentStatus> {
        let _ = self.prune().await;
        let bindings = self.bindings.lock().await;
        let Some(binding) = bindings.get(session) else {
            return self
                .retired
                .lock()
                .await
                .iter()
                .find(|status| status.session_id == *session)
                .cloned();
        };
        if self.closed.load(Ordering::SeqCst) || binding.expires <= Instant::now() {
            return None;
        }
        Some(EnvironmentStatus {
            session_id: session.clone(),
            environment: Some(binding.key.clone()),
            label: binding.manifest.label.clone(),
            project_root: binding.manifest.project_root.clone(),
            state: "connected".into(),
            reason: None,
        })
    }

    pub(crate) async fn authorize(&self, invocation: &Invocation) -> anyhow::Result<()> {
        self.personal(&invocation.session_id).await?;
        self.prune().await?;
        ensure!(
            invocation.deadline > chrono::Utc::now(),
            "Invocation deadline expired"
        );
        encode_frame(&ServerFrame::Invoke {
            invocation: invocation.clone(),
        })?;
        let bindings = self.bindings.lock().await;
        let binding = bindings
            .get(&invocation.session_id)
            .ok_or_else(|| anyhow::anyhow!("Environment unavailable"))?;
        ensure!(
            !self.closed.load(Ordering::SeqCst) && binding.expires > Instant::now(),
            "Environment expired"
        );
        ensure!(
            binding.key == invocation.environment,
            "Stale environment generation"
        );
        ensure!(
            binding
                .manifest
                .tools
                .iter()
                .any(|tool| tool.id == invocation.tool_id),
            "Tool unavailable"
        );
        Ok(())
    }

    #[cfg(test)]
    pub(crate) async fn handoff_environment(
        &self,
        source: &SessionId,
    ) -> anyhow::Result<Option<(Uuid, EnvironmentKey, EnvironmentManifest)>> {
        self.prune().await?;
        Ok(self.bindings.lock().await.get(source).map(|binding| {
            (
                binding.device,
                binding.key.clone(),
                binding.manifest.clone(),
            )
        }))
    }

    pub(crate) async fn wait_handoff_environment(
        &self,
        target: &SessionId,
        expected: (Uuid, EnvironmentKey, EnvironmentManifest),
    ) -> anyhow::Result<()> {
        let (device, key, manifest) = expected;
        let mut revisions = self.revisions();
        let wait = async {
            loop {
                self.prune().await?;
                ensure!(!self.closed.load(Ordering::SeqCst), "Gateway is stopping");
                {
                    let bindings = self.bindings.lock().await;
                    if let Some(binding) = bindings.get(target) {
                        ensure!(
                            binding.device == device
                                && serde_json::to_value(&binding.manifest)?
                                    == serde_json::to_value(&manifest)?,
                            "Handoff device or permissions changed"
                        );
                        if binding.peer.is_some() {
                            return Ok(());
                        }
                    }
                }
                tokio::select! {
                    result = revisions.changed() => { result?; }
                    _ = tokio::time::sleep(Duration::from_millis(100)) => {}
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(30), wait)
            .await
            .unwrap_or_else(|_| Err(anyhow::anyhow!("Timed out waiting for TUI handoff attachment")))
            .map_err(|error: anyhow::Error| super::tools::EnvironmentUnavailable {
                key, reason: format!("Handoff attachment failed: {error}; use /attach in the target session and continue explicitly"),
            }.into())
    }

    pub(crate) async fn step_scope(
        self: &Arc<Self>,
        session: &SessionId,
    ) -> anyhow::Result<Option<super::tools::EnvironmentScope>> {
        if !self.bindings.lock().await.contains_key(session) {
            return Ok(None);
        }
        self.prune().await?;
        let bindings = self.bindings.lock().await;
        if let Some(binding) = bindings.get(session)
            && !self.closed.load(Ordering::SeqCst)
        {
            self.personal(session).await?;
            // A draft's first message must save provenance before tools and approvals exist.
            self.store
                .remote_binding(
                    binding.device,
                    binding.key.clone(),
                    session.clone(),
                    binding.manifest.clone(),
                )
                .await?;
        }
        Ok(bindings
            .get(session)
            .filter(|_| !self.closed.load(Ordering::SeqCst))
            .map(|binding| {
                super::tools::EnvironmentScope::new(
                    self.clone(),
                    session.clone(),
                    binding.key.clone(),
                    binding.manifest.clone(),
                    binding.scope_lease.clone(),
                )
            }))
    }

    pub(crate) async fn bind_peer(
        &self,
        key: &EnvironmentKey,
        peer: Arc<super::transport::Peer>,
    ) -> anyhow::Result<()> {
        let mut bindings = self.bindings.lock().await;
        let binding = bindings
            .values_mut()
            .find(|b| b.key == *key)
            .ok_or_else(|| anyhow::anyhow!("Environment unavailable"))?;
        ensure!(
            binding.peer.is_none() && !self.closed.load(Ordering::SeqCst),
            "Transport already bound or gateway stopping"
        );
        binding.peer = Some(peer);
        self.changed();
        Ok(())
    }

    pub(crate) async fn invoke(&self, invocation: Invocation) -> anyhow::Result<OperationReceipt> {
        self.authorize(&invocation).await?;
        let (device, peer) = {
            let bindings = self.bindings.lock().await;
            let binding = bindings
                .get(&invocation.session_id)
                .ok_or_else(|| anyhow::anyhow!("Environment unavailable"))?;
            ensure!(binding.key == invocation.environment, "Stale environment");
            (
                binding.device,
                binding
                    .peer
                    .clone()
                    .ok_or_else(|| anyhow::anyhow!("Transport unavailable"))?,
            )
        };
        let mut pending = peer.register(invocation.clone())?;
        let saved = self.store.remote_intent(device, invocation.clone()).await?;
        if saved.state != OperationState::NotSent {
            return Ok(saved);
        }
        self.authorize(&invocation).await?;
        if !self
            .store
            .remote_dispatch(device, invocation.clone())
            .await?
        {
            return self
                .store
                .remote_operation(&invocation.run_id, &invocation.call_id)
                .await?
                .ok_or_else(|| anyhow::anyhow!("Remote evidence missing"));
        }
        // One-shot durable gate has committed: any delivery uncertainty stays unknown, never retried.
        if pending.dispatch().is_ok() {
            let mut closed = peer.closed.subscribe();
            let now = Instant::now();
            let timeout = now
                + (invocation.deadline - chrono::Utc::now())
                    .to_std()
                    .unwrap_or_default();
            let mut tick = tokio::time::interval_at(now + PREVIEW_INTERVAL, PREVIEW_INTERVAL);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let preview = LIVE_OUTPUT.try_with(|_| ()).is_ok();
            loop {
                tokio::select! {
                    biased;
                    result=&mut pending.result=>{
                        if let Ok(receipt)=result {return Ok(receipt);}
                        break;
                    },
                    _=async {let _=closed.wait_for(|closed|*closed).await;}=>break,
                    _=tokio::time::sleep_until(timeout)=>break,
                    _=tick.tick(), if preview && pending.preview.is_some()=>{
                        let rx = pending.preview.as_mut().expect("preview receiver exists");
                        if rx.has_changed().unwrap_or(false) {
                            let output = rx.borrow_and_update().clone();
                            if let Some(output) = output {
                                // This future executes inside the proxy tool's capture scope.
                                replace_live(output);
                            }
                        }
                    },
                }
            }
        } else {
            peer.close();
        }
        self.store
            .remote_call_uncertain(device, invocation.clone())
            .await?;
        self.store
            .remote_operation(&invocation.run_id, &invocation.call_id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("Remote evidence missing"))
    }

    pub(crate) async fn preview(
        &self,
        key: &EnvironmentKey,
        peer: &Arc<Peer>,
        preview: ExecPreview,
    ) -> anyhow::Result<()> {
        if &preview.environment != key || self.closed.load(Ordering::SeqCst) {
            return Ok(());
        }
        let bindings = self.bindings.lock().await;
        // The socket already authenticates the device. Match the current, live binding and the
        // actual receiving peer without per-preview database work on the receipt path.
        if bindings.values().any(|binding| {
            &binding.key == key
                && binding.expires > Instant::now()
                && binding.scope_lease.live()
                && binding.peer.as_ref().is_some_and(|p| Arc::ptr_eq(p, peer))
        }) {
            peer.preview(preview)?;
        }
        Ok(())
    }

    pub(crate) async fn disconnect(&self, key: &EnvironmentKey) -> anyhow::Result<()> {
        self.revoke(key, "Transport disconnected").await?;
        self.store.remote_disconnect(key.clone()).await
    }

    pub(crate) async fn operation(
        &self,
        run: &str,
        call: &str,
    ) -> anyhow::Result<Option<OperationReceipt>> {
        self.store.remote_operation(run, call).await
    }
    // Check the receiving socket, not the historical generation on a reconciled receipt.
    pub(crate) async fn authorize_receipt(
        &self,
        device: Uuid,
        session: &SessionId,
        key: &EnvironmentKey,
    ) -> anyhow::Result<()> {
        let allowed = self.prune().await?;
        ensure!(allowed.contains(&device), "Device authority revoked");
        let bindings = self.bindings.lock().await;
        ensure!(
            !self.closed.load(Ordering::SeqCst)
                && bindings.get(session).is_some_and(|binding| {
                    binding.device == device && &binding.key == key && binding.scope_lease.live()
                }),
            "Receipt connection unavailable"
        );
        Ok(())
    }

    pub(crate) async fn receipt(
        &self,
        device: Uuid,
        receipt: OperationReceipt,
    ) -> anyhow::Result<OperationReceipt> {
        self.store.remote_receipt(device, receipt).await
    }
    pub(crate) async fn result_call(
        &self,
        device: Uuid,
        run: &str,
        call: &str,
    ) -> anyhow::Result<OperationReceipt> {
        self.store
            .remote_result_call(device, run.into(), call.into())
            .await
    }
}
