use crate::skill_invocation_tracker::{gated_policy, persisted, physical, project_with_plan};
use maho_ext_api::SessionEntry;
use maho_omo_task::{
    dag_engine::dag_node_spawn_policy,
    skill_invocation_tracker::SkillInvocationTracker,
    workpool_admission::{SpawnPolicyAdmission, enforce_spawn_policy},
    workpool_backend::NativeWorkpoolBackend,
};
use senpi_task::{
    dag::scheduler::DagNodeSpawnPolicyVerdict,
    host::HostError,
    manager::types::ManagerStartSpec,
    runners::in_process::shared_tool_filter::ChildToolRef,
    state::TaskRecord,
    store::{StateDirConfig, TaskRecordStore},
    tools::{
        task::{
            plan_review_contract::build_plan_review_prompt,
            spawn_policy::{PlanReviewContractOutcome, SpawnPolicyDeps},
        },
        workpool::WorkpoolTool,
    },
    workpool::{
        engine::WorkpoolEngine,
        ports::{
            WorkpoolAdmission, WorkpoolAdmissionError, WorkpoolRequest, WorkpoolRequestHandle,
        },
        types::{
            WorkpoolAgent, WorkpoolCaller, WorkpoolCreate, WorkpoolErrorCode, WorkpoolEvent,
            WorkpoolEventError, WorkpoolEventKind, WorkpoolInput, WorkpoolItem, WorkpoolItemStatus,
            WorkpoolMode, WorkpoolRecord, WorkpoolSpec, WorkpoolStatus, WorkpoolWorker,
        },
    },
};
use serde_json::json;
use std::{
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::{mpsc, watch};

const SESSION: &str = "a";
const ELSEWHERE_PLAN: &str = "/elsewhere/.omo/plans/touched.md";
const REVIEW_PLAN: &str = "Review .omo/plans/plan.md";

struct Legacy;
impl SpawnPolicyDeps for Legacy {
    fn plan_review_contract_outcome(
        &self,
        _: &str,
        _: &str,
        _: &str,
    ) -> Option<PlanReviewContractOutcome> {
        Some(PlanReviewContractOutcome::Deny {
            message: "legacy contract".into(),
        })
    }
}

#[test]
fn dag_node_policy_reads_the_component_cwd_when_the_node_spawns() {
    let (project, plan) = project_with_plan();
    let elsewhere = tempfile::tempdir().expect("elsewhere");
    let cwd = Arc::new(Mutex::new(elsewhere.path().to_path_buf()));
    let reader = cwd.clone();
    let node_policy = dag_node_spawn_policy(
        gated_policy(SESSION),
        Arc::new(move || reader.lock().expect("cwd").clone()),
    );
    let node = "node-1".to_owned();
    assert!(matches!(
        node_policy(&node, "plan-reviewer", REVIEW_PLAN, SESSION),
        DagNodeSpawnPolicyVerdict::Deny { .. }
    ));
    *cwd.lock().expect("cwd") = project.path().to_path_buf();
    assert_eq!(
        node_policy(&node, "plan-reviewer", REVIEW_PLAN, SESSION),
        DagNodeSpawnPolicyVerdict::Force {
            prompt: build_plan_review_prompt(&physical(&plan))
        }
    );
}

#[test]
fn dag_node_policy_keeps_a_legacy_policy_effective() {
    let node_policy = dag_node_spawn_policy(Arc::new(Legacy), Arc::new(|| PathBuf::from("/")));
    assert_eq!(
        node_policy(&"node-1".to_owned(), "plan-reviewer", "any prompt", SESSION),
        DagNodeSpawnPolicyVerdict::Deny {
            message: "legacy contract".into()
        }
    );
}

struct Dispatch {
    authorized: Result<(), WorkpoolAdmissionError>,
    cwd: Option<String>,
}

struct RecordingAdmission {
    tasks: TaskRecordStore,
    resolved: Mutex<Vec<WorkpoolAgent>>,
    dispatched: mpsc::UnboundedSender<Dispatch>,
}

impl WorkpoolAdmission for RecordingAdmission {
    fn tasks(&self) -> &TaskRecordStore {
        &self.tasks
    }
    fn bind_pool_kernel_tools(
        &self,
        _: &str,
        _: Vec<ChildToolRef>,
    ) -> Result<(), WorkpoolAdmissionError> {
        Ok(())
    }
    fn unbind_pool_kernel_tools(&self, _: &str) {}
    fn resolve(
        &self,
        caller: &WorkpoolCaller,
        agent: &WorkpoolAgent,
    ) -> Result<WorkpoolSpec, WorkpoolAdmissionError> {
        self.resolved.lock().expect("resolved").push(agent.clone());
        Ok(WorkpoolSpec {
            start: ManagerStartSpec {
                cwd: Some(caller.cwd.clone()),
                ..Default::default()
            },
            plan: Default::default(),
        })
    }
    fn authorize_spawn(&self, _: &WorkpoolAgent, _: &str) -> Result<(), WorkpoolAdmissionError> {
        Ok(())
    }
    fn has_free_slot(&self, _: &str) -> bool {
        true
    }
    fn request(&self, input: Box<dyn WorkpoolRequest>) -> WorkpoolRequestHandle {
        let authorized = input.authorize();
        if let Err(error) = &authorized {
            input.event(WorkpoolEvent {
                pool_id: input.pool().pool_id.clone(),
                kind: WorkpoolEventKind::AdmissionFailed,
                item_id: Some(input.item().item_id.clone()),
                task_id: None,
                run_epoch: None,
                error: Some(WorkpoolEventError {
                    code: WorkpoolErrorCode::PolicyDenied,
                    message: error.0.clone(),
                }),
            });
        }
        let cwd = input.pool().worker_spec.start.cwd.clone();
        drop(self.dispatched.send(Dispatch { authorized, cwd }));
        WorkpoolRequestHandle::dispatched(Box::new(|| {}))
    }
    fn delivery_held(&self, _: &str) -> bool {
        true
    }
    fn drain(&self) {}
    fn get(&self, _: &str) -> Option<TaskRecord> {
        None
    }
    fn task_run_epoch(&self, _: &str) -> Option<u32> {
        None
    }
    fn pending(&self, _: &str) -> bool {
        false
    }
    fn cancel<'a>(
        &'a self,
        _: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), WorkpoolAdmissionError>> + Send + 'a>> {
        Box::pin(async { Ok(()) })
    }
    fn wait_for<'a>(
        &'a self,
        _: &'a str,
        _: &'a mut watch::Receiver<bool>,
    ) -> Pin<Box<dyn Future<Output = Result<TaskRecord, WorkpoolAdmissionError>> + Send + 'a>> {
        Box::pin(async { Err(WorkpoolAdmissionError("unused".into())) })
    }
}

