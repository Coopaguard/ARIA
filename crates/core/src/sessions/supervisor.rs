//! The pump between a provider and the core.
//!
//! A provider reports [`ProviderEvent`]s on a channel; the core holds the
//! registry and the stream. This is the one place the two meet, and keeping it
//! to one place is what lets `providers` know nothing about the broker and the
//! broker know nothing about Claude Code.
//!
//! It also holds the live session handles — the registry holds what a session
//! *is*, this holds what can be *said* to it. They are separate on purpose: the
//! registry is cloneable data the interface renders, and a handle is a process
//! nobody should be able to clone.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::Core;
use crate::permissions::Profile;
use crate::providers::{AgentProvider, AgentSession, LaunchSpec, ProviderEvent};
use crate::sessions::{ActivityStep, SessionId, SessionState, StepStatus};

/// What a session kept ready was launched with. Fixed at launch — the model,
/// the profile and the engine are flags — so a task is handed to it only when
/// it would have been launched the same way.
#[derive(Clone, Debug, PartialEq)]
pub struct ReadyKey {
    pub engine: &'static str,
    pub model: Option<String>,
    pub profile: Profile,
}

/// One process launched ahead, with nothing sent: no quota, 226 MB, and its
/// MCP servers connected by the time a task comes (CLI §12, measured on
/// 2026-11-27). Not in the registry, so nothing about it is published.
struct Ready {
    id: SessionId,
    key: ReadyKey,
}

/// The running processes, by the core's own session id.
#[derive(Default)]
pub struct Supervisor {
    live: Mutex<HashMap<SessionId, Box<dyn AgentSession>>>,
    /// Shared with the pumps, so one whose process dies clears it.
    ready: Arc<Mutex<Option<Ready>>>,
    /// A launch for the slot is under way; one at a time.
    preparing: Arc<std::sync::atomic::AtomicBool>,
}

impl Supervisor {
    pub fn new() -> Self {
        Self::default()
    }

    /// Open a session against a provider and start pumping it.
    ///
    /// Returns as soon as the process is up — the work happens on the stream,
    /// which is the point: epic 01 asks for progress to reach the rest of the
    /// application **as it happens**, not in one lump at the end.
    pub async fn launch(
        &self,
        core: &Arc<Core>,
        provider: &dyn AgentProvider,
        title: impl Into<String>,
        spec: LaunchSpec,
    ) -> anyhow::Result<SessionId> {
        // No check before the call since 2026-11-19: the launch is attempted,
        // and a CLI that is missing or refuses fails `provider.launch` below,
        // whose error goes back to the caller.
        //
        // The session is opened BEFORE the process, because the relay endpoint
        // is keyed on its id: the first thing the CLI may do is ask for
        // permission, and an endpoint minted after the launch would be minted
        // after the first call could arrive.
        let id = core.open_session(title, Some(spec.profile));
        self.start(core, provider, id, spec).await.inspect_err(|e| {
            core.fail_session(id, crate::tr!(fr: format!("le lancement a échoué : {e}"), en: format!("the launch failed: {e}")));
        })?;
        Ok(id)
    }

    /// Hand a task to the session kept ready, if it was launched as this task
    /// would be. It enters the registry now, under `title`, and is sent
    /// `prompt`. `None` when there is none, or it does not fit; one that
    /// does not fit is dropped, since what it was launched with is stale.
    pub async fn take_ready(
        &self,
        core: &Arc<Core>,
        key: &ReadyKey,
        title: impl Into<String>,
        prompt: &str,
    ) -> Option<SessionId> {
        let ready = self.ready.lock().unwrap().take()?;
        if &ready.key != key || !self.is_live(ready.id) {
            tracing::info!(?ready.key, ?key, "ready session set aside: launched otherwise");
            self.discard(ready.id);
            return None;
        }
        core.open_session_as(ready.id, title, Some(key.profile));
        match self.send(ready.id, prompt).await {
            Ok(()) => {
                tracing::info!("task handed to the ready session");
                Some(ready.id)
            }
            Err(e) => {
                // The process is gone: say so on the session, and let the
                // caller launch cold.
                tracing::warn!("the ready session no longer answers: {e:#}");
                self.discard(ready.id);
                core.fail_session(
                    ready.id,
                    crate::tr!(fr: "la session prête ne répondait plus : relancée", en: "the ready session no longer answered: launched again"),
                );
                None
            }
        }
    }

