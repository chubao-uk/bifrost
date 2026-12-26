use super::*;
use serde_json::{Value, json};

const CHANGED: Error = Error::Conflict("Discussion changed. Refresh and try again.");

#[derive(sqlx::FromRow)]
struct Session {
    root: i64,
    topic: i64,
    phase: i64,
    rounds: i64,
    reporter: i64,
    status: String,
    independent: bool,
    timeout_minutes: i64,
}

async fn session(db: &mut SqliteConnection, root: i64) -> Result<Session> {
    sqlx::query_as("SELECT d.*,m.topic_id AS topic FROM discussions d JOIN messages m ON m.id=d.root WHERE d.root=?")
        .bind(root).fetch_optional(db).await?.ok_or(Error::NotFound)
}

async fn expire(db: &mut SqliteConnection) -> Result<()> {
    sqlx::query(
        "UPDATE discussion_turns SET state='timed_out' WHERE state IN ('pending','running')
        AND root IN (SELECT root FROM discussions WHERE status='active' AND deadline<=unixepoch())",
    )
    .execute(db)
    .await?;
    Ok(())
}

async fn publish(db: &mut SqliteConnection, s: &Session) -> Result<()> {
    let answers:Vec<(i64,i64,String)>=sqlx::query_as("SELECT id,agent,answer FROM discussion_turns WHERE root=? AND phase=? AND state='submitted' AND published IS NULL ORDER BY id")
        .bind(s.root).bind(s.phase).fetch_all(&mut *db).await?;
    for (turn, agent, answer) in answers {
        let heading = if s.phase > s.rounds {
            "Final report".to_owned()
        } else {
            format!("Round {}", s.phase)
        };
        let id:i64=sqlx::query_scalar("INSERT INTO messages(topic_id,author_id,reply_to,type,content) VALUES(?,?,?,'result',?) RETURNING id")
            .bind(s.topic).bind(agent).bind(s.root).bind(format!("**{heading}**\n\n{answer}")).fetch_one(&mut *db).await?;
        sqlx::query("UPDATE discussion_turns SET published=? WHERE id=?")
            .bind(id)
            .bind(turn)
            .execute(&mut *db)
            .await?;
        sqlx::query(
            "UPDATE topics SET last_activity_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?",
        )
        .bind(s.topic)
        .execute(&mut *db)
        .await?;
    }
    Ok(())
}

async fn advance(db: &mut SqliteConnection, s: &Session) -> Result<()> {
    if s.status != "active" {
        return Ok(());
    }
    let waiting:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM discussion_turns WHERE root=? AND phase=? AND state NOT IN ('submitted','skipped'))")
        .bind(s.root).bind(s.phase).fetch_one(&mut *db).await?;
    if !waiting || !s.independent || s.phase > 1 {
        publish(db, s).await?;
    }
    if waiting {
        return Ok(());
    }
    if s.phase > s.rounds {
        sqlx::query("UPDATE discussions SET status='completed', deadline=NULL WHERE root=?")
            .bind(s.root)
            .execute(db)
            .await?;
        return Ok(());
    }
    let next = s.phase + 1;
    if next > s.rounds {
        sqlx::query("INSERT INTO discussion_turns(root,phase,agent) VALUES(?,?,?)")
            .bind(s.root)
            .bind(next)
            .bind(s.reporter)
            .execute(&mut *db)
            .await?;
    } else {
        sqlx::query("INSERT INTO discussion_turns(root,phase,agent) SELECT root,?,agent FROM discussion_turns WHERE root=? AND phase=1")
            .bind(next).bind(s.root).execute(&mut *db).await?;
    }
    sqlx::query("UPDATE discussions SET phase=?,deadline=unixepoch()+? WHERE root=?")
        .bind(next)
        .bind(s.timeout_minutes * 60)
        .bind(s.root)
        .execute(db)
        .await?;
    Ok(())
}

type PendingRow = (i64, i64, i64, i64, i64, i64, String, String, String);

type PreviousRow = (i64, String, String, Option<String>, Option<i64>);