fn recording(state: &Path) -> (Arc<RecordingAdmission>, mpsc::UnboundedReceiver<Dispatch>) {
    let (dispatched, receiver) = mpsc::unbounded_channel();
    let admission = Arc::new(RecordingAdmission {
        tasks: TaskRecordStore::new(&StateDirConfig {
            project_dir: state.into(),
            task_state_dir: None,
        }),
        resolved: Mutex::new(Vec::new()),
        dispatched,
    });
    (admission, receiver)
}

fn unlocked_entries(touched_plan: &str) -> Vec<SessionEntry> {
    vec![
        persisted(json!({
            "inputSource": "interactive",
            "message": {"role": "user", "content": "/skill:ulw-plan"}
        })),
        persisted(json!({
            "message": {"role": "assistant", "content": [
                {"type": "toolCall", "id": "touch", "name": "write", "arguments": {"path": touched_plan}}
            ]}
        })),
        persisted(json!({
            "message": {"role": "toolResult", "toolCallId": "touch", "isError": false}
        })),
    ]
}

fn replayed(entries: &[SessionEntry]) -> Arc<SkillInvocationTracker> {
    let tracker = SkillInvocationTracker::new().expect("tracker");
    tracker.replay(SESSION, entries);
    tracker
}

fn pool_caller(cwd: &Path) -> WorkpoolCaller {
    WorkpoolCaller {
        session_id: SESSION.into(),
        root_session_id: SESSION.into(),
        depth: 0,
        cwd: cwd.to_string_lossy().into_owned(),
    }
}

fn plan_reviewer_agent(prompt: &str) -> WorkpoolAgent {
    WorkpoolAgent::SubagentType {
        prompt: prompt.into(),
        model: None,
        subagent_type: "plan-reviewer".into(),
    }
}