    /// Launch a session ahead for the next ordinary task, unless one fitting
    /// `key` is there or on its way. Nothing is sent to it.
    pub async fn prepare(
        &self,
        core: &Arc<Core>,
        provider: &dyn AgentProvider,
        key: ReadyKey,
        spec: LaunchSpec,
    ) {
        use std::sync::atomic::Ordering;
        if self.ready.lock().unwrap().as_ref().is_some_and(|r| r.key == key) {
            return;
        }
        if self.preparing.swap(true, Ordering::AcqRel) {
            return;
        }
        self.drop_ready();
        let id = SessionId::new();
        let spec = LaunchSpec { prompt: String::new(), ..spec };
        match self.start(core, provider, id, spec).await {
            Ok(()) => {
                tracing::debug!(?key, "ready session launched");
                *self.ready.lock().unwrap() = Some(Ready { id, key });
            }
            Err(e) => tracing::warn!("the ready session could not be launched: {e:#}"),
        }
        self.preparing.store(false, Ordering::Release);
    }

    /// Kill the session kept ready, if any: `AudioMode::Off`, where ARIA is at
    /// its minimum, or an engine or profile that changed.
    pub fn drop_ready(&self) {
        if let Some(ready) = self.ready.lock().unwrap().take() {
            tracing::debug!("ready session stopped");
            self.discard(ready.id);
        }
    }

    /// Whether a session is kept ready.
    pub fn has_ready(&self) -> bool {
        self.ready.lock().unwrap().is_some()
    }

    /// Drop a process never handed a task: dropping its handle kills it.
    fn discard(&self, id: SessionId) {
        self.live.lock().unwrap().remove(&id);
    }

    /// Start the process of a session whose id is already minted.
    async fn start(
        &self,
        core: &Arc<Core>,
        provider: &dyn AgentProvider,
        id: SessionId,
        spec: LaunchSpec,
    ) -> anyhow::Result<()> {
        let profile = spec.profile;
        let token = core.session_routes().open(id);

        // What a launched session gets whatever asked for it, here rather than
        // at each call site because these have to agree: the relay tool must be
        // the one the MCP config publishes, and the memory post rides on the
        // same token.
        let capabilities = provider.capabilities();

        // Decision 109: an engine that cannot be asked is handed its decisions
        // in advance instead. Exactly one of these two is ever `Some` — a
        // relay *and* a frozen list would be a session judged twice, and the
        // stricter of the two silently wins.
        let (relay, policy) = if capabilities.relays_permissions {
            (Some(crate::mcp::relay_tool()), None)
        } else {
            tracing::info!(
                engine = provider.id(),
                ?profile,
                "this engine cannot ask: policy frozen at launch"
            );
            (
                None,
                Some(crate::providers::StaticPolicy::compile(
                    &core.registry(),
                    profile,
                )),
            )
        };

        // Beside the relay, for an engine that asks its client rather than our
        // MCP tool. Weak: the process must not keep the core alive.
        let asker = relay.as_ref().map(|_| {
            crate::providers::Asker(Arc::new(CoreAsker {
                core: Arc::downgrade(core),
                session: id,
            }))
        });

        let spec = LaunchSpec {
            relay,
            asker,
            policy,
            // An engine that cannot take MCP servers for one session gets
            // none: writing ARIA's own servers into the user's global
            // configuration is not something this product does behind their
            // back. The settings screen says what such a session gives up.
            mcp_servers: if capabilities.mcp_per_session {
                crate::transport::session_servers(&token)
            } else {
                Vec::new()
            },
            // Decision 106. `None` when `app/` has not resolved the file,
            // which is the state in every test and costs nothing. Passed even
            // to an engine with no flag for it: decision 108 put the session in
            // `~/.aria/subagents`, so one that discovers its instructions in
            // the working directory finds them there without being told.
            instructions_file: core.home().subagents,
            ..spec
        };

        let (session, mut events) = match provider.launch(spec).await {
            Ok(launched) => launched,
            Err(e) => {
                // Do not leave an endpoint nobody will ever call. The caller
                // marks the session, when there is one in the list.
                core.session_routes().close(id);
                return Err(e);
            }
        };
        self.live.lock().unwrap().insert(id, session);

        let core = Arc::clone(core);
        let ready = Arc::clone(&self.ready);
        tokio::spawn(async move {
            // The step still running, so a tool result can close it.
            //
            // The CLI reports a tool result on a *user* turn and does not name
            // the tool it belongs to, so there is nothing to match on — the
            // pump has to remember. Local to this task, which is also the only
            // place that could know.
            let mut running: Option<ActivityStep> = None;

            while let Some(event) = events.recv().await {
                // A session kept ready is not in the registry until it has a
                // task: whatever it says before is nobody's.
                if !core.sessions().iter().any(|s| s.id == id) {
                    tracing::debug!("ready session: event ignored {event:?}");
                    continue;
                }
                apply(&core, id, event, &mut running);
            }

            // A session kept ready that died is no longer ready.
            {
                let mut slot = ready.lock().unwrap();
                if slot.as_ref().is_some_and(|r| r.id == id) {
                    tracing::info!("the ready session stopped");
                    *slot = None;
                }
            }

            // The channel closed: the process ended without a `result`.
            // Leaving the session "executing" would be the worst of both — it
            // would never finish, and decision 8's silence clock would never
            // mark it either, because that clock is about a session that is
            // still running.
            if core
                .sessions()
                .iter()
                .any(|s| s.id == id && s.state.is_live())
            {
                core.fail_session(
                    id,
                    crate::tr!(fr: "le processus s'est terminé sans rendre de résultat", en: "the process ended without giving a result"),
                );
            }
            // The endpoint goes with the process, and so do any requests still
            // open against it: whatever would have acted on an approval is
            // gone, so leaving them on screen would invite approving nothing.
            core.session_routes().close(id);
            core.abandon_permissions(id);
        });

        Ok(())
    }

