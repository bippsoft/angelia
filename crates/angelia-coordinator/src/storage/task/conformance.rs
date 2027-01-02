//! Conformance cases for [`TaskStorage`] under ADR 0054.
//!
//! [`storage_tests!`](crate::storage::conformance::storage_tests) expands
//! [`task_tests!`] into a nested `task` module, so a backend that runs the
//! storage cases runs these too.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use angelia_protocol::task::{LandingStopCode, LandingStopped, TaskState};

use crate::storage::audit::conformance::{RawStatement, refuse_action};
use crate::storage::conformance::Fixture;
use crate::storage::daemon::conformance::{enrolled, mint};
use crate::storage::{
    AuditAction, AuditActor, AuditEvent, AuditLanding, AuditSubject, DaemonId, EnrollOutcome,
    Identity, Mover, NewDaemon, NewTask, Storage, StorageError, Task, TaskChange, TaskId,
    TaskStorage as _, TokenHash, UpdateOutcome, UserId, can_move, may_move,
};

/// Expands to one test per case, each against a fresh fixture.
macro_rules! task_tests {
    ($fixture:ident $(, #[$meta:meta])* $(,)?) => {
        mod task {
            $crate::storage::task::conformance::task_tests!(
                @storage $fixture [$(#[$meta])*];
                fresh_storage_has_no_tasks,
                created_task_starts_in_created_and_lists_in_creation_order,
                task_needs_an_unrevoked_daemon_of_its_tenant,
                empty_repository_agent_or_workspace_is_refused,
                every_move_follows_the_transition_table,
                a_client_only_prepares_records_the_workspace_and_archives,
                a_task_walks_the_lifecycle_to_archived,
                unknown_task_or_another_tenant_is_unknown,
                concurrent_moves_from_one_state_pass_once,
                updated_at_never_steps_back,
                a_move_to_landed_appends_one_landed_event,
                a_move_to_landed_needs_its_landing_and_only_it_takes_one,
                a_failed_landed_event_keeps_the_task_landing,
                a_stopped_landing_stays_on_the_task_until_the_next_landing,
            );
            $crate::storage::task::conformance::task_tests!(
                @fixture $fixture [$(#[$meta])*];
                tasks_survive_reopen,
            );
        }
    };
    (@storage $fixture:ident $attrs:tt; $($case:ident),* $(,)?) => {
        $( $crate::storage::task::conformance::task_tests!(@storage_case $fixture $attrs $case); )*
    };
    (@storage_case $fixture:ident [$($attr:tt)*] $case:ident) => {
        $($attr)*
        #[tokio::test]
        async fn $case() {
            let fixture = super::super::$fixture().await;
            let storage = $crate::storage::conformance::Fixture::open(&fixture).await;
            $crate::storage::task::conformance::$case(&storage).await;
            $crate::storage::Storage::close(&storage).await;
        }
    };
    (@fixture $fixture:ident $attrs:tt; $($case:ident),* $(,)?) => {
        $( $crate::storage::task::conformance::task_tests!(@fixture_case $fixture $attrs $case); )*
    };
    (@fixture_case $fixture:ident [$($attr:tt)*] $case:ident) => {
        $($attr)*
        #[tokio::test]
        async fn $case() {
            let fixture = super::super::$fixture().await;
            $crate::storage::task::conformance::$case(&fixture).await;
        }
    };
}

pub(crate) use task_tests;

const TENANT: &str = "default";

/// A fixed start time in whole seconds, so every derived time is whole microseconds.
fn at(offset: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_800_000_000 + offset)
}

/// The owner and one enrolled daemon of the default tenant.
async fn setup(storage: &dyn Storage) -> (UserId, DaemonId) {
    let owner = storage
        .create_user(&Identity::local("owner"), None)
        .await
        .unwrap()
        .id;
    let daemon = enrolled(storage, owner, "devbox").await.id;
    (owner, daemon)
}

async fn create(
    storage: &dyn Storage,
    by: UserId,
    daemon: DaemonId,
    repository: &str,
) -> Result<Task, StorageError> {
    storage
        .create_task(&NewTask {
            tenant: TENANT,
            daemon,
            repository,
            agent: "claude",
            created_by: by,
            now: at(100),
        })
        .await
}

/// Moves the task as its daemon, which makes every move the table allows.
async fn move_to(storage: &dyn Storage, id: TaskId, to: TaskState, now: u64) -> UpdateOutcome {
    // A move to `landed` records a landing, and no other move takes one.
    let landing = landing();
    let change = TaskChange {
        by: Mover::Daemon,
        state: Some(to),
        workspace: None,
        landing: (to == TaskState::Landed).then_some(&landing),
        stopped: None,
    };
    storage
        .update_task(TENANT, id, &change, at(now))
        .await
        .unwrap()
}

/// The shortest path of states from `created` to `to`, `created` excluded.
fn path_to(to: TaskState) -> Vec<TaskState> {
    let mut paths = vec![(TaskState::Created, Vec::new())];
    let mut next = 0;
    while let Some((from, path)) = paths.get(next).cloned() {
        if from == to {
            return path;
        }
        for state in TaskState::ALL {
            if can_move(from, state) && paths.iter().all(|(seen, _)| *seen != state) {
                let mut longer = path.clone();
                longer.push(state);
                paths.push((state, longer));
            }
        }
        next += 1;
    }
    panic!("{to:?} is unreachable");
}

pub async fn fresh_storage_has_no_tasks(storage: &dyn Storage) {
    assert_eq!(storage.tasks(TENANT).await.unwrap(), Vec::new());
}

pub async fn created_task_starts_in_created_and_lists_in_creation_order(storage: &dyn Storage) {
    let (owner, daemon) = setup(storage).await;
    let mut created = Vec::new();
    for repository in ["zeta", "alpha", "/srv/git/Ångström"] {
        created.push(create(storage, owner, daemon, repository).await.unwrap());
    }

    let first = &created[0];
    assert_eq!(first.id.as_uuid().get_version_num(), 7);
    assert_eq!(first.tenant, TENANT);
    assert_eq!(first.daemon, daemon);
    assert_eq!(first.repository, "zeta");
    assert_eq!(first.agent, "claude");
    assert_eq!(first.workspace, None);
    assert_eq!(first.state, TaskState::Created);
    assert_eq!(first.revision, 1);
    assert_eq!(first.created_by, owner);
    assert_eq!((first.created_at, first.updated_at), (at(100), at(100)));
    assert_eq!(
        storage.task(TENANT, first.id).await.unwrap().as_ref(),
        Some(first)
    );
    assert_eq!(storage.tasks(TENANT).await.unwrap(), created);
}

pub async fn task_needs_an_unrevoked_daemon_of_its_tenant(storage: &dyn Storage) {
    let (owner, daemon) = setup(storage).await;
    mint(storage, owner, "acme join", 3600).await;
    let EnrollOutcome::Enrolled(acme) = storage
        .enroll_daemon(
            &TokenHash::of("acme join"),
            at(60),
            NewDaemon {
                tenant: "acme",
                name: None,
                token: &TokenHash::of("acme"),
            },
        )
        .await
        .unwrap()
    else {
        panic!("the acme daemon did not enroll");
    };
    let revoked = enrolled(storage, owner, "revoked").await.id;
    storage.revoke_daemon(revoked, owner, at(90)).await.unwrap();

    for refused in [DaemonId::generate(), acme.id, revoked] {
        let error = create(storage, owner, refused, "angelia")
            .await
            .unwrap_err();
        assert!(matches!(error, StorageError::UnknownDaemon), "{error}");
    }
    assert_eq!(storage.tasks(TENANT).await.unwrap(), Vec::new());
    assert_eq!(storage.tasks("acme").await.unwrap(), Vec::new());
    create(storage, owner, daemon, "angelia").await.unwrap();
}

pub async fn empty_repository_agent_or_workspace_is_refused(storage: &dyn Storage) {
    let (owner, daemon) = setup(storage).await;
    for (repository, agent) in [("", "claude"), ("angelia", "")] {
        let error = storage
            .create_task(&NewTask {
                tenant: TENANT,
                daemon,
                repository,
                agent,
                created_by: owner,
                now: at(100),
            })
            .await
            .unwrap_err();
        assert!(matches!(error, StorageError::InvalidTask), "{error}");
    }
    assert_eq!(storage.tasks(TENANT).await.unwrap(), Vec::new());

    let task = create(storage, owner, daemon, "angelia").await.unwrap();
    let change = TaskChange {
        by: Mover::Daemon,
        state: Some(TaskState::Preparing),
        workspace: Some(""),
        landing: None,
        stopped: None,
    };
    let error = storage
        .update_task(TENANT, task.id, &change, at(200))
        .await
        .unwrap_err();
    assert!(matches!(error, StorageError::InvalidTask), "{error}");
    assert_eq!(storage.task(TENANT, task.id).await.unwrap(), Some(task));
}

pub async fn every_move_follows_the_transition_table(storage: &dyn Storage) {
    // Each pair gets a task of its own walked to `from`, so every state is
    // stored and every move is tried against the backend.
    let (owner, daemon) = setup(storage).await;
    for from in TaskState::ALL {
        for to in TaskState::ALL {
            let task = create(storage, owner, daemon, "angelia").await.unwrap();
            for (step, state) in path_to(from).into_iter().enumerate() {
                let outcome = move_to(storage, task.id, state, 200 + step as u64).await;
                assert!(matches!(outcome, UpdateOutcome::Updated(_)), "{outcome:?}");
            }
            let before = storage.task(TENANT, task.id).await.unwrap().unwrap();
            assert_eq!(before.state, from);

            match move_to(storage, task.id, to, 300).await {
                UpdateOutcome::Updated(after) => {
                    assert!(can_move(from, to), "{from:?} moved to {to:?}");
                    assert_eq!(after.state, to);
                    assert_eq!(after.revision, before.revision + 1);
                    assert_eq!(storage.task(TENANT, task.id).await.unwrap(), Some(after));
                }
                UpdateOutcome::Refused {
                    task: current,
                    to: asked,
                } => {
                    assert!(!can_move(from, to), "{from:?} to {to:?} was refused");
                    assert_eq!((current.clone(), asked), (before.clone(), to));
                    assert_eq!(storage.task(TENANT, task.id).await.unwrap(), Some(before));
                }
                UpdateOutcome::Unknown => panic!("the task is gone"),
            }
        }
    }
}

pub async fn a_client_only_prepares_records_the_workspace_and_archives(storage: &dyn Storage) {
    // Each pair gets a task of its own, walked to `from` by its daemon, and
    // the client asks for the move. A landing rides along with `landed`, so
    // only the mover decides that refusal.
    let (owner, daemon) = setup(storage).await;
    let landing = landing();
    for from in TaskState::ALL {
        for to in TaskState::ALL {
            let task = create(storage, owner, daemon, "angelia").await.unwrap();
            for (step, state) in path_to(from).into_iter().enumerate() {
                move_to(storage, task.id, state, 200 + step as u64).await;
            }
            let before = storage.task(TENANT, task.id).await.unwrap().unwrap();
            let change = TaskChange {
                by: Mover::Client,
                state: Some(to),
                workspace: None,
                landing: (to == TaskState::Landed).then_some(&landing),
                stopped: None,
            };
            match storage
                .update_task(TENANT, task.id, &change, at(300))
                .await
                .unwrap()
            {
                UpdateOutcome::Updated(after) => {
                    assert!(
                        may_move(Mover::Client, from, to),
                        "{from:?} moved to {to:?}"
                    );
                    assert_eq!(after.state, to);
                }
                UpdateOutcome::Refused {
                    task: current,
                    to: asked,
                } => {
                    assert!(
                        !may_move(Mover::Client, from, to),
                        "{from:?} to {to:?} was refused"
                    );
                    assert_eq!((current.clone(), asked), (before.clone(), to));
                    assert_eq!(storage.task(TENANT, task.id).await.unwrap(), Some(before));
                }
                UpdateOutcome::Unknown => panic!("the task is gone"),
            }
        }
    }

    // A client records the workspace without a move, after the daemon has
    // moved the task on.
    let task = create(storage, owner, daemon, "angelia").await.unwrap();
    move_to(storage, task.id, TaskState::Preparing, 200).await;
    move_to(storage, task.id, TaskState::Running, 201).await;
    let change = TaskChange {
        by: Mover::Client,
        state: None,
        workspace: Some("/srv/ws/2"),
        landing: None,
        stopped: None,
    };
    let UpdateOutcome::Updated(recorded) = storage
        .update_task(TENANT, task.id, &change, at(300))
        .await
        .unwrap()
    else {
        panic!("the client did not record the workspace");
    };
    assert_eq!(recorded.state, TaskState::Running);
    assert_eq!(recorded.workspace.as_deref(), Some("/srv/ws/2"));
}

pub async fn a_task_walks_the_lifecycle_to_archived(storage: &dyn Storage) {
    let (owner, daemon) = setup(storage).await;
    let task = create(storage, owner, daemon, "angelia").await.unwrap();

    let change = TaskChange {
        by: Mover::Daemon,
        state: Some(TaskState::Preparing),
        workspace: Some("/var/lib/angelia-daemon/workspaces/t1"),
        landing: None,
        stopped: None,
    };
    let UpdateOutcome::Updated(preparing) = storage
        .update_task(TENANT, task.id, &change, at(200))
        .await
        .unwrap()
    else {
        panic!("the task did not start preparing");
    };
    assert_eq!(
        preparing.workspace.as_deref(),
        Some("/var/lib/angelia-daemon/workspaces/t1")
    );
    assert_eq!((preparing.revision, preparing.updated_at), (2, at(200)));
    assert_eq!(preparing.created_at, at(100));

    let lifecycle = [
        TaskState::Running,
        TaskState::Waiting,
        TaskState::Running,
        TaskState::Review,
        TaskState::Landing,
        TaskState::Review,
        TaskState::Landing,
        TaskState::Landed,
        TaskState::Archived,
    ];
    for (step, state) in lifecycle.into_iter().enumerate() {
        let UpdateOutcome::Updated(moved) =
            move_to(storage, task.id, state, 300 + step as u64).await
        else {
            panic!("the task did not move to {state:?}");
        };
        assert_eq!(moved.state, state);
        assert_eq!(moved.revision, 3 + step as u64);
        // A change of state alone keeps the workspace.
        assert_eq!(moved.workspace, preparing.workspace);
    }
    let archived = storage.task(TENANT, task.id).await.unwrap().unwrap();
    assert_eq!(
        (archived.state, archived.revision),
        (TaskState::Archived, 11)
    );
}

pub async fn unknown_task_or_another_tenant_is_unknown(storage: &dyn Storage) {
    let (owner, daemon) = setup(storage).await;
    let task = create(storage, owner, daemon, "angelia").await.unwrap();
    let change = TaskChange {
        by: Mover::Daemon,
        state: Some(TaskState::Preparing),
        workspace: None,
        landing: None,
        stopped: None,
    };

    assert_eq!(
        storage.task(TENANT, TaskId::generate()).await.unwrap(),
        None
    );
    assert_eq!(storage.task("acme", task.id).await.unwrap(), None);
    for (tenant, id) in [(TENANT, TaskId::generate()), ("acme", task.id)] {
        assert_eq!(
            storage
                .update_task(tenant, id, &change, at(200))
                .await
                .unwrap(),
            UpdateOutcome::Unknown
        );
    }
    assert_eq!(storage.task(TENANT, task.id).await.unwrap(), Some(task));
}

pub async fn concurrent_moves_from_one_state_pass_once(storage: &dyn Storage) {
    // From `review` both `landing` and `archived` are allowed, and neither
    // allows the other or itself, so exactly one of these moves may pass.
    let (owner, daemon) = setup(storage).await;
    let task = create(storage, owner, daemon, "angelia").await.unwrap();
    for (step, state) in path_to(TaskState::Review).into_iter().enumerate() {
        move_to(storage, task.id, state, 200 + step as u64).await;
    }

    let outcomes = futures_util::future::join_all((0..8).map(|attempt| {
        let to = if attempt % 2 == 0 {
            TaskState::Landing
        } else {
            TaskState::Archived
        };
        move_to(storage, task.id, to, 300)
    }))
    .await;
    let updated: Vec<&Task> = outcomes
        .iter()
        .filter_map(|outcome| match outcome {
            UpdateOutcome::Updated(task) => Some(task),
            _ => None,
        })
        .collect();
    assert_eq!(updated.len(), 1, "{outcomes:?}");
    let stored = storage.task(TENANT, task.id).await.unwrap().unwrap();
    assert_eq!(&stored, updated[0]);
    assert_eq!(stored.revision, 5);
}

pub async fn updated_at_never_steps_back(storage: &dyn Storage) {
    let (owner, daemon) = setup(storage).await;
    let task = create(storage, owner, daemon, "angelia").await.unwrap();
    move_to(storage, task.id, TaskState::Preparing, 500).await;

    // A clock that stepped back before the last change, and before creation.
    let UpdateOutcome::Updated(moved) = move_to(storage, task.id, TaskState::Running, 10).await
    else {
        panic!("the task did not move");
    };
    assert_eq!(moved.updated_at, at(500));
    assert_eq!(storage.task(TENANT, task.id).await.unwrap(), Some(moved));
}

/// A landing as a daemon reports it.
fn landing() -> AuditLanding {
    AuditLanding {
        repository: "0190a8b2-7c1d-7e3f-8a4b-5c6d7e8f9a0b".to_owned(),
        target: "refs/heads/main".to_owned(),
        commit: "3f".repeat(20),
        signer: "A1B2C3D4E5F60718293A4B5C6D7E8F9011223344".to_owned(),
    }
}

/// A new task walked to `landing`.
async fn landing_task(storage: &dyn Storage) -> (DaemonId, Task) {
    let (owner, daemon) = setup(storage).await;
    let task = create(storage, owner, daemon, "angelia").await.unwrap();
    for (step, state) in path_to(TaskState::Landing).into_iter().enumerate() {
        move_to(storage, task.id, state, 200 + step as u64).await;
    }
    let task = storage.task(TENANT, task.id).await.unwrap().unwrap();
    assert_eq!(task.state, TaskState::Landing);
    (daemon, task)
}

async fn events_of(storage: &dyn Storage, task: &Task) -> Vec<AuditEvent> {
    storage
        .audit_events_for_subject(&AuditSubject::Task(task.id.to_string()))
        .await
        .unwrap()
}

pub async fn a_move_to_landed_appends_one_landed_event(storage: &dyn Storage) {
    let (daemon, task) = landing_task(storage).await;
    assert_eq!(events_of(storage, &task).await, Vec::new());

    let landing = landing();
    let change = TaskChange {
        by: Mover::Daemon,
        state: Some(TaskState::Landed),
        workspace: None,
        landing: Some(&landing),
        stopped: None,
    };
    let UpdateOutcome::Updated(landed) = storage
        .update_task(TENANT, task.id, &change, at(400))
        .await
        .unwrap()
    else {
        panic!("the task did not land");
    };
    assert_eq!(landed.state, TaskState::Landed);
    assert_eq!(landed.revision, task.revision + 1);

    let events = events_of(storage, &task).await;
    assert_eq!(events.len(), 1, "{events:?}");
    let event = &events[0];
    assert_eq!(event.actor, AuditActor::Daemon(daemon));
    assert_eq!(event.action, AuditAction::Landed);
    assert_eq!(event.subject, AuditSubject::Task(task.id.to_string()));
    assert_eq!(event.daemon, Some(daemon));
    assert_eq!(event.client, None);
    assert_eq!(event.landing.as_ref(), Some(&landing));
    // The enrollment came first, so the landing is the daemon's last event.
    assert_eq!(
        storage
            .audit_events_for_daemon(daemon)
            .await
            .unwrap()
            .last(),
        events.last()
    );

    // Archiving the landed task appends nothing.
    move_to(storage, task.id, TaskState::Archived, 500).await;
    assert_eq!(events_of(storage, &task).await, events);
}

pub async fn a_move_to_landed_needs_its_landing_and_only_it_takes_one(storage: &dyn Storage) {
    let (_, task) = landing_task(storage).await;
    let landing = landing();
    for (state, landing) in [
        (TaskState::Landed, None),
        (TaskState::Review, Some(&landing)),
        (TaskState::Failed, Some(&landing)),
    ] {
        let change = TaskChange {
            by: Mover::Daemon,
            state: Some(state),
            workspace: None,
            landing,
            stopped: None,
        };
        let error = storage
            .update_task(TENANT, task.id, &change, at(400))
            .await
            .unwrap_err();
        assert!(
            matches!(error, StorageError::InvalidLanding),
            "{state:?}: {error}"
        );
    }
    let workspace = TaskChange {
        by: Mover::Daemon,
        state: None,
        workspace: Some("/srv/ws/1"),
        landing: Some(&landing),
        stopped: None,
    };
    let error = storage
        .update_task(TENANT, task.id, &workspace, at(400))
        .await
        .unwrap_err();
    assert!(matches!(error, StorageError::InvalidLanding), "{error}");
    assert_eq!(
        storage.task(TENANT, task.id).await.unwrap(),
        Some(task.clone())
    );
    assert_eq!(events_of(storage, &task).await, Vec::new());

    // The table still decides first, so a move from `review` is refused
    // with both states named.
    move_to(storage, task.id, TaskState::Review, 300).await;
    let change = TaskChange {
        by: Mover::Daemon,
        state: Some(TaskState::Landed),
        workspace: None,
        landing: None,
        stopped: None,
    };
    let outcome = storage
        .update_task(TENANT, task.id, &change, at(400))
        .await
        .unwrap();
    assert!(
        matches!(
            outcome,
            UpdateOutcome::Refused {
                to: TaskState::Landed,
                ..
            }
        ),
        "{outcome:?}"
    );
    assert_eq!(events_of(storage, &task).await, Vec::new());
}

pub async fn a_failed_landed_event_keeps_the_task_landing(storage: &(impl Storage + RawStatement)) {
    let (_, task) = landing_task(storage).await;
    // Without its action in the lookup table the append fails, after the
    // task's row was written in the same transaction.
    refuse_action(storage, AuditAction::Landed).await;
    let landing = landing();
    let change = TaskChange {
        by: Mover::Daemon,
        state: Some(TaskState::Landed),
        workspace: None,
        landing: Some(&landing),
        stopped: None,
    };
    let error = storage
        .update_task(TENANT, task.id, &change, at(400))
        .await
        .unwrap_err();
    assert!(matches!(error, StorageError::Query(_)), "{error}");
    assert_eq!(
        storage.task(TENANT, task.id).await.unwrap(),
        Some(task.clone())
    );
    assert_eq!(events_of(storage, &task).await, Vec::new());
}

fn stop(code: LandingStopCode, message: &str) -> LandingStopped {
    LandingStopped {
        code,
        message: message.to_owned(),
    }
}

async fn stop_task(
    storage: &dyn Storage,
    id: TaskId,
    state: Option<TaskState>,
    stopped: &LandingStopped,
    now: u64,
) -> Result<UpdateOutcome, StorageError> {
    let change = TaskChange {
        by: Mover::Daemon,
        state,
        workspace: None,
        landing: None,
        stopped: Some(stopped),
    };
    storage.update_task(TENANT, id, &change, at(now)).await
}

pub async fn a_stopped_landing_stays_on_the_task_until_the_next_landing(storage: &dyn Storage) {
    let (_, task) = landing_task(storage).await;
    assert_eq!(task.landing_stopped, None);
    let moved = stop(LandingStopCode::TargetMoved, "the target moved");
    let outcome = stop_task(storage, task.id, Some(TaskState::Review), &moved, 400);
    let UpdateOutcome::Updated(stopped) = outcome.await.unwrap() else {
        panic!("the landing did not stop");
    };
    assert_eq!(stopped.state, TaskState::Review);
    assert_eq!(stopped.revision, task.revision + 1);
    assert_eq!(stopped.landing_stopped.as_ref(), Some(&moved));
    assert_eq!(storage.tasks(TENANT).await.unwrap(), vec![stopped.clone()]);

    // A rejected answer stops a landing of a task that stays in `review`.
    let rejected = stop(LandingStopCode::SignatureRejected, "`gpgv` reported BADSIG");
    let outcome = stop_task(storage, task.id, None, &rejected, 410);
    let UpdateOutcome::Updated(again) = outcome.await.unwrap() else {
        panic!("the stop was not kept");
    };
    assert_eq!(again.state, TaskState::Review);
    assert_eq!(again.revision, stopped.revision + 1);
    assert_eq!(again.landing_stopped.as_ref(), Some(&rejected));

    // Other moves keep it, and the next landing clears it.
    move_to(storage, task.id, TaskState::Running, 420).await;
    move_to(storage, task.id, TaskState::Review, 430).await;
    let kept = storage.task(TENANT, task.id).await.unwrap().unwrap();
    assert_eq!(kept.landing_stopped.as_ref(), Some(&rejected));
    let UpdateOutcome::Updated(landing) = move_to(storage, task.id, TaskState::Landing, 440).await
    else {
        panic!("the task did not start landing");
    };
    assert_eq!(landing.landing_stopped, None);
    assert_eq!(
        storage.task(TENANT, task.id).await.unwrap(),
        Some(landing.clone())
    );

    // Only a change that leaves the task in `review` takes a stop.
    for state in [None, Some(TaskState::Failed)] {
        let error = stop_task(storage, task.id, state, &moved, 450)
            .await
            .unwrap_err();
        assert!(
            matches!(error, StorageError::InvalidLanding),
            "{state:?}: {error}"
        );
    }
    assert_eq!(storage.task(TENANT, task.id).await.unwrap(), Some(landing));
}

pub async fn tasks_survive_reopen(fixture: &impl Fixture) {
    let first = fixture.open().await;
    let (owner, daemon) = setup(&first).await;
    let task = create(&first, owner, daemon, "angelia").await.unwrap();
    let UpdateOutcome::Updated(moved) = move_to(&first, task.id, TaskState::Preparing, 200).await
    else {
        panic!("the task did not move");
    };
    first.close().await;

    let second = fixture.open().await;
    assert_eq!(second.tasks(TENANT).await.unwrap(), vec![moved]);
    second.close().await;
}