fn unit_item() -> WorkpoolItem {
    WorkpoolItem {
        key: "unit".into(),
        input: json!("check the plan"),
        item_id: "wi_00000000000000000000000000000001".into(),
        status: WorkpoolItemStatus::Queued,
        binding: None,
        delivery: None,
        data: None,
        error: None,
        yield_sha256: None,
    }
}

fn pool_record(project: &Path, agent: WorkpoolAgent) -> WorkpoolRecord {
    WorkpoolRecord {
        version: 1,
        pool_id: "wp_00000000000000000000000000000001".into(),
        name: "review".into(),
        parent_session_id: SESSION.into(),
        root_session_id: SESSION.into(),
        generation: 1,
        revision: 0,
        mode: WorkpoolMode::Fresh,
        agent,
        worker_spec: WorkpoolSpec {
            start: ManagerStartSpec {
                cwd: Some(project.to_string_lossy().into_owned()),
                ..Default::default()
            },
            plan: Default::default(),
        },
        status: WorkpoolStatus::Open,
        kernel_tool_names: None,
        items: vec![],
        workers: vec![],
        hold: None,
        aggregate: None,
    }
}

struct FakeRequest {
    pool: WorkpoolRecord,
    item: WorkpoolItem,
    events: Arc<Mutex<Vec<WorkpoolEvent>>>,
}

impl WorkpoolRequest for FakeRequest {
    fn pool(&self) -> &WorkpoolRecord {
        &self.pool
    }
    fn item(&self) -> &WorkpoolItem {
        &self.item
    }
    fn worker(&self) -> Option<&WorkpoolWorker> {
        None
    }
    fn current(&self) -> bool {
        true
    }
    fn authorize(&self) -> Result<(), WorkpoolAdmissionError> {
        Ok(())
    }
    fn bind(&mut self, _: &str, _: u32) -> bool {
        true
    }
    fn event(&self, event: WorkpoolEvent) {
        self.events.lock().expect("events").push(event);
    }
}

fn fake_request(
    pool: WorkpoolRecord,
) -> (Box<dyn WorkpoolRequest>, Arc<Mutex<Vec<WorkpoolEvent>>>) {
    let events = Arc::new(Mutex::new(Vec::new()));
    let request = FakeRequest {
        pool,
        item: unit_item(),
        events: events.clone(),
    };
    (Box::new(request), events)
}

type EventSink = Arc<dyn Fn(WorkpoolEvent) + Send + Sync>;

fn event_channel() -> (EventSink, mpsc::UnboundedReceiver<WorkpoolEvent>) {
    let (sender, receiver) = mpsc::unbounded_channel();
    let sink: EventSink = Arc::new(move |event| drop(sender.send(event)));
    (sink, receiver)
}

async fn wait_for(events: &mut mpsc::UnboundedReceiver<WorkpoolEvent>, kind: WorkpoolEventKind) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(event) = events.recv().await {
            if event.kind == kind {
                return;
            }
        }
        panic!("the event channel closed before the awaited event");
    })
    .await
    .expect("event bound");
}

#[test]
fn enforcement_needs_a_cwd_only_for_agents_that_resolve_a_plan_path() {
    let policy = gated_policy(SESSION);
    let explore = WorkpoolAgent::SubagentType {
        prompt: "look around".into(),
        model: None,
        subagent_type: "explore".into(),
    };
    assert_eq!(
        enforce_spawn_policy(policy.as_ref(), &explore, SESSION, ""),
        Ok(explore.clone())
    );
    let category = WorkpoolAgent::Category {
        prompt: "work".into(),
        model: None,
        category: "quick".into(),
    };
    assert_eq!(
        enforce_spawn_policy(policy.as_ref(), &category, SESSION, ""),
        Ok(category.clone())
    );
    let refusal = enforce_spawn_policy(
        policy.as_ref(),
        &plan_reviewer_agent(REVIEW_PLAN),
        SESSION,
        "",
    )
    .err()
    .expect("a plan path cannot resolve without a cwd");
    assert_eq!(refusal.0, "Pool working directory is missing.");
}

struct Backend {
    engine: Arc<tokio::sync::Mutex<WorkpoolEngine>>,
    tool: WorkpoolTool,
    inner: Arc<RecordingAdmission>,
    resolutions: Arc<AtomicUsize>,
    _dispatched: mpsc::UnboundedReceiver<Dispatch>,
}

