//! Storage for the approval rules of ADR 0019, under ADR 0081.
//!
//! A rule is made from the answer a user gave in a task. A `task` rule
//! answers later calls in that task, and a `repository` rule answers them in
//! every task of the same daemon and repository that the same user created.
//! Each backend writes the rule's audit events in the transaction of the
//! change they record, and appends the event of an answer by a rule in the
//! transaction that found the rule, so a revocation that commits first
//! leaves the rule unable to answer.

use std::time::{SystemTime, UNIX_EPOCH};

use angelia_protocol::approval::{
    ApprovalRule, ApprovalScope, RuleCall, RuleEffect, RuleId, RuleTarget,
};
use angelia_protocol::session::ItemId;
use async_trait::async_trait;
use uuid::Uuid;

use super::audit::{AuditEvent, time_from_micros, undecodable};
use super::{DaemonId, StorageError, TaskId, UserId};

#[cfg(test)]
pub(crate) mod conformance;

/// How far a stored rule reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RuleScope {
    /// The task the rule was made in.
    Task,
    /// Every task of the rule's daemon and repository that its user created.
    Repository,
}

impl RuleScope {
    /// The name stored in the database.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Task => "task",
            Self::Repository => "repository",
        }
    }

    /// The protocol scope with `target`.
    pub fn with(&self, target: RuleTarget) -> ApprovalScope {
        match self {
            Self::Task => ApprovalScope::Task { target },
            Self::Repository => ApprovalScope::Repository { target },
        }
    }

    /// The scope and target of a protocol scope, or `None` for `once`.
    pub fn of(scope: &ApprovalScope) -> Option<(Self, &RuleTarget)> {
        match scope {
            ApprovalScope::Once => None,
            ApprovalScope::Task { target } => Some((Self::Task, target)),
            ApprovalScope::Repository { target } => Some((Self::Repository, target)),
        }
    }
}

/// A stored rule.
#[derive(Debug, Clone, PartialEq)]
pub struct Rule {
    pub id: RuleId,
    pub tenant: String,
    /// The task whose answer made the rule.
    pub task: TaskId,
    /// The daemon and repository of that task.
    pub daemon: DaemonId,
    pub repository: String,
    /// The user who answered, whom the rule answers for.
    pub user: UserId,
    pub scope: RuleScope,
    pub target: RuleTarget,
    pub effect: RuleEffect,
    pub created_at: SystemTime,
}

impl Rule {
    /// The rule as the protocol carries it.
    pub fn to_protocol(&self) -> ApprovalRule {
        let created_at = self
            .created_at
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| {
                u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
            });
        ApprovalRule {
            id: self.id.clone(),
            scope: self.scope.with(self.target.clone()),
            effect: self.effect,
            task: self.task.to_string().as_str().into(),
            daemon: self.daemon.to_string().as_str().into(),
            repository: self.repository.clone(),
            user: self.user.to_string(),
            created_at,
        }
    }
}

/// A rule about to be stored.
#[derive(Debug, Clone, Copy)]
pub struct NewRule<'a> {
    pub tenant: &'a str,
    pub task: TaskId,
    pub user: UserId,
    pub scope: RuleScope,
    pub target: &'a RuleTarget,
    pub effect: RuleEffect,
    pub now: SystemTime,
}

/// Storage for approval rules.
///
/// [`super::Storage`] requires it, so every backend implements it and the
/// shared cases in `conformance` run against each.
#[async_trait]
pub trait RuleStorage: Send + Sync {
    /// Stores a rule under a new id, with the daemon and the repository of
    /// its task, and appends `rule_created` by its user in the same
    /// transaction. Fails with [`StorageError::UnknownTask`] when the tenant
    /// has no task with the id, and with [`StorageError::InvalidRule`] when
    /// the target is not one a rule may store.
    async fn create_rule(&self, rule: &NewRule<'_>) -> Result<Rule, StorageError>;

    /// Every rule of `tenant`, oldest first.
    async fn rules(&self, tenant: &str) -> Result<Vec<Rule>, StorageError>;

    /// Finds the rule that answers `call` in the task of `tenant`, as
    /// [`choose`] picks it, and appends `approval_allowed` or
    /// `approval_rejected` by the rule for the approval `item` in the
    /// task's thread, in one transaction.
    async fn answer_with_rule(
        &self,
        tenant: &str,
        task: TaskId,
        item: &ItemId,
        call: &RuleCall,
    ) -> Result<Option<(Rule, AuditEvent)>, StorageError>;

    /// Deletes the rule of `tenant` and appends `rule_revoked` by `by` in
    /// the same transaction, and returns the rule, or `None` when the
    /// tenant holds no rule with the id.
    async fn revoke_rule(
        &self,
        tenant: &str,
        id: &RuleId,
        by: UserId,
    ) -> Result<Option<Rule>, StorageError>;
}

/// The rule among `rules` that answers `call`. A rule that rejects wins over
/// one that allows, and among rules of one effect the oldest wins, so a user
/// who rejected a file inside a directory they allowed keeps the rejection.
pub fn choose<'a>(rules: &'a [Rule], call: &RuleCall) -> Option<&'a Rule> {
    let matching = || rules.iter().filter(|rule| rule.target.matches(call));
    matching()
        .find(|rule| rule.effect == RuleEffect::Reject)
        .or_else(|| matching().next())
}

