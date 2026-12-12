use crate::{
    continuation::*,
    runtime::GoalRuntime,
    types::{Goal, GoalStatus},
};
use maho_ext_api::{ExtensionApi, ExtensionContext, ExtensionEvent, ExtensionFailure};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

pub const TODO_WAITING_STATUS_KEY: &str = "todo-waiting";

pub struct GoalDelivery {
    runtime: Arc<GoalRuntime>,
    reference: crate::accounting_hooks::GoalStoreReference,
    now: Arc<dyn Fn() -> f64 + Send + Sync>,
    api: Arc<ExtensionApi>,
    pending: Arc<AtomicBool>,
    admission: tokio::sync::Mutex<()>,
    timer: tokio::sync::Mutex<crate::monitor_timer::GoalContinuationTimer>,
    wait: tokio::sync::Mutex<crate::wait_ticker::GoalWaitTicker>,
    context: Mutex<Option<ExtensionContext>>,
    subscriptions: Mutex<Vec<maho_ext_api::BusSubscription>>,
    wait_interrupt: Mutex<Option<maho_ext_api::UiUnsubscribe>>,
    todo_backstop: Mutex<crate::todo_owed_backstop::TodoOwedBackstop>,
    pub lifecycle: Arc<crate::lifecycle_facts::GoalLifecycleCollector>,
    neutral_lifecycle: Mutex<Option<Arc<maho_ext_api::goal_lifecycle::GoalLifecycleService>>>,
    last_facts: Arc<Mutex<Option<crate::lifecycle_facts::GoalLifecycleFacts>>>,
    last_agent_end: Arc<Mutex<Option<maho_core::agent_abort_provenance::AgentEndEvent>>>,
    last_todo_outcome: Arc<Mutex<Option<String>>>,
}
impl GoalDelivery {
    pub fn new(
        runtime: Arc<GoalRuntime>,
        reference: crate::accounting_hooks::GoalStoreReference,
        now: Arc<dyn Fn() -> f64 + Send + Sync>,
        api: &ExtensionApi,
    ) -> Self {
        Self {
            runtime,
            reference,
            now: now.clone(),
            api: Arc::new(ExtensionApi::new(
                api.registered.clone(),
                api.profile.clone(),
                api.events.clone(),
                api.runtime.clone(),
            )),
            pending: Arc::new(AtomicBool::new(false)),
            admission: Default::default(),
            timer: Default::default(),
            wait: tokio::sync::Mutex::new(crate::wait_ticker::GoalWaitTicker::new(
                Arc::new(|ctx, status| {
                    if ctx.has_ui {
                        ctx.ui
                            .set_status(crate::wait_ticker::GOAL_WAIT_STATUS_KEY, status);
                    }
                    Ok(())
                }),
                now,
            )),
            context: Mutex::new(None),
            subscriptions: Mutex::new(Vec::new()),
            wait_interrupt: Mutex::new(None),
            todo_backstop: Default::default(),
            lifecycle: Default::default(),
            neutral_lifecycle: Default::default(),
            last_facts: Default::default(),
            last_agent_end: Default::default(),
            last_todo_outcome: Default::default(),
        }
    }
    /// `session_tree` in goal/index.ts: a tree move restarts the todo-owed reminder chain.
    pub fn reset_todo_chain(&self) {
        self.todo_backstop
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .reset_chain();
    }
    pub fn queue_callback(self: &Arc<Self>) -> crate::command_registration::QueueGoalContinuation {
        let owner = self.clone();
        Arc::new(move |ctx, goal| {
            let owner = owner.clone();
            Box::pin(async move {
                owner
                    .queue(ctx, goal, GoalContinuationPath::SessionStart)
                    .await
            })
        })
    }
    async fn queue(
        &self,
        ctx: &ExtensionContext,
        goal: &Goal,
        path: GoalContinuationPath,
    ) -> Result<(), ExtensionFailure> {
        let _admission = self.admission.lock().await;
        let current = crate::store::read_goal(&(self.reference)(ctx)).map_err(failure)?;
        let Some(goal) = current
            .as_ref()
            .filter(|current| current.id == goal.id && current.status == GoalStatus::Active)
        else {
            return Ok(());
        };
        // Unattended: record the wake in the held ledger instead of admitting a continuation.
        if ctx.engine_turns_held()? {
            ctx.note_held_wake("goal")?;
            return Ok(());
        }
        let branch = ctx.session_manager.get_branch();
        let todos = crate::todo_gate::branch_todos(&branch);
        let open = todos
            .iter()
            .filter(|todo| maho_ext_todotools::todo_format::is_incomplete_todo(todo))
            .count();
        let assistant = crate::lifecycle_helpers::last_assistant_from_entries(&branch);
        let signature = build_goal_continuation_signature(
            goal,
            open,
            todos.len(),
            &hash_assistant_text(&crate::lifecycle_helpers::last_assistant_text_from_entries(
                &branch,
            )),
        );
        let (hashes, streak, idle, lengths) = {
            let monitor = self.runtime.monitor.lock().map_err(failure)?;
            (
                monitor.recent_normalized_output_hashes.clone(),
                monitor.toolless_continuation_streak,
                monitor.idle_reply_streak(),
                monitor
                    .consecutive_length_recoveries
                    .get(&goal.id)
                    .copied()
                    .unwrap_or(0),
            )
        };
        let input = GoalContinuationInput {
            goal: Some(goal),
            is_idle: ctx.is_idle(),
            has_pending_messages: ctx.has_pending_messages()?,
            path,
            last_stop_reason: assistant.as_ref().map(|message| message.stop_reason),
            last_turn_was_malformed_tool_use: assistant
                .as_ref()
                .is_some_and(is_malformed_tool_use_turn),
            consecutive_continuations: goal.consecutive_continuations.unwrap_or(0),
            last_continuation_signature: goal.last_continuation_signature.as_deref(),
            current_signature: Some(&signature),
            consecutive_length_recoveries: lengths,
            recent_normalized_output_hashes: &hashes,
            toolless_continuation_streak: streak,
            idle_reply_streak: idle,
            continuation_pending: self.pending.load(Ordering::Acquire),
            last_turn_stuck_on_context_overflow:
                crate::lifecycle_helpers::is_last_turn_stuck_on_context_overflow(
                    ctx,
                    assistant.as_ref(),
                ),
        };
        let (recorded, verdict) = crate::lifecycle_helpers::admit_and_report_goal_continuation(
            &self.api,
            ctx,
            &(self.reference)(ctx),
            &input,
            ((self.now)() / 1000.0).floor() as u64,
        )
        .await?;
        if let (Some(recorded), Ok(verdict)) = (
            recorded.as_ref(),
            crate::monitor_continuation_types::ContinuingGoalContinuationVerdict::try_from(verdict),
        ) {
            self.pending.store(true, Ordering::Release);
            let content = {
                let mut monitor = self.runtime.monitor.lock().map_err(failure)?;
                if verdict.prompt == ContinuationPrompt::Minimal {
                    *monitor
                        .consecutive_length_recoveries
                        .entry(goal.id.clone())
                        .or_default() += 1;
                }
                monitor.build_continuation_content(&self.api, ctx, recorded, verdict)
            };
            if let Err(error) =
                crate::lifecycle_helpers::queue_hidden_goal_prompt(&self.api, content)
            {
                self.pending.store(false, Ordering::Release);
                return Err(error);
            }
            if path == GoalContinuationPath::MonitorDelayed {
                self.runtime
                    .monitor
                    .lock()
                    .map_err(failure)?
                    .awaiting_monitor_wake_reply = true;
            }
        }
        self.runtime
            .sync_continuation_goal(ctx, recorded.as_ref())
            .await
    }
    async fn backstop(
        &self,
        ctx: &ExtensionContext,
        goal: &Goal,
        parked: Option<&crate::parked_wait::ParkedGoalWait>,
    ) -> Result<(), ExtensionFailure> {
        let seconds = ctx.get_prompt_cache_goal_backstop_max_seconds()?;
        let minutes = ctx.get_ask_user_settings()?.timeout_minutes;
        let question = if minutes.is_finite() && minutes > 0.0 {
            minutes * 60000.0
        } else {
            1800000.0
        };
        // PERF-DIVERGENCE(senpi goal delivery): upstream clones the whole branch to find the last assistant message; we fetch only the branch tail up to the newest parseable assistant message. The selected message is identical.
        let (_, tail) = ctx
            .session_manager
            .get_branch_tail(0, &mut |data: &serde_json::Value| {
                data.get("type").and_then(serde_json::Value::as_str) == Some("message")
                    && data.get("message").is_some_and(|message| {
                        message.get("role").and_then(serde_json::Value::as_str) == Some("assistant")
                            && serde_json::from_value::<maho_ai::types::AssistantMessage>(
                                message.clone(),
                            )
                            .is_ok()
                    })
            });
        let usage = crate::lifecycle_helpers::last_assistant_from_entries(&tail).map(|message| {
            (
                message.usage.cache_read as f64,
                message.usage.cache_write as f64,
            )
        });
        let cache = crate::cache_warm::estimate_cache_warm_metrics(
            ctx.model.as_ref(),
            &std::env::vars().collect(),
            usage,
        );
        let schedule = self
            .runtime
            .monitor
            .lock()
            .map_err(failure)?
            .rearm_monitor_backstop(goal, parked, (self.now)(), seconds, question, cache);
        if let Some(schedule) = schedule {
            crate::monitor_continuation::publish_monitor_schedule(
                &self.api,
                &schedule,
                parked.is_none(),
            )?;
        }
        Ok(())
    }
    pub async fn reconcile(
        self: &Arc<Self>,
        ctx: &ExtensionContext,
    ) -> Result<(), ExtensionFailure> {
        let weak = Arc::downgrade(self);
        let context = ctx.clone();
        self.timer
            .lock()
            .await
            .sync_monitor(
                self.runtime.monitor.clone(),
                self.now.clone(),
                ctx.clone(),
                Arc::new(move |due| {
                    let owner = weak.upgrade();
                    let ctx = context.clone();
                    Box::pin(async move {
                        if let Some(owner) = owner {
                            // A wake source armed during the grace owns the resumption; park on it
                            // instead of re-prompting (senpi#5160).
                            let repark = due.path == GoalContinuationPath::UserGrace
                                && owner
                                    .runtime
                                    .monitor
                                    .lock()
                                    .map_err(failure)?
                                    .has_active_wake_sources();
                            if repark {
                                owner.backstop(&ctx, &due.goal, None).await?;
                                return owner.sync_wait(&ctx).await;
                            }
                            let sources = owner
                                .runtime
                                .monitor
                                .lock()
                                .map_err(failure)?
                                .wake_sources
                                .clone();
                            crate::monitor_continuation::publish_monitor_resume(
                                &owner.api, &due, &sources,
                            )?;
                            owner.queue(&ctx, &due.goal, due.path).await?;
                            owner.wait.lock().await.stop().await?;
                        }
                        Ok(())
                    })
                }),
            )
            .await?;
        self.sync_wait(ctx).await
    }
    async fn sync_wait(&self, ctx: &ExtensionContext) -> Result<(), ExtensionFailure> {
        let (timer, counts) = {
            let monitor = self.runtime.monitor.lock().map_err(failure)?;
            (monitor.armed_timer, monitor.wake_sources.clone())
        };
        let mut wait = self.wait.lock().await;
        if let Some(timer) = timer.filter(|_| ctx.has_ui) {
            wait.sync(
                ctx.clone(),
                crate::wait_progress::GoalWaitLabelInput {
                    kind: timer.kind,
                    remaining_ms: (timer.due_at_ms - (self.now)()).max(0.0),
                    total_ms: timer.total_ms,
                    channel_counts: counts,
                },
            )
            .await?;
        } else {
            wait.stop().await?;
        }
        Ok(())
    }
    /// `onUserAbort`: what `session_abort` does, for an Escape that stops a parked wait (senpi#4050).
    async fn user_abort(self: &Arc<Self>, ctx: &ExtensionContext) -> Result<(), ExtensionFailure> {
        let goal = self
            .runtime
            .event(&ExtensionEvent::SessionAbort, ctx)
            .await?;
        self.event(&ExtensionEvent::SessionAbort, ctx, goal.as_ref())
            .await
    }
    fn unsubscribe_wait_interrupt(&self) {
        let unsubscribe = self
            .wait_interrupt
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(unsubscribe) = unsubscribe {
            unsubscribe();
        }
    }
    /// Escape while the session idles on a parked wait cancels the wait and stops the goal without
    /// starting a model turn (senpi#4050). Hosts without a terminal-input surface skip it.
    fn subscribe_wait_interrupt(self: &Arc<Self>, ctx: &ExtensionContext) {
        self.unsubscribe_wait_interrupt();
        if ctx.mode != maho_ext_api::ExtensionMode::Tui || !ctx.has_ui {
            return;
        }
        let owner = Arc::downgrade(self);
        let context = ctx.clone();
        let executor = tokio::runtime::Handle::current();
        let subscribed = ctx.ui.on_terminal_input(Arc::new(move |data: &str| {
            let owner = owner.upgrade()?;
            let parked = owner
                .runtime
                .monitor
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .scheduled_continuation()
                .is_some();
            if !parked
                || !context.is_idle()
                || maho_tui::keys::is_key_release(data)
                || !maho_tui::keybindings::get_keybindings().matches(data, "app.interrupt")
            {
                return None;
            }
            owner
                .runtime
                .monitor
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .cancel_wait();
            let ctx = context.clone();
            executor.spawn(async move {
                if let Err(error) = owner.user_abort(&ctx).await
                    && !crate::stale_context::is_stale_extension_context_error(&error)
                    && ctx.has_ui
                {
                    ctx.ui.notify(
                        &format!(
                            "Could not stop the goal: {}. Try /goal pause.",
                            error.message
                        ),
                        maho_ext_api::NotificationType::Error,
                    );
                }
            });
            Some(maho_ext_api::TerminalInputResult {
                consume: Some(true),
                data: None,
            })
        }));
        if let Ok(unsubscribe) = subscribed {
            *self
                .wait_interrupt
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(unsubscribe);
        }
    }
    fn subscribe(self: &Arc<Self>, ctx: &ExtensionContext) {
        *self
            .context
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(ctx.clone());
        let executor = tokio::runtime::Handle::current();
        let mut subscriptions = self
            .subscriptions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        subscriptions.clear();
        for event in [
            "terminal_monitor_state",
            "wake_source_state",
            "continuation_hold_state",
            crate::store_changed_event::GOAL_STORE_CHANGED_EVENT,
        ] {
            let owner = Arc::downgrade(self);
            let executor = executor.clone();
            subscriptions.push(self.api.events.on(
                event,
                Arc::new(move |data| {
                    let Some(owner) = owner.upgrade() else {
                        return;
                    };
                    let context = owner
                        .context
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .clone();
                    let data = data.clone();
                    executor.spawn(async move {
                        let Some(ctx) = context else {
                            return;
                        };
                        if owner
                            .context
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .as_ref()
                            .is_none_or(|active| {
                                active.session_manager.session_id()
                                    != ctx.session_manager.session_id()
                            })
                        {
                            return;
                        }
                        let result = async {
                            if event == crate::store_changed_event::GOAL_STORE_CHANGED_EVENT
                                && crate::store_changed_event::is_goal_store_changed_event(&data)
                                && let Some(goal) = owner
                                    .runtime
                                    .store_changed_with_context(
                                        &crate::store_changed_event::GoalStoreChangedEvent {
                                            thread_id: data["threadId"]
                                                .as_str()
                                                .unwrap_or("")
                                                .into(),
                                            ctx: Some(ctx.clone()),
                                        },
                                    )
                                    .await?
                            {
                                owner
                                    .queue(&ctx, &goal, GoalContinuationPath::SessionStart)
                                    .await?;
                            }
                            owner.reconcile(&ctx).await
                        }
                        .await;
                        if let Err(error) = result
                            && !crate::stale_context::is_stale_extension_context_error(&error)
                        {
                            ctx.ui
                                .notify(&error.message, maho_ext_api::NotificationType::Error);
                        }
                    });
                }),
            ));
        }
    }
    pub async fn event(
        self: &Arc<Self>,
        event: &ExtensionEvent,
        ctx: &ExtensionContext,
        goal: Option<&Goal>,
    ) -> Result<(), ExtensionFailure> {
        // Pin goal/index.ts session_start/session_tree/agent_start: the todo-waiting footer status
        // describes only the turn that just ended, so every new turn or branch change clears it.
        if matches!(
            event,
            ExtensionEvent::SessionStart(_)
                | ExtensionEvent::SessionTree { .. }
                | ExtensionEvent::AgentStart
        ) {
            ctx.ui.set_status(TODO_WAITING_STATUS_KEY, None);
        }
        match event {
            ExtensionEvent::SessionTree { .. } => {
                self.todo_backstop.lock().map_err(failure)?.reset_chain();
                return Ok(());
            }
            ExtensionEvent::SessionStart(start) => {
                let neutral = maho_ext_api::goal_lifecycle::goal_lifecycle_service(
                    ctx.session_manager.session_id(),
                );
                let publish = neutral.clone();
                let events = self.api.events.clone();
                let session_id = ctx.session_manager.session_id().to_owned();
                self.lifecycle
                    .on_goal_lifecycle_change(Arc::new(move |goal| {
                        publish.transition(goal.map(|goal| {
                            maho_ext_api::goal_lifecycle::LifecycleGoal {
                                id: goal.id.clone(),
                                status: match goal.status {
                                    GoalStatus::Active => "active",
                                    GoalStatus::Paused => "paused",
                                    GoalStatus::Blocked => "blocked",
                                    GoalStatus::Complete => "complete",
                                }
                                .into(),
                                continuation_stopped: goal.continuation_stopped_at.is_some(),
                            }
                        }));
                        events.emit(
                            "goal_lifecycle_facts",
                            &serde_json::json!({"sessionId":session_id,"goal":goal}),
                        );
                    }));
                *self.neutral_lifecycle.lock().map_err(failure)? = Some(neutral);
                self.lifecycle.goal_lifecycle_changed(goal);
                crate::lifecycle_facts::bind_session_lifecycle(
                    &(self.reference)(ctx),
                    &self.lifecycle,
                );
                self.todo_backstop.lock().map_err(failure)?.reset_chain();
                *self
                    .last_agent_end
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
                *self
                    .last_todo_outcome
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
                *self
                    .last_facts
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
                let reference = self.reference.clone();
                let context = ctx.clone();
                let monitor = self.runtime.monitor.clone();
                let pending = self.pending.clone();
                let now = self.now.clone();
                let last_agent_end = self.last_agent_end.clone();
                let last_todo_outcome = self.last_todo_outcome.clone();
                self.lifecycle.register_goal_lifecycle_collector(Arc::new(
                    move |restored_end: Option<
                        &maho_core::agent_abort_provenance::AgentEndEvent,
                    >,
                          changed_goal: Option<Option<&Goal>>| {
                        let goal = match changed_goal {
                            Some(None) => None,
                            Some(Some(goal)) => Some(goal.clone()),
                            None => crate::store::read_goal(&reference(&context)).unwrap_or_else(
                                |error| {
                                    maho_ext_api::diagnostic(&format!(
                                        "goal lifecycle read failed: {error}"
                                    ));
                                    None
                                },
                            ),
                        };
                        let last_end = last_agent_end
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .clone();
                        let end = last_end.or_else(|| restored_end.cloned());
                        let todo_outcome = last_todo_outcome
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .clone();
                        let input = if let Some(ref end_event) = end {
                            let monitor = monitor
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            match crate::turn_end_liveness_report::collect_turn_end_liveness_input(
                                &context,
                                end_event,
                                goal.as_ref(),
                                todo_outcome.as_deref(),
                                (
                                    crate::turn_end_liveness_report::deadline_stop_pending(
                                        &context,
                                    ),
                                    pending.load(Ordering::Acquire),
                                ),
                                &monitor,
                                now() as i64,
                            ) {
                                Ok(input) => Some(input),
                                Err(error) => {
                                    maho_ext_api::diagnostic(&format!(
                                        "goal lifecycle collection failed: {error}"
                                    ));
                                    None
                                }
                            }
                        } else {
                            None
                        };
                        crate::lifecycle_facts::GoalLifecycleFacts {
                            goal,
                            input,
                            todo_outcome,
                        }
                    },
                ));
                self.pending.store(false, Ordering::Release);
                self.subscribe(ctx);
                self.subscribe_wait_interrupt(ctx);
                if let Some(goal) = goal {
                    let reason = if start.reason == maho_ext_api::SessionReason::Resume {
                        "resume"
                    } else {
                        "startup"
                    };
                    if !self
                        .runtime
                        .maybe_prompt_resume_stopped_goal(
                            ctx,
                            reason,
                            Some(goal),
                            &self.queue_callback(),
                        )
                        .await?
                    {
                        let active = self
                            .runtime
                            .monitor
                            .lock()
                            .map_err(failure)?
                            .has_active_wake_sources();
                        if start.reason == maho_ext_api::SessionReason::Reload && active {
                            let parked = crate::parked_wait::find_parked_goal_wait(
                                &ctx.session_manager.get_branch(),
                                &goal.id,
                            );
                            self.backstop(ctx, goal, parked.as_ref()).await?;
                        } else if let Some(count) = Some(
                            crate::index::count_trailing_goal_continuation_entries(
                                &ctx.session_manager.get_branch(),
                            ),
                        )
                        .filter(|count| {
                            usize::try_from(GOAL_CONTINUATION_CAP).is_ok_and(|cap| *count >= cap)
                        }) {
                            self.runtime.arm_suppressed_load_resume().await;
                            ctx.ui.notify(&format!("Goal auto-continuation suppressed for this resumed session ({count} historical continuations). Send a message to resume."),maho_ext_api::NotificationType::Info);
                        } else {
                            self.queue(ctx, goal, GoalContinuationPath::SessionStart)
                                .await?;
                        }
                    }
                }
            }
            ExtensionEvent::AgentStart if self.pending.swap(false, Ordering::AcqRel) => {
                self.runtime
                    .monitor
                    .lock()
                    .map_err(failure)?
                    .note_continuation_started();
            }
            ExtensionEvent::AgentEnd {
                messages,
                aborted,
                abort_source,
                will_retry,
            } => {
                let ended = maho_core::agent_abort_provenance::AgentEndEvent {
                    messages: messages.clone(),
                    aborted: aborted.unwrap_or(false),
                    abort_source: *abort_source,
                    will_retry: will_retry.unwrap_or(false),
                };
                if ended.aborted
                    && ended.abort_source == Some(maho_ext_api::AbortSource::User)
                    && crate::stop_pause::stop_hold_live(ctx)
                    && let Some(goal) = goal.filter(|goal| goal.status == GoalStatus::Paused)
                {
                    crate::stop_pause::mark_stop_paused(&self.api, &goal.id)?;
                }
                if crate::agent_end_continuation::goal_agent_end_route(goal, &ended)
                    == crate::agent_end_continuation::GoalAgentEndRoute::AgentEnd
                    && should_queue_goal_continuation_after_agent_end(
                        goal,
                        ctx.has_pending_messages()?,
                        messages,
                    )
                    && let Some(goal) = goal.filter(|goal| goal.status == GoalStatus::Active)
                {
                    let (sources, user, progress) = {
                        let mut monitor = self.runtime.monitor.lock().map_err(failure)?;
                        (
                            monitor.has_active_wake_sources(),
                            monitor.ended_turn_was_user_initiated,
                            std::mem::take(&mut monitor.last_turn_progress),
                        )
                    };
                    let branch = ctx.session_manager.get_branch();
                    let todos = crate::todo_gate::branch_todos(&branch);
                    let open = todos
                        .iter()
                        .filter(|todo| maho_ext_todotools::todo_format::is_incomplete_todo(todo))
                        .count();
                    let signature = build_goal_continuation_signature(
                        goal,
                        open,
                        todos.len(),
                        &hash_assistant_text(&crate::lifecycle_helpers::last_assistant_text(
                            messages,
                        )),
                    );
                    // omo#10280: progress is a new tool effect, a todo change, or human input;
                    // varied narration still resets the consecutive streak but not the no-progress count.
                    let signature_changed = goal
                        .last_continuation_signature
                        .as_ref()
                        .is_some_and(|previous| previous != &signature);
                    let todo_progress = crate::continuation::has_goal_todo_progress(
                        goal.last_continuation_signature.as_deref(),
                        Some(&signature),
                    );
                    let made_progress =
                        progress.tool_effect || progress.human_input || todo_progress;
                    let reset = !user && (made_progress || signature_changed);
                    let refreshed = if reset {
                        crate::store::reset_continuation_streak_with_progress(
                            &(self.reference)(ctx),
                            progress.human_input,
                            made_progress,
                        )
                        .await
                        .map_err(failure)?
                    } else {
                        None
                    };
                    let goal = refreshed.as_ref().unwrap_or(goal);
                    self.runtime
                        .monitor
                        .lock()
                        .map_err(failure)?
                        .record_idle_reply(
                            messages,
                            progress,
                            progress.new_tool_effect || progress.human_input || todo_progress,
                        );
                    if user {
                        let mut monitor = self.runtime.monitor.lock().map_err(failure)?;
                        monitor.ended_turn_was_user_initiated = false;
                        // A user turn that ends with a live wake source parks on it instead of
                        // arming the grace (senpi#5160).
                        if !sources {
                            monitor.arm_timer(
                                crate::wait_progress::GoalWaitKind::UserGrace,
                                10000.0,
                                10000.0,
                                false,
                                (self.now)(),
                            );
                        }
                    }
                    if sources {
                        self.backstop(ctx, goal, None).await?;
                    } else if !user {
                        self.queue(ctx, goal, GoalContinuationPath::Immediate)
                            .await?;
                    }
                }
                let sources = self
                    .runtime
                    .monitor
                    .lock()
                    .map_err(failure)?
                    .live_wake_sources();
                let outcome = self
                    .todo_backstop
                    .lock()
                    .map_err(failure)?
                    .after_agent_end(
                        &self.api,
                        ctx,
                        &ended,
                        goal,
                        (self.pending.load(Ordering::Acquire), &sources),
                        ctx.todo_turn_end_backstop_enabled()?,
                    )?;
                let input = crate::turn_end_liveness_report::collect_turn_end_liveness_input(
                    ctx,
                    &ended,
                    goal,
                    Some(&outcome),
                    (
                        crate::turn_end_liveness_report::deadline_stop_pending(ctx),
                        self.pending.load(Ordering::Acquire),
                    ),
                    &*self.runtime.monitor.lock().map_err(failure)?,
                    (self.now)() as i64,
                )?;
                crate::turn_end_liveness_report::report_turn_end_liveness(&self.api, ctx, &input);
                if let Some(service) = self.neutral_lifecycle.lock().map_err(failure)?.as_ref() {
                    service.turn_end(serde_json::to_value(&input).map_err(failure)?);
                }
                *self
                    .last_agent_end
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(ended.clone());
                *self
                    .last_todo_outcome
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(outcome.clone());
                *self.last_facts.lock().map_err(failure)? =
                    Some(crate::lifecycle_facts::GoalLifecycleFacts {
                        goal: goal.cloned(),
                        input: Some(input),
                        todo_outcome: Some(outcome.clone()),
                    });
                self.lifecycle.goal_lifecycle_changed(goal);
            }
            ExtensionEvent::HeldWakesReleased { sources } => {
                if let Some(goal) = goal.filter(|goal| {
                    goal.status == GoalStatus::Active
                        && crate::stop_pause::paused_by_stop(ctx, &goal.id)
                }) {
                    crate::stop_pause::mark_stop_resumed(&self.api, &goal.id)?;
                    self.queue(ctx, goal, GoalContinuationPath::SessionStart)
                        .await?;
                    return self.reconcile(ctx).await;
                }
                if !sources.contains_key("goal") {
                    return Ok(());
                }
                let current = crate::store::read_goal(&(self.reference)(ctx)).map_err(failure)?;
                let Some(goal) = current.filter(|goal| goal.status == GoalStatus::Active) else {
                    return Ok(());
                };
                self.runtime
                    .monitor
                    .lock()
                    .map_err(failure)?
                    .note_continuation_started();
                self.queue(ctx, &goal, GoalContinuationPath::SessionStart)
                    .await?;
            }
            ExtensionEvent::AgentSettled => {
                // A provider failure backs off into an armed `providerRetry` timer instead of
                // sealing the turn; `reconcile` below arms it and its delivery queues the recovery.
                let recovery = self
                    .runtime
                    .monitor
                    .lock()
                    .map_err(failure)?
                    .after_agent_settled((self.now)());
                if let Some((path, recovery)) = recovery {
                    self.queue(ctx, &recovery.goal, path).await?;
                }
            }
            ExtensionEvent::InputDisposition {
                disposition:
                    maho_ext_api::InputDisposition::Started | maho_ext_api::InputDisposition::Queued,
                ..
            } => {
                self.todo_backstop.lock().map_err(failure)?.reset_chain();
                self.pending.store(false, Ordering::Release);
            }
            ExtensionEvent::SessionAbort => {
                if let Some(goal) = goal.filter(|goal| goal.status == GoalStatus::Paused)
                    && crate::stop_pause::stop_hold_live(ctx)
                {
                    crate::stop_pause::mark_stop_paused(&self.api, &goal.id)?;
                }
                self.pending.store(false, Ordering::Release);
            }
            ExtensionEvent::SessionShutdown(_) => {
                self.lifecycle.retire();
                self.neutral_lifecycle.lock().map_err(failure)?.take();
                *self.last_facts.lock().map_err(failure)? = None;
                *self
                    .last_agent_end
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
                *self
                    .last_todo_outcome
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
                self.pending.store(false, Ordering::Release);
                self.unsubscribe_wait_interrupt();
                self.subscriptions.lock().map_err(failure)?.clear();
                *self.context.lock().map_err(failure)? = None;
                self.timer.lock().await.cancel().await?;
                self.wait.lock().await.stop().await?;
                return Ok(());
            }
            _ => {}
        }
        self.reconcile(ctx).await
    }
}
fn failure(error: impl std::fmt::Display) -> ExtensionFailure {
    ExtensionFailure::new(error.to_string())
}
#[cfg(test)]
mod tests {
    use super::*;
    struct Capture(Mutex<Vec<maho_ext_api::CustomMessage>>);
    impl maho_ext_api::ExtensionActions for Capture {
        fn send_message(
            &self,
            message: maho_ext_api::CustomMessage,
            _: maho_ext_api::SendMessageOptions,
        ) -> Result<(), ExtensionFailure> {
            self.0.lock().unwrap().push(message);
            Ok(())
        }
        fn send_user_message(
            &self,
            _: maho_ext_api::UserMessageContent,
            _: maho_ext_api::SendUserMessageOptions,
        ) -> Result<(), ExtensionFailure> {
            panic!("unexpected user message")
        }
        fn append_entry(
            &self,
            _: &str,
            _: Option<serde_json::Value>,
        ) -> Result<(), ExtensionFailure> {
            Ok(())
        }
        fn get_all_tools(&self) -> Result<Vec<maho_ext_api::ToolInfo>, ExtensionFailure> {
            Ok(Vec::new())
        }
    }
    #[tokio::test]
    async fn backstop_real_branch_delivers_caps_and_resets_on_progress() {
        use maho_ext_api::*;
        struct Branch {
            entries: Mutex<Vec<SessionEntry>>,
            actions: Arc<dyn ExtensionContextActions>,
        }
        impl ToolSessionManager for Branch {
            fn session_id(&self) -> &str {
                "backstop"
            }
            fn session_file(&self) -> Option<&std::path::Path> {
                None
            }
        }
        impl SessionManager for Branch {
            fn get_entries(&self) -> Vec<SessionEntry> {
                self.entries.lock().unwrap().clone()
            }
            fn get_branch(&self) -> Vec<SessionEntry> {
                self.get_entries()
            }
            fn get_leaf_id(&self) -> Option<String> {
                None
            }
            fn get_session_name(&self) -> Option<String> {
                None
            }
            fn extension_context_actions(&self) -> Option<&dyn ExtensionContextActions> {
                Some(self.actions.as_ref())
            }
        }
        let mut ctx = crate::test_context::context();
        let session = crate::test_context::bind_session(&mut ctx);
        let entry = |remaining: bool| SessionEntry {
            id: "todo".into(),
            parent_id: None,
            timestamp: String::new(),
            kind: "message".into(),
            data: serde_json::json!({"message":{"role":"toolResult","toolName":"todo","details":{"op":"init","phases":[{"name":"Build","tasks":[{"content":"Write parser","status":if remaining {"in_progress"}else{"completed"}},{"content":"Wire parser","status":"pending"}]}],"storage":"memory"}}}),
        };
        let branch = Arc::new(Branch {
            entries: Mutex::new(vec![entry(true)]),
            actions: session.extension_context_actions(),
        });
        ctx.session_manager = branch.clone();
        let capture = Arc::new(Capture(Mutex::new(Vec::new())));
        let transport = ExtensionRuntime::default();
        transport.bind(capture.clone());
        let api = ExtensionApi::new(
            LoadedExtension::new("goal", "/tmp".into(), Default::default()),
            Default::default(),
            Default::default(),
            transport,
        );
        let event = maho_core::agent_abort_provenance::AgentEndEvent {
            messages: vec![maho_agent::types::AgentMessage::Llm(
                maho_ai::types::Message::Assistant(std::sync::Arc::new(
                    maho_ai::providers::faux::faux_assistant_message(
                        "Continuing parser work.",
                        Default::default(),
                    ),
                )),
            )],
            aborted: false,
            abort_source: None,
            will_retry: false,
        };
        let mut backstop = crate::todo_owed_backstop::TodoOwedBackstop::default();
        assert_eq!(
            backstop
                .after_agent_end(&api, &ctx, &event, None, (false, &["child".into()]), true)
                .unwrap(),
            "waiting"
        );
        assert!(capture.0.lock().unwrap().is_empty());
        for expected in ["delivered", "delivered", "capped", "cap"] {
            assert_eq!(
                backstop
                    .after_agent_end(&api, &ctx, &event, None, (false, &[]), true)
                    .unwrap(),
                expected
            );
        }
        assert_eq!(capture.0.lock().unwrap().len(), 2);
        branch.entries.lock().unwrap()[0] = entry(false);
        assert_eq!(
            backstop
                .after_agent_end(&api, &ctx, &event, None, (false, &[]), true)
                .unwrap(),
            "delivered"
        );
        assert_eq!(capture.0.lock().unwrap().len(), 3);
        backstop.reset_chain();
        assert_eq!(
            backstop
                .after_agent_end(&api, &ctx, &event, None, (false, &[]), false)
                .unwrap(),
            "disabled"
        );
        let mut aborted = event.clone();
        aborted.aborted = true;
        assert_eq!(
            backstop
                .after_agent_end(&api, &ctx, &aborted, None, (false, &[]), true)
                .unwrap(),
            "not-clean"
        );
        let mut question = event.clone();
        question.messages = vec![maho_agent::types::AgentMessage::Llm(
            maho_ai::types::Message::Assistant(std::sync::Arc::new(
                maho_ai::providers::faux::faux_assistant_message(
                    "Which parser?",
                    Default::default(),
                ),
            )),
        )];
        assert_eq!(
            backstop
                .after_agent_end(&api, &ctx, &question, None, (false, &[]), true)
                .unwrap(),
            "question"
        );
        ctx.mode = ExtensionMode::Print;
        assert_eq!(
            backstop
                .after_agent_end(&api, &ctx, &event, None, (false, &[]), true)
                .unwrap(),
            "non-interactive"
        );
        ctx.mode = ExtensionMode::Tui;
        branch.entries.lock().unwrap().clear();
        assert_eq!(
            backstop
                .after_agent_end(&api, &ctx, &event, None, (false, &[]), true)
                .unwrap(),
            "no-open-tasks"
        );
        session.dispose().await;
    }
    #[tokio::test]
    async fn concurrent_admission_delivers_once_and_records_before_followup() {
        let dir = tempfile::tempdir().unwrap();
        let reference = crate::types::GoalStoreRef {
            base_dir: dir.path().into(),
            thread_id: "s".into(),
        };
        let stored = reference.clone();
        let resolver: crate::accounting_hooks::GoalStoreReference =
            Arc::new(move |_| stored.clone());
        let runtime = Arc::new(GoalRuntime::new(resolver.clone(), Arc::new(|| 0.0)));
        let capture = Arc::new(Capture(Mutex::new(Vec::new())));
        let transport = maho_ext_api::ExtensionRuntime::default();
        transport.bind(capture.clone());
        let api = ExtensionApi::new(
            maho_ext_api::LoadedExtension::new("goal", "/tmp".into(), Default::default()),
            Default::default(),
            Default::default(),
            transport,
        );
        let owner = Arc::new(GoalDelivery::new(
            runtime.clone(),
            resolver,
            Arc::new(|| 0.0),
            &api,
        ));
        let mut ctx = crate::test_context::context();
        let session = crate::test_context::bind_session(&mut ctx);
        ctx.has_ui = false;
        let goal = crate::store::create_goal(&reference, "work", None, 0)
            .await
            .unwrap();
        let (first, second) = tokio::join!(
            owner.queue(&ctx, &goal, GoalContinuationPath::SessionStart),
            owner.queue(&ctx, &goal, GoalContinuationPath::SessionStart)
        );
        first.unwrap();
        second.unwrap();
        assert_eq!(capture.0.lock().unwrap().len(), 1);
        assert_eq!(
            crate::store::read_goal(&reference)
                .unwrap()
                .unwrap()
                .consecutive_continuations,
            Some(1)
        );
        assert!(!capture.0.lock().unwrap()[0].display);
        runtime
            .event(
                &ExtensionEvent::SessionShutdown(maho_ext_api::SessionShutdownEvent {
                    closed: false,
                    reason: maho_ext_api::SessionReason::Quit,
                    target_session_file: None,
                    signal: None,
                }),
                &ctx,
            )
            .await
            .unwrap();
        session.dispose().await;
    }
    #[tokio::test]
    async fn agent_settled_delivers_staged_provider_recovery() {
        use maho_ext_api::*;
        let dir = tempfile::tempdir().unwrap();
        let reference = crate::types::GoalStoreRef {
            base_dir: dir.path().into(),
            thread_id: "s".into(),
        };
        let stored = reference.clone();
        let resolver: crate::accounting_hooks::GoalStoreReference =
            Arc::new(move |_| stored.clone());
        let runtime = Arc::new(GoalRuntime::new(resolver.clone(), Arc::new(|| 2000.0)));
        let goal = crate::store::create_goal(&reference, "work", None, 0)
            .await
            .unwrap();
        let capture = Arc::new(Capture(Mutex::new(Vec::new())));
        let transport = ExtensionRuntime::default();
        transport.bind(capture.clone());
        let api = ExtensionApi::new(
            LoadedExtension::new("goal", "/tmp".into(), Default::default()),
            Default::default(),
            Default::default(),
            transport,
        );
        let owner = Arc::new(GoalDelivery::new(
            runtime.clone(),
            resolver,
            Arc::new(|| 2000.0),
            &api,
        ));
        let mut context = crate::test_context::context();
        let session = crate::test_context::bind_session(&mut context);
        context.has_ui = false;
        let mut assistant =
            maho_ai::providers::faux::faux_assistant_message("", Default::default());
        assistant.stop_reason = maho_ai::types::StopReason::Error;
        assistant.error_message = Some("provider transport unavailable".into());
        let message = maho_agent::types::AgentMessage::Llm(maho_ai::types::Message::Assistant(
            std::sync::Arc::new(assistant),
        ));
        runtime
            .event(
                &ExtensionEvent::AgentEnd {
                    messages: vec![message],
                    aborted: Some(false),
                    abort_source: None,
                    will_retry: Some(false),
                },
                &context,
            )
            .await
            .unwrap();
        owner
            .event(&ExtensionEvent::AgentSettled, &context, Some(&goal))
            .await
            .unwrap();
        assert_eq!(capture.0.lock().unwrap().len(), 1);
        assert_eq!(
            crate::store::read_goal(&reference)
                .unwrap()
                .unwrap()
                .consecutive_continuations,
            Some(1)
        );
        runtime
            .event(
                &ExtensionEvent::SessionShutdown(SessionShutdownEvent {
                    closed: false,
                    reason: SessionReason::Quit,
                    target_session_file: None,
                    signal: None,
                }),
                &context,
            )
            .await
            .unwrap();
        session.dispose().await;
    }
    #[tokio::test]
    async fn session_start_queues_active_goal_and_suppresses_continuation_flood() {
        use maho_ext_api::*;
        let dir = tempfile::tempdir().unwrap();
        let reference = crate::types::GoalStoreRef {
            base_dir: dir.path().into(),
            thread_id: "s".into(),
        };
        let stored = reference.clone();
        let resolver: crate::accounting_hooks::GoalStoreReference =
            Arc::new(move |_| stored.clone());
        let runtime = Arc::new(GoalRuntime::new(resolver.clone(), Arc::new(|| 0.0)));
        let goal = crate::store::create_goal(&reference, "work", None, 0)
            .await
            .unwrap();
        let capture = Arc::new(Capture(Mutex::new(Vec::new())));
        let transport = ExtensionRuntime::default();
        transport.bind(capture.clone());
        let api = ExtensionApi::new(
            LoadedExtension::new("goal", "/tmp".into(), Default::default()),
            Default::default(),
            Default::default(),
            transport,
        );
        let owner = Arc::new(GoalDelivery::new(
            runtime.clone(),
            resolver,
            Arc::new(|| 0.0),
            &api,
        ));
        let mut context = crate::test_context::context();
        let session = crate::test_context::bind_session(&mut context);
        context.has_ui = false;
        runtime
            .event(
                &ExtensionEvent::SessionStart(SessionStartEvent {
                    sizes_only: false,
                    reason: SessionReason::Startup,
                    initial_model_provenance: None,
                    previous_session_file: None,
                    attended: None,
                }),
                &context,
            )
            .await
            .unwrap();
        owner
            .event(
                &ExtensionEvent::SessionStart(SessionStartEvent {
                    sizes_only: false,
                    reason: SessionReason::Startup,
                    initial_model_provenance: None,
                    previous_session_file: None,
                    attended: None,
                }),
                &context,
                Some(&goal),
            )
            .await
            .unwrap();
        assert_eq!(capture.0.lock().unwrap().len(), 1);
        let flood = vec![
            SessionEntry {
                id: "c".into(),
                parent_id: None,
                timestamp: String::new(),
                kind: "custom_message".into(),
                data: serde_json::json!({"customType":"goal-continuation"})
            };
            usize::try_from(crate::continuation::GOAL_CONTINUATION_CAP).unwrap()
        ];
        struct Flood(Vec<SessionEntry>);
        impl ToolSessionManager for Flood {
            fn session_id(&self) -> &str {
                "s"
            }
            fn session_file(&self) -> Option<&std::path::Path> {
                None
            }
        }
        impl SessionManager for Flood {
            fn get_entries(&self) -> Vec<SessionEntry> {
                self.0.clone()
            }
            fn get_branch(&self) -> Vec<SessionEntry> {
                self.0.clone()
            }
            fn get_leaf_id(&self) -> Option<String> {
                None
            }
            fn get_session_name(&self) -> Option<String> {
                None
            }
        }
        context.session_manager = Arc::new(Flood(flood));
        owner
            .event(
                &ExtensionEvent::SessionStart(SessionStartEvent {
                    sizes_only: false,
                    reason: SessionReason::Startup,
                    initial_model_provenance: None,
                    previous_session_file: None,
                    attended: None,
                }),
                &context,
                Some(&goal),
            )
            .await
            .unwrap();
        assert_eq!(capture.0.lock().unwrap().len(), 1);
        runtime
            .event(
                &ExtensionEvent::SessionShutdown(SessionShutdownEvent {
                    closed: false,
                    reason: SessionReason::Quit,
                    target_session_file: None,
                    signal: None,
                }),
                &context,
            )
            .await
            .unwrap();
        session.dispose().await;
    }
    mod no_progress_guard {
        //! Port of test/suite/regressions/omo-10280-goal-no-progress-guard.test.ts (senpi 903b8336),
        //! driven through the real agent_start/agent_end handlers of the runtime and delivery owner.
        use super::*;
        use maho_agent::types::{AgentMessage, CustomAgentMessage};
        use maho_ai::types::{Message, StopReason};
        use maho_ext_api::{
            ExtensionContextActions, ExtensionRuntime, LoadedExtension, SessionEntry,
            SessionManager, SessionReason, SessionShutdownEvent, ToolSessionManager,
        };
        struct Branch {
            entries: Mutex<Vec<SessionEntry>>,
            actions: Arc<dyn ExtensionContextActions>,
        }
        impl ToolSessionManager for Branch {
            fn session_id(&self) -> &str {
                "no-progress"
            }
            fn session_file(&self) -> Option<&std::path::Path> {
                None
            }
        }
        impl SessionManager for Branch {
            fn get_entries(&self) -> Vec<SessionEntry> {
                self.entries.lock().unwrap().clone()
            }
            fn get_branch(&self) -> Vec<SessionEntry> {
                self.get_entries()
            }
            fn get_leaf_id(&self) -> Option<String> {
                None
            }
            fn get_session_name(&self) -> Option<String> {
                None
            }
            fn extension_context_actions(&self) -> Option<&dyn ExtensionContextActions> {
                Some(self.actions.as_ref())
            }
        }
        fn assistant(text: &str) -> maho_ai::types::AssistantMessage {
            maho_ai::providers::faux::faux_assistant_message(text, Default::default())
        }
        fn narration(text: &str) -> Vec<AgentMessage> {
            vec![AgentMessage::Llm(Message::Assistant(std::sync::Arc::new(
                assistant(text),
            )))]
        }
        fn tool_turn(
            turn: usize,
            name: &str,
            arguments: serde_json::Value,
            text: &str,
            is_error: bool,
        ) -> Vec<AgentMessage> {
            let serde_json::Value::Object(arguments) = arguments else {
                panic!("arguments must be an object")
            };
            let call = maho_ai::providers::faux::faux_assistant_message(
                vec![maho_ai::providers::faux::faux_tool_call(
                    name,
                    arguments,
                    Some("call"),
                )],
                maho_ai::providers::faux::FauxAssistantMessageOptions {
                    stop_reason: Some(StopReason::ToolUse),
                    ..Default::default()
                },
            );
            let result = serde_json::from_value(serde_json::json!({
                "role": "toolResult", "toolCallId": "call", "toolName": name,
                "content": [{"type": "text", "text": text}], "isError": is_error, "timestamp": 0
            }))
            .unwrap();
            let mut messages = vec![
                AgentMessage::Llm(Message::Assistant(std::sync::Arc::new(call))),
                AgentMessage::Llm(Message::ToolResult(result)),
            ];
            messages.extend(narration(&format!(
                "step {turn} ({name}): looked at the result again"
            )));
            messages
        }
        fn edit_turn(turn: usize) -> Vec<AgentMessage> {
            tool_turn(
                turn,
                "edit",
                serde_json::json!({"path": format!("src/step-{turn}.ts"), "newText": format!("export const step = {turn};")}),
                &format!("Edited src/step-{turn}.ts"),
                false,
            )
        }
        fn test_run_output(turn: usize) -> String {
            format!(
                "(fail) parser > rejects empty input [0.41ms]\n 0 pass\n 1 fail\nRan 1 test across 1 file. [{:.2}ms]\nstarted 2026-10-17T18:{:02}:07Z pid {} run {:x}",
                40.0 + turn as f64 * 0.37,
                turn % 60,
                4100 + turn,
                0x9f3a_2b10_usize + turn
            )
        }
        fn same_failing_test_turn(turn: usize) -> Vec<AgentMessage> {
            tool_turn(
                turn,
                "bash",
                serde_json::json!({"command": "bun test src/parser.test.ts"}),
                &test_run_output(turn),
                true,
            )
        }
        fn swallowed_exit_with_counter_arg_turn(turn: usize) -> Vec<AgentMessage> {
            tool_turn(
                turn,
                "bash",
                serde_json::json!({"command": format!("bun test src/parser.test.ts --bail={turn}; true")}),
                &test_run_output(turn),
                false,
            )
        }
        fn same_status_peek_turn(turn: usize) -> Vec<AgentMessage> {
            tool_turn(
                turn,
                "bash_output",
                serde_json::json!({"bash_id": "bash_3"}),
                "(no new output)",
                false,
            )
        }
        fn advancing_poll_turn(turn: usize) -> Vec<AgentMessage> {
            tool_turn(
                turn,
                "bash_output",
                serde_json::json!({"bash_id": "bash_3"}),
                &format!("building {turn}/200 modules [{:.1}s]", turn as f64 * 1.7),
                false,
            )
        }
        fn monitor_notification(human_input: bool) -> AgentMessage {
            let mut monitor = serde_json::json!({"id":"bash_7","description":"team chat","eventCount":1,"kinds":["line"]});
            if human_input {
                monitor["humanInput"] = true.into();
            }
            AgentMessage::Custom(CustomAgentMessage::Custom(
                serde_json::from_value(serde_json::json!({
                    "role": "custom",
                    "customType": crate::continuation::MONITOR_NOTIFICATION_CUSTOM_TYPE,
                    "content": "<system-reminder>Monitor event(team chat): can you also check the logs?</system-reminder>",
                    "display": false,
                    "details": {"monitors": [monitor]},
                    "timestamp": 1
                }))
                .unwrap(),
            ))
        }
        /// Records sent continuations and appended entries, and signals every send.
        #[derive(Default)]
        struct Sent {
            messages: Mutex<Vec<maho_ext_api::CustomMessage>>,
            entries: Mutex<Vec<(String, Option<serde_json::Value>)>>,
            changed: tokio::sync::Notify,
        }
        impl maho_ext_api::ExtensionActions for Sent {
            fn send_message(
                &self,
                message: maho_ext_api::CustomMessage,
                _: maho_ext_api::SendMessageOptions,
            ) -> Result<(), ExtensionFailure> {
                self.messages.lock().unwrap().push(message);
                self.changed.notify_one();
                Ok(())
            }
            fn send_user_message(
                &self,
                _: maho_ext_api::UserMessageContent,
                _: maho_ext_api::SendUserMessageOptions,
            ) -> Result<(), ExtensionFailure> {
                panic!("unexpected user message")
            }
            fn append_entry(
                &self,
                kind: &str,
                data: Option<serde_json::Value>,
            ) -> Result<(), ExtensionFailure> {
                self.entries.lock().unwrap().push((kind.into(), data));
                Ok(())
            }
            fn get_all_tools(&self) -> Result<Vec<maho_ext_api::ToolInfo>, ExtensionFailure> {
                Ok(Vec::new())
            }
        }
        struct Harness {
            reference: crate::types::GoalStoreRef,
            runtime: Arc<GoalRuntime>,
            owner: Arc<GoalDelivery>,
            capture: Arc<Sent>,
            branch: Arc<Branch>,
            context: ExtensionContext,
            now: Arc<dyn Fn() -> f64 + Send + Sync>,
            session: maho_core::agent_session::AgentSession,
            _dir: tempfile::TempDir,
        }
        impl Harness {
            async fn start() -> Self {
                Self::start_with_now(Arc::new(|| 0.0)).await
            }
            /// A harness whose clock follows tokio time, for paused-clock tests of the timers.
            async fn start_with_clock() -> Self {
                let started = tokio::time::Instant::now();
                Self::start_with_now(Arc::new(move || started.elapsed().as_secs_f64() * 1000.0))
                    .await
            }
            async fn start_with_now(now: Arc<dyn Fn() -> f64 + Send + Sync>) -> Self {
                let dir = tempfile::tempdir().unwrap();
                let reference = crate::types::GoalStoreRef {
                    base_dir: dir.path().into(),
                    thread_id: "s".into(),
                };
                let stored = reference.clone();
                let resolver: crate::accounting_hooks::GoalStoreReference =
                    Arc::new(move |_| stored.clone());
                let runtime = Arc::new(GoalRuntime::new(resolver.clone(), now.clone()));
                let capture = Arc::new(Sent::default());
                let transport = ExtensionRuntime::default();
                transport.bind(capture.clone());
                let api = ExtensionApi::new(
                    LoadedExtension::new("goal", "/tmp".into(), Default::default()),
                    Default::default(),
                    Default::default(),
                    transport,
                );
                let owner = Arc::new(GoalDelivery::new(
                    runtime.clone(),
                    resolver,
                    now.clone(),
                    &api,
                ));
                let mut context = crate::test_context::context();
                let session = crate::test_context::bind_session(&mut context);
                context.has_ui = false;
                let branch = Arc::new(Branch {
                    entries: Mutex::new(Vec::new()),
                    actions: session.extension_context_actions(),
                });
                context.session_manager = branch.clone();
                crate::store::create_goal(&reference, "Keep working", None, 0)
                    .await
                    .unwrap();
                Self {
                    reference,
                    runtime,
                    owner,
                    capture,
                    branch,
                    context,
                    now,
                    session,
                    _dir: dir,
                }
            }
            async fn start_session(&self) {
                self.dispatch(ExtensionEvent::SessionStart(
                    maho_ext_api::SessionStartEvent {
                        sizes_only: false,
                        reason: SessionReason::Startup,
                        initial_model_provenance: None,
                        previous_session_file: None,
                        attended: None,
                    },
                ))
                .await;
            }
            /// What a `wake_source_state` publication does, then the owner's reconcile.
            async fn set_wake_sources(&self, count: f64) {
                self.runtime.monitor.lock().unwrap().set_wake_source_count(
                    "terminal-monitors",
                    count,
                    &[],
                    (self.now)(),
                    1_800_000.0,
                );
                self.owner.reconcile(&self.context).await.unwrap();
            }
            fn scheduled(&self) -> Option<crate::wait_progress::GoalWaitKind> {
                self.runtime
                    .monitor
                    .lock()
                    .unwrap()
                    .scheduled_continuation()
            }
            /// `runTurns`: ends each turn in order, stopping once the goal is paused.
            async fn run(&self, turns: Vec<Vec<AgentMessage>>) {
                for messages in turns {
                    if paused(&self.goal()) {
                        break;
                    }
                    self.turn(messages).await;
                }
            }
            async fn wait_for_sent(&self, count: usize) {
                tokio::time::timeout(std::time::Duration::from_secs(3600), async {
                    while self.sent() < count {
                        self.capture.changed.notified().await;
                    }
                })
                .await
                .expect("goal continuation delivered");
            }
            fn stopped_entries(&self, reason: &str) -> usize {
                self.capture
                    .entries
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|(kind, data)| {
                        kind == "goal-continuation-stopped"
                            && data.as_ref().and_then(|data| data["reason"].as_str())
                                == Some(reason)
                    })
                    .count()
            }
            async fn dispatch(&self, event: ExtensionEvent) {
                let goal = self.runtime.event(&event, &self.context).await.unwrap();
                self.owner
                    .event(&event, &self.context, goal.as_ref())
                    .await
                    .unwrap();
            }
            async fn turn(&self, messages: Vec<AgentMessage>) {
                self.dispatch(ExtensionEvent::AgentStart).await;
                let last = messages
                    .iter()
                    .rev()
                    .find_map(AgentMessage::as_assistant)
                    .unwrap();
                self.branch.entries.lock().unwrap().push(SessionEntry {
                    id: "a".into(),
                    parent_id: None,
                    timestamp: String::new(),
                    kind: "message".into(),
                    data: serde_json::json!({"message": last}),
                });
                self.dispatch(ExtensionEvent::AgentEnd {
                    messages,
                    aborted: Some(false),
                    abort_source: None,
                    will_retry: Some(false),
                })
                .await;
            }
            fn sent(&self) -> usize {
                self.capture.messages.lock().unwrap().len()
            }
            fn goal(&self) -> Goal {
                crate::store::read_goal(&self.reference).unwrap().unwrap()
            }
            async fn finish(self) {
                self.dispatch(ExtensionEvent::SessionShutdown(SessionShutdownEvent {
                    closed: false,
                    reason: SessionReason::Quit,
                    target_session_file: None,
                    signal: None,
                }))
                .await;
                self.session.dispose().await;
            }
        }
        const LIMIT: usize = crate::continuation::GOAL_NO_PROGRESS_CONTINUATION_LIMIT as usize;
        const IDLE: usize = crate::continuation::GOAL_IDLE_REPLY_STREAK as usize;
        /// Reworded idle replies: no two normalize to the same text, so an exact-hash streak never forms.
        const IDLE_REPLIES: [&str; 4] = [
            "I read this as a no-verdict wake - I'll remain idle and stop immediately. Waiting.",
            "I read this as another no-verdict wake - I'll stay idle and stop immediately. Waiting.",
            "Still no verdict; staying idle and stopping now.",
            "No verdict yet, so I remain idle.",
        ];
        fn idle_turns(count: usize) -> Vec<Vec<AgentMessage>> {
            (0..count)
                .map(|index| narration(IDLE_REPLIES[index % IDLE_REPLIES.len()]))
                .collect()
        }
        fn recheck_turn(turn: usize) -> Vec<AgentMessage> {
            tool_turn(
                turn,
                "bash",
                serde_json::json!({"command": format!("test -f verdict.md # {turn}")}),
                "verdict.md: absent",
                false,
            )
        }
        fn with_monitor_event(text: &str) -> Vec<AgentMessage> {
            let mut messages = vec![monitor_notification(false)];
            messages.extend(narration(text));
            messages
        }
        fn assert_blocked_no_progress(goal: &Goal) {
            assert_eq!(goal.status, GoalStatus::Blocked);
            assert_eq!(
                goal.blocked_reason.as_deref(),
                Some(crate::continuation_recovery::NO_PROGRESS_BLOCKED_REASON)
            );
        }
        fn paused(goal: &Goal) -> bool {
            goal.status != GoalStatus::Active || goal.continuation_stopped_at.is_some()
        }
        fn assert_paused_idle(goal: &Goal) {
            assert_eq!(goal.status, GoalStatus::Active);
            assert!(goal.continuation_stopped_at.is_some());
            assert_eq!(goal.blocked_reason, None);
        }
        // senpi#5160 moved this stall from the no-progress guard to the idle-reply guard.
        #[tokio::test]
        async fn stops_a_varied_narration_loop_at_the_idle_reply_guard_long_before_this_one() {
            let harness = Harness::start().await;
            for index in 1..=LIMIT + 1 {
                harness
                    .turn(narration(&format!("still thinking about it, take {index}")))
                    .await;
            }
            assert_eq!(harness.sent(), IDLE - 1);
            assert_paused_idle(&harness.goal());
            assert!(harness.stopped_entries("idle") >= 1);
            harness.finish().await;
        }
        #[tokio::test]
        async fn never_stops_a_session_that_keeps_making_real_edits() {
            let harness = Harness::start().await;
            let turns = LIMIT + 20;
            for index in 1..=turns {
                harness.turn(edit_turn(index)).await;
            }
            assert_eq!(harness.sent(), turns);
            let goal = harness.goal();
            assert_eq!(goal.status, GoalStatus::Active);
            assert_eq!(goal.no_progress_continuations, Some(1));
            harness.finish().await;
        }
        #[tokio::test]
        async fn stops_tool_loops_that_fail_or_only_vary_noise_at_the_guard() {
            for loop_turn in [
                same_failing_test_turn as fn(usize) -> Vec<AgentMessage>,
                swallowed_exit_with_counter_arg_turn,
            ] {
                let harness = Harness::start().await;
                for index in 1..=LIMIT + 1 {
                    harness.turn(loop_turn(index)).await;
                }
                assert_eq!(harness.sent(), LIMIT);
                assert_blocked_no_progress(&harness.goal());
                harness.finish().await;
            }
        }
        #[tokio::test]
        async fn keeps_counting_a_poll_whose_build_counter_advances_as_progress() {
            let harness = Harness::start().await;
            let turns = LIMIT + 20;
            for index in 1..=turns {
                harness.turn(advancing_poll_turn(index)).await;
            }
            assert_eq!(harness.sent(), turns);
            assert_eq!(harness.goal().status, GoalStatus::Active);
            harness.finish().await;
        }
        #[tokio::test]
        async fn human_input_monitor_delivery_resets_the_guard_and_machine_status_does_not() {
            let harness = Harness::start().await;
            for index in 1..LIMIT {
                harness.turn(same_status_peek_turn(index)).await;
            }
            assert_eq!(
                harness.goal().no_progress_continuations,
                Some(LIMIT as u64 - 1)
            );
            let mut human = vec![monitor_notification(true)];
            human.extend(narration("on it, checking the logs"));
            harness.turn(human).await;
            let goal = harness.goal();
            assert_eq!(goal.status, GoalStatus::Active);
            assert_eq!(goal.no_progress_continuations, Some(1));
            assert_eq!(goal.unattended_continuations, Some(1));
            harness.finish().await;

            let harness = Harness::start().await;
            for index in 1..LIMIT {
                harness.turn(same_status_peek_turn(index)).await;
            }
            let mut machine = vec![monitor_notification(false)];
            machine.extend(narration("build is still running"));
            harness.turn(machine).await;
            assert_eq!(harness.goal().no_progress_continuations, Some(LIMIT as u64));
            harness.turn(narration("still waiting on the build")).await;
            assert_blocked_no_progress(&harness.goal());
            harness.finish().await;
        }
        // Port of test/suite/regressions/5160-goal-idle-reply-loop.test.ts (senpi f697e30f, c531b12d).
        #[tokio::test]
        async fn trips_the_idle_guard_on_reworded_tool_less_replies() {
            let harness = Harness::start().await;
            harness.run(idle_turns(IDLE)).await;
            assert_eq!(harness.sent(), IDLE - 1);
            assert_paused_idle(&harness.goal());
            assert_eq!(harness.stopped_entries("idle"), 1);
            harness.finish().await;
        }
        #[tokio::test]
        async fn still_trips_when_idle_replies_are_broken_only_by_an_unchanged_recheck() {
            let harness = Harness::start().await;
            let mut turns = Vec::new();
            for cycle in 1..=6 {
                turns.extend(idle_turns(3));
                turns.push(recheck_turn(cycle));
            }
            let total = turns.len();
            harness.run(turns).await;
            assert!(harness.sent() < total);
            assert_paused_idle(&harness.goal());
            harness.finish().await;
        }
        #[tokio::test(start_paused = true)]
        async fn pauses_resumably_with_an_idle_reason_and_the_next_user_turn_resumes_it() {
            let harness = Harness::start_with_clock().await;
            harness.run(idle_turns(IDLE)).await;
            assert_paused_idle(&harness.goal());
            assert_eq!(harness.stopped_entries("idle"), 1);
            let before = harness.sent();
            // What an accepted direct message does, then the user's own turn.
            crate::store::reset_continuation_streak(&harness.reference, true)
                .await
                .unwrap();
            harness.runtime.monitor.lock().unwrap().note_user_prompt();
            harness.turn(narration("Back on it.")).await;
            harness.wait_for_sent(before + 1).await;
            assert_eq!(harness.sent(), before + 1);
            let goal = harness.goal();
            assert_eq!(goal.status, GoalStatus::Active);
            assert_eq!(goal.continuation_stopped_at, None);
            harness.finish().await;
        }
        #[tokio::test]
        async fn resets_the_idle_streak_on_the_sessions_first_new_tool_effect() {
            let harness = Harness::start().await;
            let mut turns = idle_turns(IDLE - 1);
            turns.push(edit_turn(1));
            turns.extend(idle_turns(1));
            let total = turns.len();
            harness.run(turns).await;
            assert_eq!(harness.sent(), total);
            assert!(!paused(&harness.goal()));
            harness.finish().await;
        }
        #[tokio::test]
        async fn keeps_continuing_while_tool_using_turns_interleave_with_idle_replies() {
            let harness = Harness::start().await;
            let mut turns = Vec::new();
            for cycle in 1..=4 {
                turns.push(edit_turn(cycle));
                turns.extend(idle_turns(3));
            }
            let total = turns.len();
            harness.run(turns).await;
            assert_eq!(harness.sent(), total);
            assert!(!paused(&harness.goal()));
            harness.finish().await;
        }
        #[tokio::test(start_paused = true)]
        async fn parks_a_user_grace_continuation_on_a_live_wake_source_and_resumes_when_it_drains()
        {
            let harness = Harness::start_with_clock().await;
            harness.set_wake_sources(1.0).await;
            harness.runtime.monitor.lock().unwrap().note_user_prompt();
            harness
                .turn(narration("Armed a monitor for the build."))
                .await;
            assert_eq!(
                harness.scheduled(),
                Some(crate::wait_progress::GoalWaitKind::Monitor)
            );
            // Three grace periods pass with no grace timer and no delivery.
            tokio::time::sleep(std::time::Duration::from_millis(
                crate::continuation::GOAL_USER_GRACE_DELAY_MS * 3,
            ))
            .await;
            assert_eq!(
                harness.scheduled(),
                Some(crate::wait_progress::GoalWaitKind::Monitor)
            );
            assert_eq!(harness.sent(), 0);
            harness.set_wake_sources(0.0).await;
            harness.wait_for_sent(1).await;
            assert_eq!(
                harness.capture.messages.lock().unwrap()[0].custom_type,
                "goal-continuation"
            );
            harness.finish().await;
        }
        #[tokio::test(start_paused = true)]
        async fn parks_a_grace_timer_that_a_wake_source_outlived() {
            let harness = Harness::start_with_clock().await;
            harness.runtime.monitor.lock().unwrap().note_user_prompt();
            harness
                .turn(narration("Started the background build."))
                .await;
            assert_eq!(
                harness.scheduled(),
                Some(crate::wait_progress::GoalWaitKind::UserGrace)
            );
            harness.set_wake_sources(1.0).await;
            tokio::time::sleep(std::time::Duration::from_millis(
                crate::continuation::GOAL_USER_GRACE_DELAY_MS + 100,
            ))
            .await;
            assert_eq!(
                harness.scheduled(),
                Some(crate::wait_progress::GoalWaitKind::Monitor)
            );
            assert_eq!(harness.sent(), 0);
            harness.wait_for_sent(1).await;
            assert_eq!(harness.sent(), 1);
            harness.finish().await;
        }
        #[tokio::test(start_paused = true)]
        async fn does_not_pause_a_goal_whose_idle_replies_answered_monitor_wakes() {
            let harness = Harness::start_with_clock().await;
            harness.set_wake_sources(1.0).await;
            harness
                .turn(narration("Armed a monitor for the build."))
                .await;
            // Ten tool-less replies while waiting: backstop wakes alternate with monitor-event turns.
            for wake in 0..10 {
                let text = IDLE_REPLIES[wake % IDLE_REPLIES.len()];
                let messages = if wake % 2 == 0 {
                    harness.wait_for_sent(harness.sent() + 1).await;
                    narration(text)
                } else {
                    with_monitor_event(text)
                };
                harness.turn(messages).await;
                assert!(!paused(&harness.goal()));
            }
            let drained = harness.sent() + 1;
            harness.set_wake_sources(0.0).await;
            harness.wait_for_sent(drained).await;
            let before = harness.sent();
            let mut after = vec![narration(
                "The build finished green; moving on to the release notes.",
            )];
            after.extend(idle_turns(IDLE - 1));
            let total = after.len();
            harness.run(after).await;
            // The reply to the drain fire is not counted either, so seven more idle replies continue.
            assert_eq!(harness.sent(), before + total);
            assert!(!paused(&harness.goal()));
            harness.finish().await;
        }
        #[tokio::test]
        async fn holds_the_idle_count_on_a_reply_to_a_monitor_event() {
            let harness = Harness::start().await;
            harness.run(idle_turns(IDLE - 1)).await;
            harness
                .run(vec![with_monitor_event(
                    "The build log moved on; nothing to do yet.",
                )])
                .await;
            assert_eq!(harness.sent(), IDLE);
            assert!(!paused(&harness.goal()));
            // Held, not reset: the next idle reply is the eighth that counts.
            harness.run(idle_turns(1)).await;
            assert_eq!(harness.sent(), IDLE);
            assert_paused_idle(&harness.goal());
            harness.finish().await;
        }
        #[tokio::test(start_paused = true)]
        async fn starts_the_idle_count_over_when_a_waits_wake_sources_drain() {
            let harness = Harness::start_with_clock().await;
            harness.run(idle_turns(IDLE - 1)).await;
            harness.set_wake_sources(1.0).await;
            harness
                .run(vec![narration("Waiting on the deploy job.")])
                .await;
            assert_eq!(
                harness.scheduled(),
                Some(crate::wait_progress::GoalWaitKind::Monitor)
            );
            let drained = harness.sent() + 1;
            harness.set_wake_sources(0.0).await;
            harness.wait_for_sent(drained).await;
            let before = harness.sent();
            harness.run(vec![narration("The deploy finished.")]).await;
            assert_eq!(harness.sent(), before + 1);
            assert!(!paused(&harness.goal()));
            harness.finish().await;
        }
        #[tokio::test]
        async fn gives_a_goal_paused_as_idle_a_fresh_idle_count_after_a_resume() {
            let harness = Harness::start().await;
            harness.run(idle_turns(IDLE)).await;
            assert_paused_idle(&harness.goal());
            // `/goal resume` and an accepted message both clear the stop.
            crate::store::reset_continuation_streak(&harness.reference, true)
                .await
                .unwrap();
            let before = harness.sent();
            harness.turn(narration("Picking the work back up.")).await;
            assert_eq!(harness.sent(), before + 1);
            assert!(!paused(&harness.goal()));
            harness.finish().await;
        }
        // Port of test/suite/regressions/issue-4050-goal-wait-input.test.ts (senpi 940b786b, 0f86eb42).
        fn terminal_ui() -> Arc<crate::test_context::Ui> {
            let ui = Arc::new(crate::test_context::Ui::default());
            *ui.terminal_inputs.lock().unwrap() = Some(Vec::new());
            ui
        }
        fn terminal_handlers(
            ui: &crate::test_context::Ui,
        ) -> Vec<maho_ext_api::TerminalInputHandler> {
            ui.terminal_inputs
                .lock()
                .unwrap()
                .clone()
                .unwrap_or_default()
        }
        #[tokio::test]
        async fn starts_hosts_without_terminal_input_and_subscribes_only_a_tui_with_ui() {
            for mode in [
                maho_ext_api::ExtensionMode::Tui,
                maho_ext_api::ExtensionMode::Rpc,
                maho_ext_api::ExtensionMode::Print,
            ] {
                let mut harness = Harness::start().await;
                harness.context.mode = mode;
                harness.context.has_ui = mode == maho_ext_api::ExtensionMode::Tui;
                harness.start_session().await;
                harness.finish().await;
            }
            for (mode, has_ui, subscribed) in [
                (maho_ext_api::ExtensionMode::Tui, true, 1),
                (maho_ext_api::ExtensionMode::Tui, false, 0),
                (maho_ext_api::ExtensionMode::Rpc, true, 0),
            ] {
                let mut harness = Harness::start().await;
                let ui = terminal_ui();
                harness.context.ui = ui.clone();
                harness.context.mode = mode;
                harness.context.has_ui = has_ui;
                harness.start_session().await;
                assert_eq!(terminal_handlers(&ui).len(), subscribed);
                harness.finish().await;
                assert!(terminal_handlers(&ui).is_empty());
            }
        }
        #[tokio::test]
        async fn escape_cancels_the_parked_wait_without_starting_a_model_turn() {
            maho_tui::keybindings::set_keybindings(maho_tui::keybindings::KeybindingsManager::new(
                maho_core::keybindings::keybindings().clone(),
                Default::default(),
            ));
            let mut harness = Harness::start().await;
            let ui = terminal_ui();
            harness.context.ui = ui.clone();
            harness.context.has_ui = true;
            harness.start_session().await;
            harness.set_wake_sources(1.0).await;
            harness.turn(narration("Waiting for the event.")).await;
            assert_eq!(
                harness.scheduled(),
                Some(crate::wait_progress::GoalWaitKind::Monitor)
            );
            let sent = harness.sent();
            let handlers = terminal_handlers(&ui);
            assert_eq!(handlers.len(), 1);
            assert_eq!(
                handlers[0]("\u{1b}"),
                Some(maho_ext_api::TerminalInputResult {
                    consume: Some(true),
                    data: None,
                })
            );
            assert_eq!(harness.scheduled(), None);
            tokio::time::timeout(std::time::Duration::from_secs(30), async {
                while harness.goal().status != GoalStatus::Blocked {
                    ui.status_changed.notified().await;
                }
            })
            .await
            .expect("Escape stops the goal");
            assert_eq!(harness.sent(), sent);
            assert_eq!(harness.scheduled(), None);
            assert_eq!(handlers[0]("\u{1b}"), None);
            harness.finish().await;
        }
    }
    #[tokio::test]
    async fn restored_end_evaluates_lifecycle_facts_after_session_start_and_prioritizes_live_end() {
        use maho_ext_api::*;
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = crate::test_context::context();
        ctx.cwd = dir.path().into();
        ctx.agent_dir = dir.path().join("agent");
        let session = crate::test_context::bind_session(&mut ctx);
        ctx.goal_store_file = Some(dir.path().join("goal.json"));
        let reference_dir = dir.path().to_path_buf();
        let reference: crate::accounting_hooks::GoalStoreReference =
            Arc::new(move |_| crate::types::GoalStoreRef {
                base_dir: reference_dir.clone(),
                thread_id: "delivery-test".into(),
            });
        let store_ref = reference(&ctx);
        let created = crate::store::create_goal(&store_ref, "build parser", None, 100)
            .await
            .unwrap();
        let runtime = Arc::new(GoalRuntime::new(reference.clone(), Arc::new(|| 1000.0)));
        let transport = ExtensionRuntime::default();
        transport.bind(Arc::new(Capture(Mutex::new(Vec::new()))));
        let api = ExtensionApi::new(
            LoadedExtension::new("goal", dir.path().into(), Default::default()),
            Default::default(),
            Default::default(),
            transport,
        );
        let delivery = Arc::new(GoalDelivery::new(
            runtime,
            reference.clone(),
            Arc::new(|| 1000.0),
            &api,
        ));
        delivery
            .event(
                &ExtensionEvent::SessionStart(SessionStartEvent {
                    sizes_only: false,
                    reason: SessionReason::Startup,
                    initial_model_provenance: None,
                    previous_session_file: None,
                    attended: None,
                }),
                &ctx,
                None,
            )
            .await
            .unwrap();

        let initial_facts = delivery.lifecycle.collect_facts().unwrap();
        assert_eq!(
            initial_facts.goal.as_ref().map(|g| g.id.as_str()),
            Some(created.id.as_str())
        );
        assert!(initial_facts.input.is_none());
        assert!(initial_facts.todo_outcome.is_none());

        let restored_end = maho_core::agent_abort_provenance::AgentEndEvent {
            messages: vec![maho_agent::types::AgentMessage::Llm(
                maho_ai::types::Message::Assistant(Arc::new(
                    maho_ai::providers::faux::faux_assistant_message(
                        "Restored progress",
                        Default::default(),
                    ),
                )),
            )],
            will_retry: false,
            aborted: false,
            abort_source: None,
        };
        let restored_facts = delivery
            .lifecycle
            .collect_goal_lifecycle_facts(Some(&restored_end), None)
            .unwrap();
        assert!(restored_facts.input.is_some());
        let restored_input = restored_facts.input.unwrap();
        assert_eq!(restored_input.ended_by, "clean");

        let custom_goal = Goal {
            id: "override-goal".into(),
            status: GoalStatus::Active,
            ..created.clone()
        };
        let overridden_facts = delivery
            .lifecycle
            .collect_goal_lifecycle_facts(Some(&restored_end), Some(Some(&custom_goal)))
            .unwrap();
        assert_eq!(
            overridden_facts.goal.as_ref().map(|g| g.id.as_str()),
            Some("override-goal")
        );

        let live_end = maho_core::agent_abort_provenance::AgentEndEvent {
            messages: vec![maho_agent::types::AgentMessage::Llm(
                maho_ai::types::Message::Assistant(Arc::new(
                    maho_ai::providers::faux::faux_assistant_message(
                        "Live end turn",
                        Default::default(),
                    ),
                )),
            )],
            will_retry: false,
            aborted: true,
            abort_source: Some(AbortSource::User),
        };
        delivery
            .event(
                &ExtensionEvent::AgentEnd {
                    messages: live_end.messages.clone(),
                    aborted: Some(true),
                    abort_source: Some(AbortSource::User),
                    will_retry: Some(false),
                },
                &ctx,
                None,
            )
            .await
            .unwrap();

        let live_facts = delivery
            .lifecycle
            .collect_goal_lifecycle_facts(Some(&restored_end), None)
            .unwrap();
        assert_eq!(live_facts.input.expect("live input").ended_by, "user-abort");
        assert!(live_facts.todo_outcome.is_some());

        delivery
            .event(
                &ExtensionEvent::SessionShutdown(SessionShutdownEvent {
                    closed: false,
                    reason: SessionReason::Quit,
                    target_session_file: None,
                    signal: None,
                }),
                &ctx,
                None,
            )
            .await
            .expect("shutdown delivery");
        session.dispose().await;
    }
}