fn backend_over(
    state: &Path,
    wrap: impl FnOnce(Arc<RecordingAdmission>) -> SpawnPolicyAdmission,
) -> Backend {
    let (inner, dispatched) = recording(state);
    let engine = Arc::new(tokio::sync::Mutex::new(WorkpoolEngine::new(
        state,
        Arc::new(wrap(inner.clone())),
    )));
    let resolutions = Arc::new(AtomicUsize::new(0));
    let counter = resolutions.clone();
    let tool = WorkpoolTool::new(Arc::new(NativeWorkpoolBackend {
        engine: engine.clone(),
        resolve_kernel_tools: Arc::new(move |_, _| {
            counter.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok::<Vec<ChildToolRef>, HostError>(Vec::new()) })
        }),
    }));
    Backend {
        engine,
        tool,
        inner,
        resolutions,
        _dispatched: dispatched,
    }
}

fn create_call(prompt: &str) -> serde_json::Value {
    json!({
        "op": "create",
        "name": "review",
        "mode": "fresh",
        "agent": {"subagent_type": "plan-reviewer", "prompt": prompt}
    })
}

async fn assert_creation_refused(backend: &Backend, project: &Path, prompt: &str) {
    let refusal = backend
        .tool
        .execute_json(&pool_caller(project), create_call(prompt))
        .await
        .err()
        .expect("the spawn policy refuses the pool");
    assert_eq!(refusal.code, WorkpoolErrorCode::PolicyDenied);
    assert_eq!(backend.resolutions.load(Ordering::SeqCst), 0);
    assert!(backend.inner.resolved.lock().expect("resolved").is_empty());
    assert!(backend.engine.lock().await.store.list().is_empty());
}

#[tokio::test]
async fn tool_create_refuses_a_plan_gated_agent_before_kernel_tools_resolve() {
    let (project, _plan) = project_with_plan();
    let state = tempfile::tempdir().expect("state");
    let backend = backend_over(state.path(), |inner| {
        SpawnPolicyAdmission::with_tracker(inner, replayed(&[]))
    });
    assert_creation_refused(&backend, project.path(), REVIEW_PLAN).await;
}

#[tokio::test]
async fn tool_create_refuses_a_plan_that_does_not_exist_in_the_cwd() {
    let (project, _plan) = project_with_plan();
    let state = tempfile::tempdir().expect("state");
    let backend = backend_over(state.path(), |inner| {
        SpawnPolicyAdmission::with_tracker(inner, replayed(&unlocked_entries(ELSEWHERE_PLAN)))
    });
    assert_creation_refused(&backend, project.path(), "Review .omo/plans/missing.md").await;
}

#[cfg(unix)]
#[tokio::test]
async fn tool_create_refuses_a_plan_symlinked_out_of_the_project() {
    let (project, _plan) = project_with_plan();
    let outside = tempfile::tempdir().expect("outside");
    let secret = outside.path().join("secret.md");
    std::fs::write(&secret, "# not a project plan\n").expect("outside file");
    let link = project.path().join(".omo").join("plans").join("escape.md");
    std::os::unix::fs::symlink(secret, link).expect("escaping symlink");
    let state = tempfile::tempdir().expect("state");
    let backend = backend_over(state.path(), |inner| {
        SpawnPolicyAdmission::with_tracker(inner, replayed(&unlocked_entries(ELSEWHERE_PLAN)))
    });
    assert_creation_refused(&backend, project.path(), "Review .omo/plans/escape.md").await;
}

#[tokio::test]
async fn tool_create_keeps_a_legacy_policy_effective() {
    let (project, _plan) = project_with_plan();
    let state = tempfile::tempdir().expect("state");
    let backend = backend_over(state.path(), |inner| {
        SpawnPolicyAdmission::new(inner, Arc::new(Legacy))
    });
    let refusal = backend
        .tool
        .execute_json(&pool_caller(project.path()), create_call(REVIEW_PLAN))
        .await
        .err()
        .expect("the cwd-less contract still refuses");
    assert_eq!(refusal.code, WorkpoolErrorCode::PolicyDenied);
    assert_eq!(refusal.message, "legacy contract");
}