/// A new rule id, a hyphenated UUIDv7, so ids sort by creation time.
pub(super) fn new_rule_id() -> RuleId {
    RuleId(Uuid::now_v7().hyphenated().to_string())
}

/// The target as the text the `target` column stores, or
/// [`StorageError::InvalidRule`] for one a rule may not store.
pub(super) fn target_text(target: &RuleTarget) -> Result<String, StorageError> {
    if !target.is_valid() {
        return Err(StorageError::InvalidRule);
    }
    serde_json::to_string(target).map_err(|_| StorageError::InvalidRule)
}

/// The rule columns in the order of [`RuleRow`], for a table aliased `r`.
pub(super) const RULE_COLUMNS: &str = "r.id, r.tenant, r.task_id, r.daemon_id, r.repository, \
     r.user_id, r.scope, r.target, r.effect, r.created_at";

/// The condition on a rule `r` and a task `t` under which the rule answers
/// in the task.
pub(super) const ANSWERS_IN_TASK: &str = "r.tenant = t.tenant AND (r.task_id = t.id OR \
     (r.scope = 'repository' AND r.daemon_id = t.daemon_id AND r.repository = t.repository \
     AND r.user_id = t.created_by))";

/// The columns every backend selects for a rule, in this order, once the
/// ids are decoded from the backend's representation.
pub(super) type RuleRow = (
    String,
    String,
    Uuid,
    Uuid,
    String,
    Uuid,
    String,
    String,
    String,
    i64,
);

pub(super) fn rule_from_row(
    (id, tenant, task, daemon, repository, user, scope, target, effect, created_at): RuleRow,
) -> Result<Rule, StorageError> {
    let scope = match scope.as_str() {
        "task" => RuleScope::Task,
        "repository" => RuleScope::Repository,
        _ => return Err(undecodable(format!("rule scope `{scope}`"))),
    };
    let effect = match effect.as_str() {
        "allow" => RuleEffect::Allow,
        "reject" => RuleEffect::Reject,
        _ => return Err(undecodable(format!("rule effect `{effect}`"))),
    };
    let target = serde_json::from_str(&target)
        .map_err(|_| undecodable(format!("rule target `{target}`")))?;
    Ok(Rule {
        id: RuleId(id),
        tenant,
        task: TaskId::from_uuid(task),
        daemon: DaemonId::from_uuid(daemon),
        repository,
        user: UserId::from_uuid(user),
        scope,
        target,
        effect,
        created_at: time_from_micros(created_at),
    })
}

/// Maps the constraint errors of a rule insert to the trait's errors.
pub(super) fn rule_write_error(error: sqlx::Error) -> StorageError {
    match error.as_database_error() {
        Some(database) if database.is_check_violation() => StorageError::InvalidRule,
        _ => StorageError::Query(error),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn rule(effect: RuleEffect, target: RuleTarget, created: u64) -> Rule {
        Rule {
            id: new_rule_id(),
            tenant: "default".into(),
            task: TaskId::generate(),
            daemon: DaemonId::generate(),
            repository: "angelia".into(),
            user: UserId::generate(),
            scope: RuleScope::Task,
            target,
            effect,
            created_at: UNIX_EPOCH + std::time::Duration::from_secs(created),
        }
    }

    #[test]
    fn a_rejection_wins_and_then_the_oldest_rule() {
        let directory = RuleTarget::Directory {
            tool: "Edit".into(),
            path: "src".into(),
        };
        let file = RuleTarget::File {
            tool: "Edit".into(),
            path: "src/lib.rs".into(),
        };
        let rules = [
            rule(RuleEffect::Allow, directory.clone(), 1),
            rule(RuleEffect::Allow, file.clone(), 2),
            rule(RuleEffect::Reject, file, 3),
        ];
        let call = |path: &str| RuleCall {
            tool: "Edit".into(),
            input: json!({}),
            paths: vec![path.into()],
        };
        assert_eq!(choose(&rules, &call("src/lib.rs")), Some(&rules[2]));
        assert_eq!(choose(&rules, &call("src/main.rs")), Some(&rules[0]));
        assert_eq!(choose(&rules, &call("README.md")), None);
    }

    #[test]
    fn a_rule_reads_as_the_protocol_names_it() {
        let target = RuleTarget::Call {
            tool: "Bash".into(),
            input: json!({"command": "ls"}),
        };
        let mut stored = rule(RuleEffect::Allow, target.clone(), 2);
        stored.scope = RuleScope::Repository;
        let wire = stored.to_protocol();
        assert_eq!(wire.scope, ApprovalScope::Repository { target });
        assert_eq!(wire.created_at, 2000);
        assert_eq!(wire.user, stored.user.to_string());
        assert_eq!(wire.task.as_str(), stored.task.to_string());
    }
}