    /// Say something to a running session. One process holds several turns.
    pub async fn send(&self, id: SessionId, text: &str) -> anyhow::Result<()> {
        // The handle is taken out and put back rather than held across the
        // await: a `std::sync::Mutex` guard is not `Send`, and holding any lock
        // across an await is how a deadlock gets written by accident.
        let mut session = self
            .live
            .lock()
            .unwrap()
            .remove(&id)
            .ok_or_else(|| anyhow::anyhow!("{}", crate::tr!(fr: format!("aucune session vivante pour {id}"), en: format!("no live session for {id}"))))?;
        let result = session.send(text).await;
        self.live.lock().unwrap().insert(id, session);
        result
    }

    /// Stop a session — the **Arrêter** button, and `STOP`.
    ///
    /// Never called on a timer: decision 8 *marks* a quiet session, it does not
    /// kill one. This is the user having asked.
    pub async fn stop(&self, core: &Arc<Core>, id: SessionId) -> anyhow::Result<()> {
        let Some(mut session) = self.live.lock().unwrap().remove(&id) else {
            return Ok(());
        };
        let result = session.stop().await;
        core.session_routes().close(id);
        core.abandon_permissions(id);
        core.set_session_state(id, SessionState::Done);
        result
    }

    /// Stop everything. `STOP` cuts the work as well as the ear.
    pub async fn stop_all(&self, core: &Arc<Core>) {
        let ids: Vec<SessionId> = self.live.lock().unwrap().keys().copied().collect();
        for id in ids {
            if let Err(e) = self.stop(core, id).await {
                tracing::warn!("session {id} did not stop cleanly: {e}");
            }
        }
    }

    /// The provider's own id for a session, which a resume needs.
    pub fn native_id(&self, id: SessionId) -> Option<String> {
        self.live
            .lock()
            .unwrap()
            .get(&id)
            .and_then(|s| s.native_id())
    }

    pub fn is_live(&self, id: SessionId) -> bool {
        self.live.lock().unwrap().contains_key(&id)
    }

    /// The sessions with a process, the one kept ready not counted.
    pub fn live_count(&self) -> usize {
        self.live.lock().unwrap().len() - usize::from(self.has_ready())
    }
}

/// Hands a provider's permission question to [`Core::decide_permission`], the
/// same door the relay's tool call goes through.
struct CoreAsker {
    core: std::sync::Weak<Core>,
    session: SessionId,
}

#[async_trait::async_trait]
impl crate::providers::PermissionAsker for CoreAsker {
    async fn ask(&self, tool: &str, command: Option<String>) -> crate::permissions::Decision {
        match self.core.upgrade() {
            // No detail: a provider that asks through this door hands us a
            // tool name and a command line, not the arguments. The card then
            // shows the command, which is what it always showed.
            // `providers::PermissionAsker` is where to widen this, for the
            // engines that are not Claude Code.
            Some(core) => core.decide_permission(self.session, tool, command, None).await,
            // The application is going: nobody is left to say yes.
            None => crate::permissions::Decision::Deny,
        }
    }
}