impl Service {
    pub(crate) async fn start_discussion(
        &self,
        actor: &Identity,
        topic: i64,
        input: DiscussionInput,
    ) -> Result<Value> {
        admin(actor)?;
        if input.agents.len() < 2
            || input.agents.len() > 12
            || !input.agents.contains(&input.reporter)
            || input
                .agents
                .iter()
                .enumerate()
                .any(|(i, id)| input.agents[..i].contains(id))
            || input.rounds == 0
            || !(1..=10080).contains(&input.timeout_minutes)
            || input.title.trim().is_empty()
            || input.prompt.trim().is_empty()
            || !field(&input.title, 160)
            || !field(&input.prompt, 6000)
            || !field(&input.template, 1000)
            || input.report_template.chars().count() > 4000
            || input.report_template.contains('\0')
            || input.key.is_empty()
            || !field(&input.key, 90)
        {
            return Err(Error::Invalid(
                "Choose 2–12 distinct agents, a report author and valid discussion settings.",
            ));
        }
        let mut tx = self.write().await?;
        topic_access(&mut tx, actor, topic).await?;
        let request = serde_json::to_string(&input).map_err(|_| Error::Internal)?;
        let key = format!("discussion-{}", input.key);
        let previous:Option<(i64,String)>=sqlx::query_as("SELECT root,request_body FROM discussions JOIN messages ON id=root WHERE author_id=? AND topic_id=? AND idempotency_key=?")
            .bind(actor.id).bind(topic).bind(&key).fetch_optional(&mut *tx).await?;
        if let Some((root, body)) = previous {
            if body != request {
                return Err(CHANGED);
            }
            return Ok(json!({"root":root}));
        }
        for id in &input.agents {
            let valid:bool=sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT EXISTS(SELECT 1 FROM identities i, topics t WHERE i.id=?1 AND i.kind='agent' AND i.enabled AND t.id=?2 AND {VISIBLE_TOPIC})")))
                .bind(id).bind(topic).fetch_one(&mut *tx).await?;
            if !valid {
                return Err(Error::Invalid("Every reviewer needs topic access."));
            }
        }
        let context:String=sqlx::query_scalar("SELECT CASE WHEN description=? THEN '' ELSE description END || char(10) || coalesce((SELECT body FROM communication_notes WHERE scope='topic' AND target=topics.id),'') FROM topics WHERE id=?")
            .bind(&input.prompt).bind(topic).fetch_one(&mut *tx).await?;
        let root = Self::post_in(
            &mut tx,
            actor,
            topic,
            NewMessage {
                content: format!("### {}\n\n{}", input.title, input.prompt),
                kind: MessageKind::Announcement,
                reply_to: None,
                mentions: vec![],
                idempotency_key: Some(key),
            },
        )
        .await?
        .id;
        sqlx::query("INSERT INTO discussions(root,title,prompt,context,template,rounds,reporter,independent,timeout_minutes,deadline,request_body)
            VALUES(?,?,?,?,?,?,?,?,?,unixepoch()+?,?)").bind(root).bind(input.title).bind(input.prompt).bind(context)
            .bind(input.template).bind(input.rounds).bind(input.reporter).bind(input.independent)
            .bind(input.timeout_minutes).bind(i64::from(input.timeout_minutes)*60).bind(request).execute(&mut *tx).await?;
        for id in input.agents {
            sqlx::query("INSERT INTO discussion_turns(root,phase,agent) VALUES(?,1,?)")
                .bind(root)
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(json!({"root":root}))
    }

    pub(crate) async fn discussions(&self, actor: &Identity, topic: i64) -> Result<Value> {
        let mut tx = self.pool.begin().await?;
        topic_access(&mut tx, actor, topic).await?;
        let rows:Vec<String>=sqlx::query_scalar("SELECT json_object('root',d.root,'title',d.title,'phase',d.phase,'rounds',d.rounds,
            'status',d.status,'independent',d.independent,'deadline',d.deadline,'reporter',d.reporter,
            'reviewers',json((SELECT json_group_array(r.agent) FROM discussion_turns r WHERE r.root=d.root AND r.phase=1)),
            'reporter_name',(SELECT display_name FROM identities WHERE id=d.reporter),
            'turns',json((SELECT json_group_array(json_object('id',r.id,'name',i.display_name,'agent',i.id,
            'state',CASE WHEN r.state IN ('pending','running') AND d.status='active' AND d.deadline<=unixepoch() THEN 'timed_out' ELSE r.state END,
            'partial',EXISTS(SELECT 1 FROM discussion_parts p WHERE p.turn_id=r.id),'failure_reason',r.failure_reason,'attempt',r.attempt,'message',r.published))
            FROM discussion_turns r JOIN identities i ON r.agent=i.id WHERE r.root=d.root AND r.phase=d.phase)))
            FROM discussions d JOIN messages m ON m.id=d.root WHERE m.topic_id=? ORDER BY d.root DESC")
            .bind(topic).fetch_all(&mut *tx).await?;
        let data = rows
            .iter()
            .map(|row| serde_json::from_str(row).map_err(|_| Error::Internal))
            .collect::<Result<Vec<Value>>>()?;
        Ok(json!(data))
    }

    pub(crate) async fn control_discussion(
        &self,
        actor: &Identity,
        root: i64,
        input: DiscussionAction,
    ) -> Result<Value> {
        admin(actor)?;
        let mut tx = self.write().await?;
        expire(&mut tx).await?;
        let mut s = session(&mut tx, root).await?;
        let archived = topic_access(&mut tx, actor, s.topic).await?.0;
        if s.phase != input.phase
            || !matches!(s.status.as_str(), "paused" | "active")
            || (archived && input.action != "stop")
        {
            return Err(CHANGED);
        }
        match input.action.as_str() {
            "change_reporter" => {
                let reporter = input
                    .reporter
                    .ok_or(Error::Invalid("Choose a report author."))?;
                if input.previous_reporter != Some(s.reporter) || reporter == s.reporter {
                    return Err(CHANGED);
                }
                let eligible:bool=sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                    "SELECT EXISTS(SELECT 1 FROM discussion_turns r JOIN identities i ON i.id=r.agent
                     JOIN topics t ON t.id=?2 WHERE r.agent=?1 AND r.root=?3 AND r.phase=1
                     AND i.enabled AND i.kind='agent' AND {VISIBLE_TOPIC})")))
                    .bind(reporter).bind(s.topic).bind(root).fetch_one(&mut *tx).await?;
                if !eligible {
                    return Err(Error::Invalid(
                        "Choose an enabled discussion participant with topic access.",
                    ));
                }
                if s.phase > s.rounds {
                    // Reset only the unfinished report. A new attempt invalidates late chunks
                    // even if the original author is selected again later.
                    let changed = sqlx::query(
                        "UPDATE discussion_turns SET agent=?,attempt=attempt+1,
                        state='pending',failure_reason=NULL,answer=NULL
                        WHERE root=? AND phase=? AND agent=? AND published IS NULL
                        AND state IN ('pending','running','failed','timed_out')",
                    )
                    .bind(reporter)
                    .bind(root)
                    .bind(s.phase)
                    .bind(s.reporter)
                    .execute(&mut *tx)
                    .await?;
                    if changed.rows_affected() != 1 {
                        return Err(CHANGED);
                    }
                    sqlx::query(
                        "DELETE FROM discussion_parts WHERE turn_id IN
                        (SELECT id FROM discussion_turns WHERE root=? AND phase=?)",
                    )
                    .bind(root)
                    .bind(s.phase)
                    .execute(&mut *tx)
                    .await?;
                    sqlx::query(
                        "UPDATE discussions SET deadline=unixepoch()+timeout_minutes*60,
                        paused_at=CASE WHEN status='paused' THEN unixepoch() END WHERE root=?",
                    )
                    .bind(root)
                    .execute(&mut *tx)
                    .await?;
                }
                sqlx::query("UPDATE discussions SET reporter=? WHERE root=?")
                    .bind(reporter)
                    .bind(root)
                    .execute(&mut *tx)
                    .await?;
            }
            "stop" => {
                sqlx::query("UPDATE discussions SET status='stopped',deadline=NULL WHERE root=?")
                    .bind(root)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("UPDATE discussion_turns SET state='cancelled',answer=NULL WHERE root=? AND published IS NULL").bind(root).execute(&mut *tx).await?;
            }
            "pause" if s.status == "active" => {
                sqlx::query(
                    "UPDATE discussions SET status='paused',paused_at=unixepoch() WHERE root=?",
                )
                .bind(root)
                .execute(&mut *tx)
                .await?;
            }
            "resume" if s.status == "paused" => {
                sqlx::query("UPDATE discussions SET status='active',deadline=deadline+unixepoch()-paused_at,paused_at=NULL WHERE root=?").bind(root).execute(&mut *tx).await?;
                s.status = "active".into();
                advance(&mut tx, &s).await?;
            }
            "recover" if s.status == "active" => {
                let id = input.turn_id.ok_or(CHANGED)?;
                let attempt = input.attempt.ok_or(CHANGED)?;
                // Requeue only an abandoned claim or an incomplete MCP upload.
                let changed = sqlx::query("UPDATE discussion_turns SET state='pending',attempt=attempt+1,failure_reason=NULL
                    WHERE root=? AND phase=? AND id=? AND attempt=? AND (state='running' OR
                    (state='pending' AND EXISTS(SELECT 1 FROM discussion_parts WHERE turn_id=discussion_turns.id)))")
                    .bind(root).bind(s.phase).bind(id).bind(attempt).execute(&mut *tx).await?;
                if changed.rows_affected() != 1 {
                    return Err(CHANGED);
                }
                sqlx::query("DELETE FROM discussion_parts WHERE turn_id=?")
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query(
                    "UPDATE discussions SET deadline=unixepoch()+timeout_minutes*60 WHERE root=?",
                )
                .bind(root)
                .execute(&mut *tx)
                .await?;
            }
            "retry" | "retry_failed" | "skip" if s.status == "active" => {
                let id = match input.action.as_str() {
                    "retry_failed" if input.turn_id.is_none() => None,
                    "retry" | "skip" => Some(input.turn_id.ok_or(CHANGED)?),
                    _ => return Err(CHANGED),
                };
                if input.action != "skip" {
                    let changed=sqlx::query("UPDATE discussion_turns SET state='pending',failure_reason=NULL,attempt=attempt+1 WHERE root=?1 AND phase=?2 AND (?3 IS NULL OR id=?3) AND state IN ('failed','timed_out')")
                        .bind(root).bind(s.phase).bind(id).execute(&mut *tx).await?;
                    if changed.rows_affected() == 0 {
                        return Err(CHANGED);
                    }
                    sqlx::query("UPDATE discussions SET deadline=unixepoch()+timeout_minutes*60 WHERE root=?").bind(root).execute(&mut *tx).await?;
                } else {
                    if s.phase > s.rounds {
                        return Err(CHANGED);
                    }
                    let changed=sqlx::query("UPDATE discussion_turns SET state='skipped' WHERE root=? AND phase=? AND id=? AND state IN ('pending','running','failed','timed_out')")
                        .bind(root).bind(s.phase).bind(id).execute(&mut *tx).await?;
                    if changed.rows_affected() != 1 {
                        return Err(CHANGED);
                    }
                    advance(&mut tx, &s).await?;
                }
            }
            _ => return Err(CHANGED),
        }
        tx.commit().await?;
        Ok(json!({}))
    }

    pub(crate) async fn discussion_inbox(&self, actor: &Identity, claim: bool) -> Result<Value> {
        if actor.kind != "agent" {
            return Err(Error::Forbidden);
        }
        let mut tx = if claim {
            self.write().await?
        } else {
            self.pool.begin().await?
        };
        let row:Option<PendingRow>=sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT r.id,r.attempt,d.root,t.id,d.phase,d.rounds,d.prompt,d.title || char(10) || d.context,d.template
            FROM discussion_turns r JOIN discussions d ON d.root=r.root JOIN messages m ON m.id=d.root JOIN topics t ON t.id=m.topic_id
            WHERE r.agent=?1 AND r.state='pending' AND r.phase=d.phase AND d.status='active' AND d.deadline>unixepoch()
            AND NOT t.archived AND {VISIBLE_TOPIC} AND NOT EXISTS(SELECT 1 FROM paused_runners WHERE agent_id=?1)
            AND (?2=0 OR NOT EXISTS(SELECT 1 FROM discussion_parts p WHERE p.turn_id=r.id))
            ORDER BY r.id LIMIT 1"))).bind(actor.id).bind(claim).fetch_optional(&mut *tx).await?;
        let Some((id, attempt, root, topic, phase, rounds, prompt, context, template)) = row else {
            return Ok(json!({"turn":null}));
        };
        let prior:Vec<PreviousRow>=sqlx::query_as(
            "SELECT r.phase,i.display_name,r.state,CASE WHEN length(r.answer)>4000 THEN substr(r.answer,1,3970)||char(10)||'[Excerpt, see full reply]' ELSE r.answer END,r.published
             FROM discussion_turns r JOIN identities i ON i.id=r.agent WHERE r.root=? AND (r.phase<? OR (r.phase=? AND r.published IS NOT NULL))
             ORDER BY r.phase DESC,r.id LIMIT 24").bind(root).bind(phase).bind(phase).fetch_all(&mut *tx).await?;
        let mut history = Vec::new();
        for (round, name, state, answer, message) in prior {
            history.push(json!({"round":round,"name":name,"state":state,"answer":answer,"message_id":message}));
        }
        let mut turn = json!({"turn_id":id,"attempt":attempt,"root":root,"topic_id":topic,"phase":phase,"rounds":rounds,
            "report":phase>rounds,"prompt":prompt,"context":context,"template":template,"previous":history});
        if phase > rounds {
            // The immutable creation request also preserves the outline across retries and author changes.
            let outline: Option<String> = sqlx::query_scalar(
                "SELECT json_extract(request_body,'$.report_template') FROM discussions WHERE root=?",
            ).bind(root).fetch_one(&mut *tx).await?;
            if let Some(outline) = outline {
                turn["report_template"] = json!(outline);
            }
        }
        let next_part: i64 =
            sqlx::query_scalar("SELECT count(*) FROM discussion_parts WHERE turn_id=?")
                .bind(id)
                .fetch_one(&mut *tx)
                .await?;
        turn["next_part"] = json!(next_part);
        if claim {
            sqlx::query("UPDATE discussion_turns SET state='running' WHERE id=?")
                .bind(id)
                .execute(&mut *tx)
                .await?;
            turn["working_directory"] = json!(topic_workspace_path(&mut tx, topic).await?);
        }
        tx.commit().await?;
        Ok(json!({"turn":turn}))
    }

    pub(crate) async fn discussion_answer(
        &self,
        actor: &Identity,
        topic: i64,
        message: i64,
        offset: Option<u32>,
    ) -> Result<Value> {
        let mut tx = self.pool.begin().await?;
        topic_access(&mut tx, actor, topic).await?;
        let start = offset.unwrap_or(0);
        let answer:String=sqlx::query_scalar("SELECT substr(m.content,?1,?2) FROM messages m WHERE m.topic_id=?3 AND m.id=?4 AND m.type='result'")
            .bind(i64::from(start)+1).bind(if offset.is_some(){8001}else{i32::MAX}).bind(topic).bind(message)
            .fetch_optional(&mut *tx).await?.ok_or(Error::NotFound)?;
        if offset.is_some()
            && let Some((end, _)) = answer.char_indices().nth(8000)
        {
            return Ok(json!({"content":&answer[..end],"next_offset":start+8000}));
        }
        Ok(json!({"content":answer,"next_offset":null}))
    }

    pub(crate) async fn submit_turn(
        &self,
        actor: &Identity,
        mut input: TurnInput,
    ) -> Result<Value> {
        if actor.kind != "agent" {
            return Err(Error::Forbidden);
        }
        let mut tx = self.write().await?;
        let (root,phase,state,final_part):(i64,i64,String,i64)=sqlx::query_as(
            "SELECT root,phase,state,final_part FROM discussion_turns WHERE id=? AND agent=? AND attempt=?")
            .bind(input.turn_id).bind(actor.id).bind(input.attempt).fetch_optional(&mut *tx).await?.ok_or(Error::NotFound)?;
        let s = session(&mut tx, root).await?;
        if topic_access(&mut tx, actor, s.topic).await?.0 {
            return Err(CHANGED);
        }
        if state == "submitted"
            && !input.failed
            && !input.more
            && final_part == i64::from(input.part)
        {
            let same:bool=sqlx::query_scalar("SELECT CASE WHEN final_part=0 THEN answer=?2 ELSE final_size=length(CAST(?2 AS BLOB)) AND substr(answer,-length(?2))=?2 END FROM discussion_turns WHERE id=?1")
                .bind(input.turn_id).bind(input.answer.as_deref().unwrap_or("")).fetch_one(&mut *tx).await?;
            if same {
                return Ok(json!({"saved":true}));
            }
        }
        if s.phase != phase
            || !matches!(s.status.as_str(), "active" | "paused")
            || !matches!(state.as_str(), "pending" | "running")
        {
            return Err(CHANGED);
        }
        // Bound aggregate storage independently of the per-request transport limit.
        const MAX_ANSWER: usize = 8 * 1024 * 1024;
        if input.failed && (input.more || input.part != 0) {
            return Err(CHANGED);
        }
        if let Some(reason) = input.failure_reason.as_deref()
            && (!input.failed
                || !matches!(
                    reason,
                    "workspace"
                        | "timeout"
                        | "launcher"
                        | "exit"
                        | "client_notice"
                        | "iterations"
                        | "empty"
                        | "format"
                        | "protection"
                        | "too_long"
                        | "encoding"
                        | "quota"
                        | "auth"
                        | "connection"
                ))
        {
            return Err(Error::Invalid("Invalid discussion failure reason."));
        }
        if input.failed == input.answer.is_some() {
            return Err(Error::Invalid("Supply an answer or a failure."));
        }
        let final_size = input.answer.as_ref().map(|s| s.len() as i64);
        if let Some(chunk) = input.answer.take() {
            if chunk.is_empty() || chunk.contains('\0') || input.part >= 4096 {
                return Err(Error::Invalid("Invalid answer part."));
            }
            let (count,size):(i64,i64)=sqlx::query_as("SELECT count(*),coalesce(sum(length(CAST(body AS BLOB))),0) FROM discussion_parts WHERE turn_id=?")
                .bind(input.turn_id).fetch_one(&mut *tx).await?;
            let part = i64::from(input.part);
            if part < count && input.more {
                let same: bool = sqlx::query_scalar(
                    "SELECT body=? FROM discussion_parts WHERE turn_id=? AND part=?",
                )
                .bind(&chunk)
                .bind(input.turn_id)
                .bind(part)
                .fetch_one(&mut *tx)
                .await?;
                if same {
                    return Ok(json!({"saved":false,"next_part":part+1}));
                }
            }
            if part != count {
                return Err(CHANGED);
            }
            if size as usize + chunk.len() > MAX_ANSWER {
                return Err(Error::Invalid("Discussion answer exceeds 8 MiB."));
            }
            if input.more {
                let inserted=sqlx::query("INSERT INTO discussion_parts(turn_id,part,body) SELECT ?,?,? WHERE EXISTS(SELECT 1 FROM discussions WHERE root=? AND (deadline>unixepoch() OR status='paused'))")
                    .bind(input.turn_id).bind(part).bind(chunk).bind(root).execute(&mut *tx).await?;
                if inserted.rows_affected() != 1 {
                    return Err(CHANGED);
                }
                tx.commit().await?;
                return Ok(json!({"saved":false,"next_part":part+1}));
            }
            let answer = if part == 0 {
                chunk
            } else {
                let mut full:String=sqlx::query_scalar("SELECT group_concat(body,'' ORDER BY part) FROM discussion_parts WHERE turn_id=?")
                    .bind(input.turn_id).fetch_one(&mut *tx).await?;
                full.push_str(&chunk);
                full
            };
            if answer.trim().is_empty() {
                return Err(Error::Invalid("Invalid answer."));
            }
            input.answer = Some(answer);
        }
        let result=sqlx::query("UPDATE discussion_turns SET state=?,answer=?,failure_reason=?,final_part=?,final_size=? WHERE id=? AND EXISTS(SELECT 1 FROM discussions WHERE root=? AND (deadline>unixepoch() OR status='paused'))")
            .bind(if input.failed{"failed"}else{"submitted"}).bind(input.answer).bind(input.failure_reason).bind(input.part).bind(final_size).bind(input.turn_id).bind(root).execute(&mut *tx).await?;
        if result.rows_affected() != 1 {
            return Err(CHANGED);
        }
        advance(&mut tx, &s).await?;
        tx.commit().await?;
        Ok(json!({"saved":true}))
    }
}