#[tokio::test]
async fn tool_create_resolves_kernel_tools_and_stores_the_policy_enforced_agent() {
    let (project, plan) = project_with_plan();
    let state = tempfile::tempdir().expect("state");
    let backend = backend_over(state.path(), |inner| {
        SpawnPolicyAdmission::with_tracker(inner, replayed(&unlocked_entries(ELSEWHERE_PLAN)))
    });
    let created = backend
        .tool
        .execute_json(&pool_caller(project.path()), create_call(REVIEW_PLAN))
        .await
        .map_err(|error| error.message)
        .expect("a plan inside the project is admitted");
    assert!(created["pool_id"].is_string());
    assert_eq!(backend.resolutions.load(Ordering::SeqCst), 1);
    let enforced = plan_reviewer_agent(&build_plan_review_prompt(&physical(&plan)));
    let (resolved_any, resolved_only_enforced) = {
        let resolved = backend.inner.resolved.lock().expect("resolved");
        (
            !resolved.is_empty(),
            resolved.iter().all(|agent| *agent == enforced),
        )
    };
    assert!(resolved_any);
    assert!(resolved_only_enforced);
    let pools = backend.engine.lock().await.store.list();
    assert_eq!(pools.len(), 1);
    assert_eq!(pools[0].agent, enforced);
    assert_eq!(
        pools[0].worker_spec.start.cwd.as_deref(),
        project.path().to_str()
    );
}

#[test]
fn a_governed_pool_waits_for_the_session_replay_and_is_forwarded_after() {
    let (project, _plan) = project_with_plan();
    let state = tempfile::tempdir().expect("state");
    let (inner, mut dispatched) = recording(state.path());
    let tracker = SkillInvocationTracker::new().expect("tracker");
    let admission = SpawnPolicyAdmission::with_tracker(inner, tracker.clone());
    let pool = pool_record(project.path(), plan_reviewer_agent(REVIEW_PLAN));

    let (request, events) = fake_request(pool.clone());
    assert!(admission.request(request).is_held());
    assert!(dispatched.try_recv().is_err());
    let kinds: Vec<_> = events
        .lock()
        .expect("events")
        .iter()
        .map(|event| event.kind)
        .collect();
    assert_eq!(kinds, vec![WorkpoolEventKind::Waiting]);

    tracker.replay(SESSION, &unlocked_entries(ELSEWHERE_PLAN));
    let (request, _events) = fake_request(pool);
    assert!(!admission.request(request).is_held());
    let dispatch = dispatched.try_recv().expect("forwarded after the replay");
    assert_eq!(dispatch.authorized, Ok(()));
    assert_eq!(dispatch.cwd.as_deref(), project.path().to_str());
}

#[test]
fn a_plain_subagent_pool_never_waits_for_the_replay() {
    let project = tempfile::tempdir().expect("project");
    let state = tempfile::tempdir().expect("state");
    let (inner, mut dispatched) = recording(state.path());
    let admission =
        SpawnPolicyAdmission::with_tracker(inner, SkillInvocationTracker::new().expect("tracker"));
    let explore = WorkpoolAgent::SubagentType {
        prompt: "look around".into(),
        model: None,
        subagent_type: "explore".into(),
    };
    let (request, _events) = fake_request(pool_record(project.path(), explore));
    assert!(!admission.request(request).is_held());
    assert_eq!(
        dispatched.try_recv().expect("forwarded at once").authorized,
        Ok(())
    );
}

#[test]
fn legacy_policy_refuses_a_dispatch_through_the_cwd_aware_seam() {
    let project = tempfile::tempdir().expect("project");
    let state = tempfile::tempdir().expect("state");
    let (inner, mut dispatched) = recording(state.path());
    let admission = SpawnPolicyAdmission::new(inner, Arc::new(Legacy));
    let pool = pool_record(project.path(), plan_reviewer_agent(REVIEW_PLAN));
    let (request, _events) = fake_request(pool);
    drop(admission.request(request));
    assert_eq!(
        dispatched.try_recv().expect("dispatched").authorized,
        Err(WorkpoolAdmissionError("legacy contract".into()))
    );
}

#[test]
fn the_policy_aware_admission_forwards_what_it_does_not_decide() {
    let state = tempfile::tempdir().expect("state");
    let (inner, _dispatched) = recording(state.path());
    let admission = SpawnPolicyAdmission::new(inner, gated_policy(SESSION));
    assert!(admission.delivery_held("root"));
    assert!(admission.spawn_policy().is_some());
}

