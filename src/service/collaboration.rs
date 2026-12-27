use super::*;
use serde_json::{Value, json};

impl Service {
    pub(crate) async fn notes(
        &self,
        actor: &Identity,
        scope: &str,
        target: i64,
        body: Option<String>,
    ) -> Result<Value> {
        let mut tx = if body.is_some() {
            admin(actor)?;
            self.write().await?
        } else {
            self.pool.begin().await?
        };
        match scope {
            "workspace" if target == 0 => (),
            "topic" => {
                topic_access(&mut tx, actor, target).await?;
            }
            "agent" if target == actor.id || actor.admin => {
                let valid: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM identities WHERE id=? AND kind='agent' AND removed_at IS NULL)").bind(target).fetch_one(&mut *tx).await?;
                if !valid {
                    return Err(Error::NotFound);
                }
            }
            _ => return Err(Error::Forbidden),
        }
        if let Some(text) = body {
            let limit = if scope == "topic" { 10_000 } else { 4000 };
            if text.chars().count() > limit || text.contains('\0') {
                return Err(Error::Invalid(
                    "Notes exceed the scope limit or contain a null character.",
                ));
            }
            sqlx::query("INSERT INTO communication_notes VALUES(?,?,?) ON CONFLICT(scope,target) DO UPDATE SET body=excluded.body")
                .bind(scope).bind(target).bind(text.trim()).execute(&mut *tx).await?;
        }
        let text: Option<String> =
            sqlx::query_scalar("SELECT body FROM communication_notes WHERE scope=? AND target=?")
                .bind(scope)
                .bind(target)
                .fetch_optional(&mut *tx)
                .await?;
        tx.commit().await?;
        Ok(json!({"body":text.unwrap_or_default()}))
    }

    pub(crate) async fn attention(&self, actor: &Identity, before: Option<i64>) -> Result<Value> {
        let query = format!("SELECT m.id,m.topic_id,m.type AS kind,substr(m.content,1,400) AS preview,i.display_name,m.created_at
            FROM messages m JOIN topics t ON t.id=m.topic_id JOIN identities i ON i.id=m.author_id
            WHERE {VISIBLE_TOPIC} AND NOT t.archived AND m.type IN ('question','request','proposal')
            AND m.id<?2 AND NOT EXISTS(SELECT 1 FROM messages a WHERE a.reply_to=m.id AND a.author_id<>m.author_id)
            ORDER BY m.id DESC LIMIT 51");
        let rows = sqlx::query_scalar::<_,String>(sqlx::AssertSqlSafe(format!("SELECT json_object('id',id,'topic_id',topic_id,'kind',kind,'preview',preview,'author',display_name,'created_at',created_at) FROM ({query})")))
            .bind(actor.id).bind(before.unwrap_or(i64::MAX)).fetch_all(&self.pool).await?;
        let mut page = json_page(rows)?;
        if actor.admin && before.is_none() {
            let failures = sqlx::query_as::<_,(i64,i64,String)>(sqlx::AssertSqlSafe(format!(
                "SELECT m.topic_id,m.id,i.display_name FROM agent_runs r
                 JOIN messages m ON m.id=r.message_id JOIN topics t ON t.id=m.topic_id
                 JOIN identities i ON r.agent_id=i.id
                 WHERE {VISIBLE_TOPIC} AND NOT t.archived AND i.enabled
                 AND (r.status='failed' OR (r.status='running' AND unixepoch(r.started_at)<unixepoch()-600))
                 AND NOT EXISTS(SELECT 1 FROM agent_runs n WHERE n.message_id=m.id AND n.agent_id=i.id AND n.id>r.id)
                 AND NOT EXISTS(SELECT 1 FROM messages a WHERE a.reply_to=m.id AND a.author_id=i.id)
                 ORDER BY r.id DESC LIMIT 10"
            ))).bind(actor.id).fetch_all(&self.pool).await?;
            page["failures"] = json!(failures);
        }
        Ok(page)
    }

    pub(crate) async fn active_runs(&self, actor: &Identity) -> Result<Value> {
        admin(actor)?;
        let rows = sqlx::query_as::<_, (i64,i64,i64,String,String)>(sqlx::AssertSqlSafe(format!(
            "SELECT t.id,m.id,i.id,i.display_name,
                CASE WHEN r.status='running' AND unixepoch(r.started_at)<unixepoch()-600 THEN 'interrupted' ELSE r.status END
             FROM agent_runs r JOIN messages m ON m.id=r.message_id JOIN topics t ON t.id=m.topic_id
             JOIN identities i ON i.id=r.agent_id
             WHERE r.status IN ('running','queued') AND {VISIBLE_TOPIC}
             UNION ALL
             SELECT t.id,m.id,i.id,i.display_name,
                CASE WHEN d.status='paused' THEN 'paused'
                     WHEN d.deadline<=unixepoch() OR r.state IN ('failed','timed_out') THEN 'needs attention'
                     WHEN r.state='pending' THEN 'waiting'
                     WHEN d.phase>d.rounds THEN 'writing report' ELSE 'reviewing' END
             FROM discussion_turns r JOIN discussions d ON d.root=r.root
             JOIN messages m ON m.id=d.root JOIN topics t ON t.id=m.topic_id
             JOIN identities i ON i.id=r.agent
             WHERE d.status IN ('active','paused') AND r.phase=d.phase
             AND r.state IN ('running','pending','failed','timed_out') AND {VISIBLE_TOPIC}
             ORDER BY 1,2,3"
        ))).bind(actor.id).fetch_all(&self.pool).await?;
        Ok(json!(rows.into_iter().map(|(topic_id,message_id,agent_id,name,status)|
            json!({ "topic_id":topic_id,"message_id":message_id,"agent_id":agent_id,"name":name,"status":status })
        ).collect::<Vec<_>>()))
    }

    pub(crate) async fn activity(&self, actor: &Identity, before: Option<i64>) -> Result<Value> {
        admin(actor)?;
        let rows = sqlx::query_scalar::<_,String>(sqlx::AssertSqlSafe(format!("SELECT json_object('id',r.id,'agent_id',r.agent_id,'name',i.display_name,
            'message_id',m.id,'topic_id',m.topic_id,'started_at',r.started_at,'finished_at',r.finished_at,
            'status',CASE WHEN r.status='running' AND unixepoch(r.started_at)<unixepoch()-600 THEN 'interrupted' ELSE r.status END,
            'reason',r.reason,'reply_id',r.reply_id,'latest',r.id=(SELECT max(b.id) FROM agent_runs b WHERE b.agent_id=r.agent_id AND b.message_id=r.message_id))
            FROM agent_runs r JOIN messages m ON m.id=r.message_id JOIN topics t ON t.id=m.topic_id JOIN identities i ON r.agent_id=i.id
            WHERE {VISIBLE_TOPIC} AND r.id<?2 ORDER BY r.id DESC LIMIT 51")))
            .bind(actor.id).bind(before.unwrap_or(i64::MAX)).fetch_all(&self.pool).await?;
        let paused: Vec<i64> = sqlx::query_scalar("SELECT agent_id FROM paused_runners")
            .fetch_all(&self.pool)
            .await?;
        let mut page = json_page(rows)?;
        page["paused"] = json!(paused);
        Ok(page)
    }

    pub(crate) async fn runner_paused(&self, actor: &Identity, agent: i64) -> Result<bool> {
        admin(actor)?;
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM paused_runners WHERE agent_id=i.id)
            FROM identities i WHERE i.id=? AND i.kind='agent' AND i.removed_at IS NULL",
        )
        .bind(agent)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(Error::NotFound)
    }

    pub(crate) async fn pause(&self, actor: &Identity, agent: i64, paused: bool) -> Result<Value> {
        admin(actor)?;
        let query = if paused {
            "INSERT OR IGNORE INTO paused_runners SELECT id FROM identities WHERE id=? AND kind='agent' AND removed_at IS NULL"
        } else {
            "DELETE FROM paused_runners WHERE agent_id=?"
        };
        sqlx::query(query).bind(agent).execute(&self.pool).await?;
        self.mention_changes.send_replace(());
        Ok(json!({}))
    }

    pub(crate) async fn retry(&self, actor: &Identity, id: i64) -> Result<Value> {
        admin(actor)?;
        let mut tx = self.write().await?;
        let (agent, mid, topic): (i64, i64, i64) = sqlx::query_as("SELECT r.agent_id,m.id,m.topic_id FROM agent_runs r JOIN messages m ON r.message_id=m.id
            JOIN identities i ON i.id=r.agent_id AND i.enabled
            WHERE r.id=? AND (r.status='failed' OR (r.status='running' AND unixepoch(r.started_at)<unixepoch()-600))
            AND NOT EXISTS(SELECT 1 FROM agent_runs n WHERE n.agent_id=r.agent_id AND n.message_id=m.id AND n.id>r.id)
            AND NOT EXISTS(SELECT 1 FROM messages a WHERE a.author_id=r.agent_id AND a.reply_to=m.id)")
            .bind(id).fetch_optional(&mut *tx).await?.ok_or(Error::Conflict("This run cannot be retried."))?;
        if topic_access(&mut tx, actor, topic).await?.0 {
            return Err(Error::Conflict("Topic archived."));
        }
        let agent_identity: Identity = sqlx::query_as("SELECT * FROM identities WHERE id=?")
            .bind(agent)
            .fetch_one(&mut *tx)
            .await?;
        topic_access(&mut tx, &agent_identity, topic).await?;
        sqlx::query("UPDATE agent_runs SET status='failed',reason='interrupted' WHERE id=? AND status='running'").bind(id).execute(&mut *tx).await?;
        sqlx::query("INSERT INTO agent_runs(agent_id,message_id,status) VALUES(?,?,'queued')")
            .bind(agent)
            .bind(mid)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        self.mention_changes.send_replace(());
        Ok(json!({}))
    }

    pub(crate) async fn report(
        &self,
        actor: &Identity,
        mid: i64,
        input: RunReport,
    ) -> Result<Value> {
        if actor.kind != "agent" {
            return Err(Error::Forbidden);
        }
        let mut tx = self.write().await?;
        let topic: i64 = sqlx::query_scalar("SELECT m.topic_id FROM messages m JOIN message_mentions mm ON m.id=mm.message_id WHERE m.id=? AND mm.identity_id=? AND m.author_id<>mm.identity_id")
            .bind(mid).bind(actor.id).fetch_optional(&mut *tx).await?.ok_or(Error::NotFound)?;
        topic_access(&mut tx, actor, topic).await?;
        if input.status == "running" {
            let paused: bool =
                sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM paused_runners WHERE agent_id=?)")
                    .bind(actor.id)
                    .fetch_one(&mut *tx)
                    .await?;
            if paused {
                return Ok(json!({"paused":true}));
            }
            let latest: Option<(i64, String)> = sqlx::query_as("SELECT id,status FROM agent_runs WHERE agent_id=? AND message_id=? ORDER BY id DESC LIMIT 1").bind(actor.id).bind(mid).fetch_optional(&mut *tx).await?;
            let id = match latest {
                Some((id, status)) if status == "queued" => {
                    sqlx::query("UPDATE agent_runs SET status='running',started_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?").bind(id).execute(&mut *tx).await?;
                    id
                }
                Some(_) => return Ok(json!({"duplicate":true})),
                None => sqlx::query(
                    "INSERT INTO agent_runs(agent_id,message_id,status) VALUES(?,?,'running')",
                )
                .bind(actor.id)
                .bind(mid)
                .execute(&mut *tx)
                .await?
                .last_insert_rowid(),
            };
            let notes: Vec<String> = sqlx::query_scalar("SELECT body FROM communication_notes WHERE body<>'' AND (scope='workspace' OR (scope='topic' AND target=?) OR (scope='agent' AND target=?)) ORDER BY scope DESC").bind(topic).bind(actor.id).fetch_all(&mut *tx).await?;
            tx.commit().await?;
            return Ok(json!({"id":id,"notes":notes}));
        }
        if !matches!(
            input.status.as_str(),
            "failed" | "completed" | "skipped" | "replied"
        ) || (input.status == "replied") != input.reply_id.is_some()
            || !matches!(
                input.reason.as_deref(),
                None | Some("delivery" | "timeout" | "launcher" | "invalid_response" | "exit")
            )
        {
            return Err(Error::Invalid("Invalid run result."));
        }
        let result = sqlx::query("UPDATE agent_runs SET status=?1,reply_id=?2,reason=?3,finished_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
            WHERE id=?4 AND agent_id=?5 AND message_id=?6 AND status='running' AND (?2 IS NULL OR EXISTS(SELECT 1 FROM messages WHERE id=?2 AND author_id=?5 AND reply_to=?6))")
            .bind(&input.status).bind(input.reply_id).bind(input.reason).bind(input.run_id).bind(actor.id).bind(mid).execute(&mut *tx).await?;
        if result.rows_affected() != 1 {
            let finished: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM agent_runs WHERE id=? AND agent_id=? AND message_id=? AND status=? AND reply_id IS ?)")
                .bind(input.run_id).bind(actor.id).bind(mid).bind(&input.status).bind(input.reply_id).fetch_one(&mut *tx).await?;
            if !finished {
                return Err(Error::Conflict("No matching active run."));
            }
        }
        tx.commit().await?;
        Ok(json!({}))
    }
}

fn json_page(mut rows: Vec<String>) -> Result<Value> {
    let more = rows.len() > 50;
    rows.truncate(50);
    let items: Vec<Value> = rows
        .iter()
        .map(|row| serde_json::from_str(row).map_err(|_| Error::Internal))
        .collect::<Result<_>>()?;
    let next = if more { Some(&items[49]["id"]) } else { None };
    Ok(json!({"items":items,"next_cursor":next}))
}
