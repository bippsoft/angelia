//! [`RuleStorage`] for Postgres, on the table of `0009_approval_rules.sql`.
//!
//! Ids of tasks, daemons and users are `uuid`, and times are `bigint`
//! microseconds under ADR 0038. Where SQLite takes its write lock with
//! `BEGIN IMMEDIATE`, an answer by a rule reads the rules with
//! `FOR SHARE`, so a revocation's `DELETE` waits until the answer and its
//! audit event commit, and an answer that starts after the revocation no
//! longer finds the rule.

use async_trait::async_trait;

use angelia_protocol::approval::{RuleCall, RuleEffect, RuleId};
use angelia_protocol::session::ItemId;

use super::PostgresStorage;
use super::audit::insert_event;
use crate::storage::audit::{
    AuditAction, AuditActor, AuditEvent, AuditSubject, micros_at_or_after,
};
use crate::storage::rule::{
    ANSWERS_IN_TASK, RULE_COLUMNS, RuleRow, new_rule_id, rule_from_row, rule_write_error,
    target_text,
};
use crate::storage::{NewRule, Rule, RuleStorage, StorageError, TaskId, UserId, choose};

async fn select_rule<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    tenant: &str,
    id: &RuleId,
    lock: bool,
) -> Result<Option<Rule>, StorageError> {
    let lock = if lock { " FOR UPDATE" } else { "" };
    let sql = format!(
        "SELECT {RULE_COLUMNS} FROM approval_rules r WHERE r.id = $1 AND r.tenant = $2{lock}"
    );
    let row = sqlx::query_as::<_, RuleRow>(sqlx::AssertSqlSafe(sql))
        .bind(id.as_str())
        .bind(tenant)
        .fetch_optional(executor)
        .await?;
    row.map(rule_from_row).transpose()
}

#[async_trait]
impl RuleStorage for PostgresStorage {
    async fn create_rule(&self, rule: &NewRule<'_>) -> Result<Rule, StorageError> {
        let target = target_text(rule.target)?;
        let id = new_rule_id();
        let now = micros_at_or_after(rule.now);
        let mut tx = self.pool.begin().await?;
        // The insert selects from `tasks`, so it stores nothing unless the
        // task is in the tenant.
        let inserted = sqlx::query(
            "INSERT INTO approval_rules (id, tenant, task_id, daemon_id, repository, user_id, \
             scope, target, effect, created_at) \
             SELECT $1, tenant, id, daemon_id, repository, $2, $3, $4, $5, $6 FROM tasks \
             WHERE id = $7 AND tenant = $8",
        )
        .bind(id.as_str())
        .bind(rule.user.as_uuid())
        .bind(rule.scope.as_str())
        .bind(&target)
        .bind(rule.effect.as_str())
        .bind(now)
        .bind(rule.task.as_uuid())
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
        let stored = select_rule(&mut *tx, rule.tenant, &id, false)
            .await?
            .ok_or(StorageError::UnknownTask)?;
        tx.commit().await?;
        Ok(stored)
    }

    async fn rules(&self, tenant: &str) -> Result<Vec<Rule>, StorageError> {
        let sql = format!(
            "SELECT {RULE_COLUMNS} FROM approval_rules r WHERE r.tenant = $1 \
             ORDER BY r.created_at, r.id"
        );
        let rows = sqlx::query_as::<_, RuleRow>(sqlx::AssertSqlSafe(sql))
            .bind(tenant)
            .fetch_all(&self.pool)
            .await?;
        rows.into_iter().map(rule_from_row).collect()
    }

    async fn answer_with_rule(
        &self,
        tenant: &str,
        task: TaskId,
        item: &ItemId,
        call: &RuleCall,
    ) -> Result<Option<(Rule, AuditEvent)>, StorageError> {
        // Dropping the transaction without a commit rolls it back.
        let mut tx = self.pool.begin().await?;
        let sql = format!(
            "SELECT {RULE_COLUMNS} FROM approval_rules r JOIN tasks t ON t.id = $1 AND t.tenant = $2 \
             WHERE {ANSWERS_IN_TASK} ORDER BY r.created_at, r.id FOR SHARE OF r"
        );
        let rows = sqlx::query_as::<_, RuleRow>(sqlx::AssertSqlSafe(sql))
            .bind(task.as_uuid())
            .bind(tenant)
            .fetch_all(&mut *tx)
            .await?;
        let rules = rows
            .into_iter()
            .map(rule_from_row)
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
        let mut tx = self.pool.begin().await?;
        let Some(rule) = select_rule(&mut *tx, tenant, id, true).await? else {
            return Ok(None);
        };
        sqlx::query("DELETE FROM approval_rules WHERE id = $1")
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