async fn queued_review(project: &Path, state: &Path) -> (WorkpoolCaller, String) {
    let backend = backend_over(state, |inner| {
        SpawnPolicyAdmission::with_tracker(inner, replayed(&unlocked_entries(ELSEWHERE_PLAN)))
    });
    let caller = pool_caller(project);
    let created = backend
        .tool
        .execute_json(&caller, create_call(REVIEW_PLAN))
        .await
        .map_err(|error| error.message)
        .expect("a pool over a valid plan");
    let pool_id = created["pool_id"].as_str().expect("pool id").to_owned();
    let mut engine = backend.engine.lock().await;
    engine.dispose();
    engine
        .push(
            &caller,
            &pool_id,
            &[WorkpoolInput {
                key: "unit".into(),
                input: json!("check the plan"),
            }],
        )
        .map_err(|error| error.message)
        .expect("a queued item");
    (caller, pool_id)
}

fn queued_legacy_pool(project: &Path, state: &Path, prompt: &str) -> (WorkpoolCaller, String) {
    let (inner, _dispatched) = recording(state);
    let mut engine = WorkpoolEngine::new(state, inner);
    let caller = pool_caller(project);
    let pool = engine
        .store
        .create(
            &caller,
            &WorkpoolCreate {
                name: "review".into(),
                agent: plan_reviewer_agent(prompt),
                mode: Some(WorkpoolMode::Fresh),
                tools: None,
            },
            WorkpoolMode::Fresh,
            WorkpoolSpec {
                start: ManagerStartSpec {
                    cwd: Some(project.to_string_lossy().into_owned()),
                    ..Default::default()
                },
                plan: Default::default(),
            },
        )
        .map_err(|error| error.message)
        .expect("a pool persisted without enforcement");
    engine.dispose();
    engine
        .push(
            &caller,
            &pool.pool_id,
            &[WorkpoolInput {
                key: "unit".into(),
                input: json!("check the plan"),
            }],
        )
        .map_err(|error| error.message)
        .expect("a queued item");
    (caller, pool.pool_id)
}

async fn dispatch_after_restart(
    caller: &WorkpoolCaller,
    state: &Path,
    pool_id: &str,
    tracker: Arc<SkillInvocationTracker>,
) -> (Dispatch, WorkpoolRecord) {
    let (inner, mut dispatched) = recording(state);
    let engine = WorkpoolEngine::new(
        state,
        Arc::new(SpawnPolicyAdmission::with_tracker(inner, tracker)),
    );
    engine
        .attach(SESSION, None)
        .map_err(|error| error.message)
        .expect("attach resumes the session's pools");
    let dispatch = tokio::time::timeout(Duration::from_secs(5), dispatched.recv())
        .await
        .expect("dispatch bound")
        .expect("one dispatch");
    let pool = engine
        .inspect(caller, pool_id)
        .map_err(|error| error.message)
        .expect("the resumed pool");
    (dispatch, pool)
}

fn refused_with_policy_denied(pool: &WorkpoolRecord) -> bool {
    pool.items[0].status == WorkpoolItemStatus::Error
        && pool.items[0]
            .error
            .as_ref()
            .map(|error| error.code.as_str())
            == Some("policy_denied")
}

#[tokio::test]
async fn a_recovered_plan_pool_waits_for_the_session_replay_instead_of_failing() {
    let (project, _plan) = project_with_plan();
    let state = tempfile::tempdir().expect("state");
    let (caller, pool_id) = queued_review(project.path(), state.path()).await;

    let tracker = SkillInvocationTracker::new().expect("tracker");
    let (inner, mut dispatched) = recording(state.path());
    let (emit, mut events) = event_channel();
    let engine = WorkpoolEngine::with_events(
        state.path(),
        Arc::new(SpawnPolicyAdmission::with_tracker(inner, tracker.clone())),
        emit,
    );
    engine
        .recover()
        .map_err(|error| error.message)
        .expect("startup recovery");
    wait_for(&mut events, WorkpoolEventKind::Waiting).await;
    assert!(dispatched.try_recv().is_err());
    let waiting = engine
        .inspect(&caller, &pool_id)
        .map_err(|error| error.message)
        .expect("the recovered pool");
    assert_eq!(waiting.items[0].status, WorkpoolItemStatus::Queued);

    tracker.replay(SESSION, &unlocked_entries(ELSEWHERE_PLAN));
    engine
        .attach(SESSION, None)
        .map_err(|error| error.message)
        .expect("the session attaches after the replay");
    let dispatch = tokio::time::timeout(Duration::from_secs(5), dispatched.recv())
        .await
        .expect("dispatch bound")
        .expect("one dispatch");
    assert_eq!(dispatch.authorized, Ok(()));
    assert_eq!(dispatch.cwd.as_deref(), project.path().to_str());
}

