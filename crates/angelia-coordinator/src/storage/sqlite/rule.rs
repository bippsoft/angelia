//! [`RuleStorage`] for SQLite, on the table of `0009_approval_rules.sql`.
//!
//! Ids of tasks, daemons and users are hyphenated `TEXT`, and times are
//! `INTEGER` microseconds under ADR 0038. Every write runs under
//! `BEGIN IMMEDIATE`, which takes the write lock before it reads, so an
//! answer by a rule and the revocation of that rule are serialized.
//!
//! An answer by a rule and a revocation commit on the durable connection of
//! ADR 0056. The daemon acts on the answer once the coordinator sends it, so
//! its audit event must survive, and a lost revocation would quietly restore
//! the rule. A new rule runs at `NORMAL`, since losing it only asks the user
//! again.

use async_trait::async_trait;
use sqlx::Connection as _;
use uuid::fmt::Hyphenated;

use angelia_protocol::approval::{RuleCall, RuleEffect, RuleId};
use angelia_protocol::session::ItemId;

use super::SqliteStorage;
use super::audit::insert_event;
use crate::storage::audit::{
    AuditAction, AuditActor, AuditEvent, AuditSubject, micros_at_or_after,
};
use crate::storage::rule::{
    ANSWERS_IN_TASK, RULE_COLUMNS, RuleRow, new_rule_id, rule_from_row, rule_write_error,
    target_text,
};
use crate::storage::{NewRule, Rule, RuleStorage, StorageError, TaskId, UserId, choose};

/// A rule row as SQLite returns it.
type SqliteRuleRow = (
    String,
    String,
    Hyphenated,
    Hyphenated,
    String,
    Hyphenated,
    String,
    String,
    String,
    i64,
);

fn decode(row: SqliteRuleRow) -> Result<Rule, StorageError> {
    let (id, tenant, task, daemon, repository, user, scope, target, effect, created) = row;
    let row: RuleRow = (
        id,
        tenant,
        task.into_uuid(),
        daemon.into_uuid(),
        repository,
        user.into_uuid(),
        scope,
        target,
        effect,
        created,
    );
    rule_from_row(row)
}

async fn select_rule<'e>(
    executor: impl sqlx::SqliteExecutor<'e>,
    tenant: &str,
    id: &RuleId,
) -> Result<Option<Rule>, StorageError> {
    let sql =
        format!("SELECT {RULE_COLUMNS} FROM approval_rules r WHERE r.id = ? AND r.tenant = ?");
    let row = sqlx::query_as::<_, SqliteRuleRow>(sqlx::AssertSqlSafe(sql))
        .bind(id.as_str())
        .bind(tenant)
        .fetch_optional(executor)
        .await?;
    row.map(decode).transpose()
}

#[async_trait]
impl RuleStorage for SqliteStorage {
    async fn create_rule(&self, rule: &NewRule<'_>) -> Result<Rule, StorageError> {
        let target = target_text(rule.target)?;
        let id = new_rule_id();
        let now = micros_at_or_after(rule.now);
        let mut connection = self.pool.acquire().await?;
        let mut tx = connection.begin_with("BEGIN IMMEDIATE").await?;
        // The insert selects from `tasks`, so it stores nothing unless the
        // task is in the tenant.
        let inserted = sqlx::query(
            "INSERT INTO approval_rules (id, tenant, task_id, daemon_id, repository, user_id, \
             scope, target, effect, created_at) \
             SELECT ?, tenant, id, daemon_id, repository, ?, ?, ?, ?, ? FROM tasks \
             WHERE id = ? AND tenant = ?",
        )
        .bind(id.as_str())
        .bind(rule.user.as_uuid().hyphenated())
        .bind(rule.scope.as_str())
        .bind(&target)
        .bind(rule.effect.as_str())
        .bind(now)
        .bind(rule.task.as_uuid().hyphenated())
        .bind(rule.tenant)
        .execute(&mut *tx)
        .await
        .map_err(rule_write_error)?;
        if inserted.rows_affected() == 0 {
            return Err(StorageError::UnknownTask);
        }
        insert_event(
            &mut *tx,
            &AuditActor::User(rule.user),
            AuditAction::RuleCreated,
            &AuditSubject::Rule(id.clone()),
            None,
        )
        .await?;
        let stored = select_rule(&mut *tx, rule.tenant, &id)
            .await?
            .ok_or(StorageError::UnknownTask)?;
        tx.commit().await?;
        Ok(stored)
    }

    async fn rules(&self, tenant: &str) -> Result<Vec<Rule>, StorageError> {
        let sql = format!(
            "SELECT {RULE_COLUMNS} FROM approval_rules r WHERE r.tenant = ? \
             ORDER BY r.created_at, r.id"
        );
        let rows = sqlx::query_as::<_, SqliteRuleRow>(sqlx::AssertSqlSafe(sql))
            .bind(tenant)
            .fetch_all(&self.pool)
            .await?;
        rows.into_iter().map(decode).collect()
    }

    async fn answer_with_rule(
        &self,
        tenant: &str,
        task: TaskId,
        item: &ItemId,
        call: &RuleCall,
    ) -> Result<Option<(Rule, AuditEvent)>, StorageError> {
        let mut connection = self.durable_connection().await?;
        // Dropping the transaction without a commit rolls it back.
        let mut tx = connection.begin_with("BEGIN IMMEDIATE").await?;
        let sql = format!(
            "SELECT {RULE_COLUMNS} FROM approval_rules r JOIN tasks t ON t.id = ? AND t.tenant = ? \
             WHERE {ANSWERS_IN_TASK} ORDER BY r.created_at, r.id"
        );
        let rows = sqlx::query_as::<_, SqliteRuleRow>(sqlx::AssertSqlSafe(sql))
            .bind(task.as_uuid().hyphenated())
            .bind(tenant)
            .fetch_all(&mut *tx)
            .await?;
        let rules = rows
            .into_iter()
            .map(decode)
            .collect::<Result<Vec<_>, _>>()?;
        let Some(rule) = choose(&rules, call).cloned() else {
            return Ok(None);
        };
        let action = match rule.effect {
            RuleEffect::Allow => AuditAction::ApprovalAllowed,
            RuleEffect::Reject => AuditAction::ApprovalRejected,
        };
        let actor = AuditActor::Rule {
            rule: rule.id.clone(),
            owner: rule.user,
        };
        let subject = AuditSubject::Approval {
            thread: task.to_string().as_str().into(),
            item: item.clone(),
        };
        let event = insert_event(&mut *tx, &actor, action, &subject, None).await?;
        tx.commit().await?;
        Ok(Some((rule, event)))
    }

    async fn revoke_rule(
        &self,
        tenant: &str,
        id: &RuleId,
        by: UserId,
    ) -> Result<Option<Rule>, StorageError> {
        let mut connection = self.durable_connection().await?;
        let mut tx = connection.begin_with("BEGIN IMMEDIATE").await?;
        let Some(rule) = select_rule(&mut *tx, tenant, id).await? else {
            return Ok(None);
        };
        sqlx::query("DELETE FROM approval_rules WHERE id = ?")
            .bind(id.as_str())
            .execute(&mut *tx)
            .await?;
        insert_event(
            &mut *tx,
            &AuditActor::User(by),
            AuditAction::RuleRevoked,
            &AuditSubject::Rule(id.clone()),
            None,
        )
        .await?;
        tx.commit().await?;
        Ok(Some(rule))
    }
}