/// Fold one provider event into the core.
///
/// Every arm goes through a `Core` method, so every one of them publishes.
/// That is the rule the whole design rests on: nothing changes state quietly.
fn apply(
    core: &Arc<Core>,
    id: SessionId,
    event: ProviderEvent,
    running: &mut Option<ActivityStep>,
) {
    match event {
        ProviderEvent::Started {
            native_id,
            tools,
            mcp_servers,
        } => {
            tracing::info!(
                "session {id} is up as {native_id}, {} tools, mcp servers {mcp_servers:?}",
                tools.len()
            );
            // Before the state change, so a client folding events in order has
            // the resume handle by the time the session looks alive.
            core.attach_native_id(id, native_id);
            core.set_session_state(id, SessionState::Thinking);
        }

        ProviderEvent::Thinking => core.set_session_state(id, SessionState::Thinking),

        ProviderEvent::TextDelta(text) => core.push_message_delta(id, text),

        ProviderEvent::ToolUse { name, command } => {
            core.set_session_state(id, SessionState::Executing);
            let step = ActivityStep {
                label: name,
                command,
                status: StepStatus::Running,
            };
            core.push_step(id, step.clone());
            *running = Some(step);
        }

        ProviderEvent::ToolResult { ok, .. } => {
            // Re-publish the remembered step with its outcome. The client folds
            // on label plus command, so this updates the row rather than adding
            // a second one — and a result with nothing running is dropped,
            // which beats inventing a step that was never announced.
            if let Some(mut step) = running.take() {
                step.status = if ok {
                    StepStatus::Ok
                } else {
                    StepStatus::Failed
                };
                core.push_step(id, step);
            }
        }

        ProviderEvent::Finished { summary, usage } => {
            tracing::info!(
                "session {id} finished: {} in, {} out, {} read from cache",
                usage.input_tokens,
                usage.output_tokens,
                usage.cache_read_input_tokens
            );
            core.finish_session(id, summary);
        }

        ProviderEvent::Failed { message } => core.fail_session(id, message),

        // Only `stop` cancels a delegated turn, and the session is ending.
        ProviderEvent::Interrupted { .. } => core.fail_session(id, "tour interrompu"),

        // Decision 36's instrument, and the plan's return condition for the
        // local tier is written against this number. Loud when it is a warning,
        // because the failure it precedes — sessions refused mid-afternoon — is
        // one nobody connects to a threshold crossed days earlier.
        //
        // Showing it on screen is a change to the event contract and belongs
        // with its own decision; until then it is in the log and not lost.
        ProviderEvent::Quota {
            utilization,
            window,
            warning,
        } => {
            if warning {
                tracing::warn!(
                    "quota {window} at {:.0} % — the local tier becomes relevant",
                    utilization * 100.0
                );
            } else {
                tracing::debug!("quota {window} at {:.0} %", utilization * 100.0);
            }
        }

        // Logged, and the session carries on. Epic 01 asks for exactly this:
        // the CLI adds event types, and a bridge that dies on one breaks on an
        // update nobody asked for.
        ProviderEvent::Unknown { raw } => {
            tracing::debug!("session {id}: unmodelled event {raw}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::echo::Echo;

    fn key(profile: Profile) -> ReadyKey {
        ReadyKey { engine: crate::providers::echo::ID, model: None, profile }
    }

    /// Launched ahead, invisible until a task is handed to it; a task
    /// launched otherwise does not get it, and it is dropped as stale.
    #[tokio::test]
    async fn a_session_kept_ready_is_unseen_until_it_has_a_task() {
        let core = Core::new();
        let supervisor = Supervisor::new();
        supervisor
            .prepare(&core, &Echo, key(Profile::Normal), LaunchSpec::default())
            .await;
        assert!(supervisor.has_ready());
        assert_eq!(supervisor.live_count(), 0, "the ready one is not counted");
        tokio::task::yield_now().await;
        assert!(core.sessions().is_empty(), "nothing published before a task");

        let taken = supervisor
            .take_ready(&core, &key(Profile::Normal), "La météo", "quel temps fait-il ?")
            .await
            .expect("it fits");
        assert!(!supervisor.has_ready());
        let sessions = core.sessions();
        assert_eq!(sessions.len(), 1);
        assert_eq!((sessions[0].id, sessions[0].title.as_str()), (taken, "La météo"));
        assert_eq!(supervisor.live_count(), 1);

        supervisor
            .prepare(&core, &Echo, key(Profile::Normal), LaunchSpec::default())
            .await;
        assert!(
            supervisor.take_ready(&core, &key(Profile::Plan), "Autre", "x").await.is_none(),
            "launched under another profile"
        );
        assert!(!supervisor.has_ready(), "dropped as stale");

        supervisor
            .prepare(&core, &Echo, key(Profile::Normal), LaunchSpec::default())
            .await;
        supervisor.drop_ready();
        assert!(!supervisor.has_ready());
        assert_eq!(core.sessions().len(), 1);
    }
}