#[tokio::test]
async fn resumed_dispatch_admits_the_plan_in_the_pools_own_cwd() {
    let (project, _plan) = project_with_plan();
    let state = tempfile::tempdir().expect("state");
    let (caller, pool_id) = queued_review(project.path(), state.path()).await;
    let tracker = replayed(&unlocked_entries(ELSEWHERE_PLAN));
    let (dispatch, pool) = dispatch_after_restart(&caller, state.path(), &pool_id, tracker).await;
    assert_eq!(dispatch.authorized, Ok(()));
    assert_eq!(dispatch.cwd.as_deref(), project.path().to_str());
    assert_eq!(pool.items[0].status, WorkpoolItemStatus::Queued);
}

#[tokio::test]
async fn resumed_dispatch_refuses_a_plan_that_disappeared_meanwhile() {
    let (project, plan) = project_with_plan();
    let state = tempfile::tempdir().expect("state");
    let (caller, pool_id) = queued_review(project.path(), state.path()).await;
    std::fs::remove_file(plan).expect("remove the plan");
    let tracker = replayed(&unlocked_entries(ELSEWHERE_PLAN));
    let (dispatch, pool) = dispatch_after_restart(&caller, state.path(), &pool_id, tracker).await;
    assert!(dispatch.authorized.is_err());
    assert!(refused_with_policy_denied(&pool));
}

#[tokio::test]
async fn resumed_dispatch_refuses_a_session_that_never_asked_for_plan_review() {
    let (project, _plan) = project_with_plan();
    let state = tempfile::tempdir().expect("state");
    let (caller, pool_id) = queued_review(project.path(), state.path()).await;
    let (dispatch, pool) =
        dispatch_after_restart(&caller, state.path(), &pool_id, replayed(&[])).await;
    assert!(dispatch.authorized.is_err());
    assert!(refused_with_policy_denied(&pool));
}

#[cfg(unix)]
#[tokio::test]
async fn resumed_dispatch_refuses_a_plan_symlinked_out_of_the_project() {
    let (project, plan) = project_with_plan();
    let outside = tempfile::tempdir().expect("outside");
    let secret = outside.path().join("secret.md");
    std::fs::write(&secret, "# not a project plan\n").expect("outside file");
    let state = tempfile::tempdir().expect("state");
    let (caller, pool_id) = queued_review(project.path(), state.path()).await;
    std::fs::remove_file(&plan).expect("remove the plan");
    std::os::unix::fs::symlink(secret, plan).expect("escaping symlink");
    let tracker = replayed(&unlocked_entries(ELSEWHERE_PLAN));
    let (dispatch, pool) = dispatch_after_restart(&caller, state.path(), &pool_id, tracker).await;
    assert!(dispatch.authorized.is_err());
    assert!(refused_with_policy_denied(&pool));
}

#[cfg(unix)]
#[tokio::test]
async fn resumed_dispatch_accepts_the_same_plan_named_through_an_alias() {
    let (project, plan) = project_with_plan();
    let alias = project.path().join(".omo").join("plans").join("alias.md");
    std::os::unix::fs::symlink(plan, alias).expect("alias inside the plans directory");
    let state = tempfile::tempdir().expect("state");
    let (caller, pool_id) =
        queued_legacy_pool(project.path(), state.path(), "Review .omo/plans/alias.md");
    let tracker = replayed(&unlocked_entries(ELSEWHERE_PLAN));
    let (dispatch, pool) = dispatch_after_restart(&caller, state.path(), &pool_id, tracker).await;
    assert_eq!(dispatch.authorized, Ok(()));
    assert_eq!(pool.items[0].status, WorkpoolItemStatus::Queued);
}

