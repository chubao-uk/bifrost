use super::*;
use serde_json::{Value, json};

fn normalize(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .nfc()
        .collect::<String>()
        .to_lowercase()
}

pub(super) async fn check_content(db: &mut SqliteConnection, input: &NewMessage) -> Result<()> {
    if input.mentions.is_empty() {
        return Ok(());
    }
    let mut remaining = normalize(&input.content);
    let mut names = Vec::new();
    for id in &input.mentions {
        if let Some((display, handle)) = sqlx::query_as::<_, (String, String)>(
            "SELECT display_name,handle FROM identities WHERE id=?",
        )
        .bind(id)
        .fetch_optional(&mut *db)
        .await?
        {
            names.push(format!("@{}", normalize(&display)));
            names.push(format!("@{}", normalize(&handle)));
        }
    }
    names.sort_by_key(|s| std::cmp::Reverse(s.len()));
    for name in names {
        remaining = remaining.replace(&name, " ");
    }
    if remaining
        .split_whitespace()
        .all(|word| word.starts_with('@') || !word.chars().any(char::is_alphanumeric))
    {
        return Err(Error::Invalid(
            "Add a message or question after the mentions.",
        ));
    }
    Ok(())
}

impl Service {
    pub(crate) async fn delete_topic(&self, actor: &Identity, topic: i64) -> Result<()> {
        if actor.kind != "human" {
            return Err(Error::Forbidden);
        }
        let mut tx = self.write().await?;
        topic_access(&mut tx, actor, topic).await?;
        topic_manager(&mut tx, actor, topic).await?;
        for statement in [
            "INSERT INTO retired_topics VALUES(?)",
            "DELETE FROM discussion_turns WHERE root IN (SELECT id FROM messages WHERE topic_id=?)",
            "DELETE FROM discussions WHERE root IN (SELECT id FROM messages WHERE topic_id=?)",
            "DELETE FROM agent_runs WHERE message_id IN (SELECT id FROM messages WHERE topic_id=?)",
            "DELETE FROM message_mentions WHERE message_id IN (SELECT id FROM messages WHERE topic_id=?)",
            "DELETE FROM read_cursors WHERE topic_id=?",
            "DELETE FROM messages WHERE topic_id=?",
            "DELETE FROM topic_members WHERE topic_id=?",
            "DELETE FROM communication_notes WHERE scope='topic' AND target=?",
            "DELETE FROM topics WHERE id=?",
        ] {
            sqlx::query(statement).bind(topic).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub(crate) async fn delete_message(&self, actor: &Identity, topic: i64, id: i64) -> Result<()> {
        if actor.kind != "human" {
            return Err(Error::Forbidden);
        }
        let mut tx = self.write().await?;
        topic_access(&mut tx, actor, topic).await?;
        let author: i64 =
            sqlx::query_scalar("SELECT author_id FROM messages WHERE topic_id=? AND id=?")
                .bind(topic)
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or(Error::NotFound)?;
        if author != actor.id && !actor.admin {
            return Err(Error::Forbidden);
        }
        let active:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM discussions d WHERE status IN ('active','paused')
            AND (root=?1 OR EXISTS(SELECT 1 FROM discussion_turns r WHERE r.root=d.root AND r.published=?1)))")
            .bind(id).fetch_one(&mut *tx).await?;
        if active {
            return Err(Error::Conflict(
                "Stop the active discussion before deleting its messages.",
            ));
        }
        // Move cursors back to the last surviving predecessor, without acknowledging any later messages.
        let previous: Option<i64> =
            sqlx::query_scalar("SELECT max(id) FROM messages WHERE topic_id=? AND id<?")
                .bind(topic)
                .bind(id)
                .fetch_one(&mut *tx)
                .await?;
        if let Some(previous) = previous {
            sqlx::query("UPDATE read_cursors SET message_id=? WHERE message_id=?")
                .bind(previous)
                .bind(id)
                .execute(&mut *tx)
                .await?;
        } else {
            sqlx::query("DELETE FROM read_cursors WHERE message_id=?")
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
        for statement in [
            "INSERT INTO retired_submissions SELECT author_id,idempotency_key FROM messages WHERE id=? AND idempotency_key IS NOT NULL",
            "DELETE FROM discussion_turns WHERE root=?",
            "DELETE FROM discussions WHERE root=?",
            "UPDATE discussion_turns SET published=NULL,answer=NULL,state='deleted' WHERE published=?",
            "DELETE FROM agent_runs WHERE message_id=?",
            "UPDATE agent_runs SET reply_id=NULL,status='completed',reason='reply_deleted' WHERE reply_id=?",
            "DELETE FROM message_mentions WHERE message_id=?",
            "UPDATE messages SET reply_to=NULL WHERE reply_to=?",
            "DELETE FROM messages WHERE id=?",
        ] {
            sqlx::query(statement).bind(id).execute(&mut *tx).await?;
        }
        sqlx::query("UPDATE topics SET deletion_revision=deletion_revision+1,
            last_activity_at=coalesce((SELECT created_at FROM messages WHERE topic_id=?1 ORDER BY id DESC LIMIT 1),created_at) WHERE id=?1")
            .bind(topic).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(())
    }

    pub(crate) async fn mention_status(
        &self,
        actor: &Identity,
        topic: i64,
        ids: Vec<i64>,
    ) -> Result<Value> {
        if ids.len() > 100 {
            return Err(Error::Invalid("Request up to 100 messages."));
        }
        let mut tx = self.pool.begin().await?;
        topic_access(&mut tx, actor, topic).await?;
        let rows:Vec<(i64,i64,String)>=sqlx::query_as("SELECT m.id,i.id,CASE
            WHEN EXISTS(SELECT 1 FROM messages a WHERE a.reply_to=m.id AND a.author_id=i.id) THEN 'replied'
            WHEN r.status='running' AND unixepoch(r.started_at)<unixepoch()-600 THEN 'interrupted'
            WHEN r.reason='reply_deleted' THEN 'deleted'
            WHEN r.status IS NOT NULL THEN r.status
            WHEN NOT i.enabled THEN 'disabled'
            WHEN EXISTS(SELECT 1 FROM paused_runners p WHERE p.agent_id=i.id) THEN 'paused'
            ELSE 'unconfirmed' END
            FROM messages m JOIN message_mentions mm ON mm.message_id=m.id
            JOIN identities i ON i.id=mm.identity_id
            LEFT JOIN agent_runs r ON r.id=(SELECT max(id) FROM agent_runs WHERE message_id=m.id AND agent_id=i.id)
            WHERE m.topic_id=? AND i.kind='agent' AND m.id IN (SELECT value FROM json_each(?))")
            .bind(topic).bind(json!(ids).to_string()).fetch_all(&mut *tx).await?;
        let mut statuses = json!({});
        for (mid, agent, status) in rows {
            statuses[mid.to_string()][agent.to_string()] = json!(status);
        }
        Ok(statuses)
    }
}