#[tokio::test]
async fn resumed_dispatch_refuses_a_stored_prompt_that_names_no_plan() {
    let (project, plan) = project_with_plan();
    let state = tempfile::tempdir().expect("state");
    let (caller, pool_id) =
        queued_legacy_pool(project.path(), state.path(), "Review my plan please");
    let tracker = replayed(&unlocked_entries(&plan.to_string_lossy()));
    let (dispatch, pool) = dispatch_after_restart(&caller, state.path(), &pool_id, tracker).await;
    assert!(dispatch.authorized.is_err());
    assert!(refused_with_policy_denied(&pool));
}

#[tokio::test]
async fn registered_component_composes_the_workpool_admission_over_its_tracker() {
    use maho_ext_api::{
        CustomMessage, ExtensionActions, ExtensionFailure, JsonValue, SendMessageOptions,
        SendUserMessageOptions, ToolInfo, UserMessageContent,
    };
    use maho_omo_task::{
        component::TaskComponent,
        engine::{ComposeTaskEngineDeps, compose_task_engine},
    };
    use senpi_task::{
        host::SenpiModelRegistry,
        manager::types::{ManagedRunner, ManagedRunnerResult, ManagedRunners, ManagedStartSpec},
    };
    struct EmptyRegistry;
    impl SenpiModelRegistry for EmptyRegistry {
        fn get_available(&self) -> Result<serde_json::Value, HostError> {
            Ok(json!([]))
        }
        fn find(&self, _: &str, _: &str) -> Option<serde_json::Value> {
            None
        }
    }
    struct NeverStarts;
    impl ManagedRunner for NeverStarts {
        fn start(&self, _: &ManagedStartSpec) -> ManagedRunnerResult {
            panic!("registration must not start a child")
        }
    }
    struct Actions;
    impl ExtensionActions for Actions {
        fn send_message(
            &self,
            _: CustomMessage,
            _: SendMessageOptions,
        ) -> Result<(), ExtensionFailure> {
            Ok(())
        }
        fn send_user_message(
            &self,
            _: UserMessageContent,
            _: SendUserMessageOptions,
        ) -> Result<(), ExtensionFailure> {
            panic!("unexpected user message")
        }
        fn append_entry(&self, _: &str, _: Option<JsonValue>) -> Result<(), ExtensionFailure> {
            panic!("unexpected entry")
        }
        fn get_all_tools(&self) -> Result<Vec<ToolInfo>, ExtensionFailure> {
            Ok(vec![])
        }
    }
    let root = tempfile::tempdir().expect("state");
    let actions = Arc::new(Actions);
    let runner = Arc::new(NeverStarts);
    let engine = compose_task_engine(ComposeTaskEngineDeps {
        cwd: root.path().into(),
        config: json!({}),
        runners: ManagedRunners {
            in_process: runner.clone(),
            process: runner,
        },
        actions: actions.clone(),
        coordinator: None,
        resolve_registry: Arc::new(|| Some(Arc::new(EmptyRegistry))),
        host_transport: None,
    });
    assert!(
        engine.runtime.lock().expect("runtime").tracker().is_none(),
        "no tracker exists before the component registers"
    );
    let mut api = crate::support::api();
    api.runtime.bind(actions.clone());
    let component = TaskComponent::register(
        &mut api,
        engine,
        Default::default(),
        senpi_task::team::liveness_ownership::TeamMemberOwnershipDeps {
            state_dir: StateDirConfig {
                project_dir: root.path().into(),
                task_state_dir: None,
            },
            team_bounds: senpi_task::team::runtime_config::TeamTaskBounds {
                max_members: 4,
                max_parallel_members: 2,
                max_wall_clock_minutes: 10,
            },
            load_runtime_state: None,
        },
        false,
    )
    .expect("register")
    .expect("enabled");
    assert!(
        component
            .engine
            .runtime
            .lock()
            .expect("runtime")
            .tracker()
            .is_some(),
        "the component publishes its tracker while registering"
    );
    let admission = maho_omo_task::workpool_admission::from_engine(&component.engine);
    let policy = admission
        .spawn_policy()
        .expect("the composed admission carries the tracker as its spawn policy");
    let gate = policy.invocation_gate_denial("plan-reviewer", "fresh-session");
    assert!(gate.is_some());
    let refusal = enforce_spawn_policy(
        policy.as_ref(),
        &plan_reviewer_agent(REVIEW_PLAN),
        "fresh-session",
        &root.path().to_string_lossy(),
    )
    .err()
    .expect("a plan-gated agent is refused for a session that never asked for a plan");
    assert_eq!(Some(refusal.0), gate);
}
