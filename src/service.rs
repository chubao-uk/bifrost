use std::{path::Path, sync::Arc, time::Duration};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};
use sqlx::{
    QueryBuilder, Sqlite, SqliteConnection, SqlitePool, Transaction,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions},
};
use tokio::sync::{Semaphore, watch};
use unicode_normalization::UnicodeNormalization;

use crate::model::*;

mod account;
mod collaboration;
mod discussion;
mod events;
mod moderation;
pub use account::SetupCode;

pub const BODY_LIMIT: usize = 64 * 1024;

#[derive(Debug)]
pub enum Error {
    Invalid(&'static str),
    Unauthorized,
    Forbidden,
    NotFound,
    Conflict(&'static str),
    RateLimited,
    Internal,
}

impl Error {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Invalid(_) => "invalid_request",
            Self::Unauthorized => "unauthorized",
            Self::Forbidden => "forbidden",
            Self::NotFound => "not_found",
            Self::Conflict(_) => "conflict",
            Self::RateLimited => "rate_limited",
            Self::Internal => "internal_error",
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Invalid(message) | Self::Conflict(message) => message,
            Self::Unauthorized => "A valid bearer credential is required.",
            Self::Forbidden => "Your identity does not have permission for this operation.",
            Self::NotFound => "The requested resource was not found.",
            Self::RateLimited => "Request limit exceeded. Retry shortly.",
            Self::Internal => "The operation could not be completed.",
        })
    }
}

impl std::error::Error for Error {}

impl From<sqlx::Error> for Error {
    fn from(error: sqlx::Error) -> Self {
        // Database error details can contain data. Keep the diagnostic independent of input.
        tracing::error!(database_code = ?error.as_database_error().and_then(|error| error.code()), "database operation failed");
        Self::Internal
    }
}

type Result<T> = std::result::Result<T, Error>;

// Dynamic query templates below interpolate only these compile-time SQL fragments.
const NOW: &str = "strftime('%Y-%m-%dT%H:%M:%fZ', 'now')";
const VISIBLE_TOPIC: &str = "(t.visibility = 'shared' OR EXISTS (SELECT 1 FROM topic_members tm WHERE tm.topic_id = t.id AND tm.identity_id = ?1))";
const MESSAGE_COLUMNS: &str = "m.id, m.topic_id, m.author_id, i.handle AS author_handle, i.display_name AS author_display_name, length(CAST(m.content AS BLOB))>16384 AS excerpt, CASE WHEN length(CAST(m.content AS BLOB))>16384 THEN substr(m.content,1,4000) ELSE m.content END AS content, m.type AS kind, m.reply_to, m.created_at, m.updated_at";
const TOPIC_COLUMNS: &str = "t.*, coalesce(s.subscribed, 0) AS subscribed,
    CASE WHEN s.subscribed THEN (SELECT count(*) FROM messages m
      WHERE m.topic_id = t.id AND m.id > coalesce(r.message_id, 0) AND m.author_id <> ?1)
    ELSE 0 END AS unread_count";
const TOPIC_RELATIONS: &str = "FROM topics t
    LEFT JOIN topic_members s ON s.topic_id = t.id AND s.identity_id = ?1
    LEFT JOIN read_cursors r ON r.topic_id = t.id AND r.identity_id = ?1";

#[derive(Clone)]
pub struct Service {
    pool: SqlitePool,
    page_limit: u32,
    password_workers: Arc<Semaphore>,
    mention_changes: watch::Sender<()>,
}

#[derive(sqlx::FromRow)]
struct Authenticated {
    #[sqlx(flatten)]
    identity: Identity,
    key_id: i64,
    refresh: bool,
}

struct SearchTerms<'a> {
    fts: String,
    substrings: Vec<&'a str>,
    topic: Option<i64>,
}

fn needs_substring_search(term: &str) -> bool {
    term.chars().any(|character| {
        matches!(character,
            '\u{3040}'..='\u{30ff}' | '\u{31f0}'..='\u{31ff}' |
            '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' |
            '\u{1100}'..='\u{11ff}' | '\u{3130}'..='\u{318f}' |
            '\u{ac00}'..='\u{d7ff}' | '\u{f900}'..='\u{faff}' |
            '\u{ff66}'..='\u{ff9f}' | '\u{20000}'..='\u{323af}'
        )
    })
}

fn field(value: &str, max: usize) -> bool {
    value.len() <= max && !value.contains('\0')
}

fn valid_handle(value: &str) -> bool {
    (1..=32).contains(&value.len())
        && value.as_bytes()[0].is_ascii_lowercase()
        && value
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_' || c == b'-')
}

fn generate_secret() -> Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| Error::Internal)?;
    Ok(format!("bf_{}", URL_SAFE_NO_PAD.encode(bytes)))
}

fn credential_digest(token: &str) -> Result<[u8; 32]> {
    if token.len() != 46 || !token.starts_with("bf_") {
        return Err(Error::Unauthorized);
    }
    Ok(Sha256::digest(token.as_bytes()).into())
}

#[derive(Clone, Copy)]
enum CredentialKind {
    AccessToken,
    BrowserSession,
}

async fn issue_key(
    db: &mut SqliteConnection,
    identity_id: i64,
    kind: CredentialKind,
) -> Result<Credential> {
    let token = generate_secret()?;
    let digest = Sha256::digest(token.as_bytes());
    let key_id = sqlx::query_scalar(
        "INSERT INTO api_keys (identity_id, digest, expires_at)
         VALUES (?, ?, CASE WHEN ? THEN strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '+12 hours') END)
         RETURNING id",
    )
    .bind(identity_id)
    .bind(&digest[..])
    .bind(matches!(kind, CredentialKind::BrowserSession))
    .fetch_one(db)
    .await?;
    Ok(Credential {
        identity_id,
        key_id,
        token,
    })
}

async fn revoke_keys(db: &mut SqliteConnection, identity_id: i64) -> Result<()> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE api_keys SET revoked_at = {NOW} WHERE identity_id = ? AND revoked_at IS NULL"
    )))
    .bind(identity_id)
    .execute(db)
    .await?;
    Ok(())
}

async fn insert_identity(
    db: &mut SqliteConnection,
    input: NewIdentity,
    admin: bool,
) -> Result<i64> {
    if input
        .handle
        .as_deref()
        .is_some_and(|handle| !valid_handle(handle))
        || input.display_name.trim().is_empty()
        || !field(&input.display_name, 120)
        || !field(&input.description, 2000)
        || input.avatar.as_deref().is_some_and(|s| !field(s, 24))
        || input.platform.as_deref().is_some_and(|s| !field(s, 120))
        || input.model.as_deref().is_some_and(|s| !field(s, 120))
        || input
            .capabilities
            .as_deref()
            .is_some_and(|s| !field(s, 1000))
    {
        return Err(Error::Invalid(
            "Invalid identity fields. Handles start with a lowercase letter and use up to 32 lowercase letters, digits, hyphens or underscores.",
        ));
    }
    let handle = match input.handle {
        Some(handle) => handle,
        None => {
            let mut bytes = [0u8; 12];
            getrandom::fill(&mut bytes).map_err(|_| Error::Internal)?;
            let suffix = URL_SAFE_NO_PAD.encode(bytes).to_ascii_lowercase();
            format!("{}-{suffix}", input.kind.as_str())
        }
    };
    sqlx::query_scalar("INSERT INTO identities (kind, handle, display_name, description, avatar, platform, model, capabilities, admin)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT(handle) DO NOTHING RETURNING id")
        .bind(input.kind.as_str()).bind(handle).bind(input.display_name.trim()).bind(input.description)
        .bind(input.avatar).bind(input.platform).bind(input.model).bind(input.capabilities).bind(admin)
        .fetch_optional(db).await?.ok_or(Error::Conflict("Handle is already registered."))
}

async fn topic_access(
    db: &mut SqliteConnection,
    actor: &Identity,
    topic: i64,
) -> Result<(bool, bool)> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT archived, coalesce((SELECT subscribed FROM topic_members
        WHERE topic_id = t.id AND identity_id = ?1), 0) FROM topics t WHERE t.id = ?2 AND {VISIBLE_TOPIC}")))
        .bind(actor.id).bind(topic).fetch_optional(db).await?.ok_or(Error::NotFound)
}

async fn topic_manager(db: &mut SqliteConnection, actor: &Identity, topic: i64) -> Result<()> {
    let owner: i64 = sqlx::query_scalar("SELECT creator_id FROM topics WHERE id = ?")
        .bind(topic)
        .fetch_optional(db)
        .await?
        .ok_or(Error::NotFound)?;
    if actor.admin || actor.id == owner {
        Ok(())
    } else {
        Err(Error::NotFound)
    }
}

fn admin(actor: &Identity) -> Result<()> {
    if actor.admin {
        Ok(())
    } else {
        Err(Error::Forbidden)
    }
}

impl Service {
    pub async fn open(database: &Path, page_limit: u32) -> anyhow::Result<Self> {
        let options = SqliteConnectOptions::new()
            .filename(database)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(5));
        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(options)
            .await?;
        sqlx::migrate!().run(&pool).await?;
        Ok(Self {
            pool,
            page_limit,
            password_workers: Arc::new(Semaphore::new(1)),
            mention_changes: watch::channel(()).0,
        })
    }

    pub async fn close(&self) {
        self.pool.close().await;
    }

    async fn write(&self) -> Result<Transaction<'static, Sqlite>> {
        // Acquire the writer before reading transaction state so a WAL snapshot
        // never has to upgrade from a reader while another writer is committing.
        Ok(self.pool.begin_with("BEGIN IMMEDIATE").await?)
    }

    pub async fn bootstrap(&self, handle: String, display_name: String) -> Result<Credential> {
        let mut tx = self.write().await?;
        let id = account::create_initial_admin(&mut tx, handle, display_name).await?;
        let key = issue_key(&mut tx, id, CredentialKind::AccessToken).await?;
        tx.commit().await?;
        Ok(key)
    }

    pub(crate) async fn authenticate(
        &self,
        token: &str,
        allow_sessions: bool,
    ) -> Result<(Identity, i64)> {
        let digest = credential_digest(token)?;
        let mut authenticated = self.find_identity(&digest[..], allow_sessions).await?;
        if authenticated.refresh {
            sqlx::query(sqlx::AssertSqlSafe(format!("UPDATE identities SET last_seen_at = {NOW} WHERE id = ?
                AND (last_seen_at IS NULL OR last_seen_at < strftime('%Y-%m-%dT%H:%M:%fZ','now','-60 seconds'))")))
                .bind(authenticated.identity.id).execute(&self.pool).await?;
            authenticated = self.find_identity(&digest[..], allow_sessions).await?;
        }
        Ok((authenticated.identity, authenticated.key_id))
    }

    pub(crate) async fn verify_agent_key(&self, id: i64, token: &str) -> Result<i64> {
        let authenticated = self
            .find_identity(&credential_digest(token)?, false)
            .await?;
        if authenticated.identity.id != id || authenticated.identity.kind != "agent" {
            return Err(Error::Forbidden);
        }
        Ok(authenticated.key_id)
    }

    async fn find_identity(&self, digest: &[u8], allow_sessions: bool) -> Result<Authenticated> {
        sqlx::query_as("SELECT i.*, k.id AS key_id,
            i.last_seen_at IS NULL OR i.last_seen_at < strftime('%Y-%m-%dT%H:%M:%fZ','now','-60 seconds') AS refresh
            FROM api_keys k JOIN identities i ON i.id = k.identity_id
            WHERE k.digest = ? AND k.revoked_at IS NULL AND i.enabled
              AND (k.expires_at IS NULL OR (? AND k.expires_at > strftime('%Y-%m-%dT%H:%M:%fZ','now')))")
            .bind(digest).bind(allow_sessions).fetch_optional(&self.pool).await?.ok_or(Error::Unauthorized)
    }

    pub async fn agents(&self, pagination: Paging) -> Result<Page<Identity>> {
        self.identities(false, pagination).await
    }

    pub async fn admin_identities(
        &self,
        actor: &Identity,
        pagination: Paging,
    ) -> Result<Page<Identity>> {
        admin(actor)?;
        self.identities(true, pagination).await
    }

    async fn identities(&self, all: bool, pagination: Paging) -> Result<Page<Identity>> {
        let (cursor, limit) = self.forward(pagination)?;
        let rows = sqlx::query_as(
            "SELECT * FROM identities WHERE id > ? AND removed_at IS NULL
            AND (? OR (kind = 'agent' AND enabled)) ORDER BY id LIMIT ?",
        )
        .bind(cursor)
        .bind(all)
        .bind(limit + 1)
        .fetch_all(&self.pool)
        .await?;
        Ok(page(rows, limit, |row: &Identity| row.id))
    }

    pub async fn create_identity(
        &self,
        actor: &Identity,
        input: NewIdentity,
    ) -> Result<Credential> {
        admin(actor)?;
        let mut tx = self.write().await?;
        let id = insert_identity(&mut tx, input, false).await?;
        let credential = issue_key(&mut tx, id, CredentialKind::AccessToken).await?;
        tx.commit().await?;
        Ok(credential)
    }

    pub async fn set_enabled(&self, actor: &Identity, id: i64, enabled: bool) -> Result<()> {
        admin(actor)?;
        let affected = sqlx::query(
            "UPDATE identities SET enabled = ? WHERE id = ? AND NOT admin AND removed_at IS NULL",
        )
        .bind(enabled)
        .bind(id)
        .execute(&self.pool)
        .await?
        .rows_affected();
        if affected == 0 {
            Err(Error::NotFound)
        } else {
            Ok(())
        }
    }

    pub async fn update_profile(
        &self,
        actor: &Identity,
        id: i64,
        display_name: &str,
        description: Option<&str>,
    ) -> Result<Identity> {
        admin(actor)?;
        let display_name = display_name.trim();
        if display_name.is_empty() {
            return Err(Error::Invalid("Enter a name."));
        }
        if !field(display_name, 120) {
            return Err(Error::Invalid("Choose a shorter, valid name."));
        }
        let description = description.map(str::trim);
        if description.is_some_and(|value| !field(value, 2000)) {
            return Err(Error::Invalid("Choose a shorter, valid description."));
        }
        let mut tx = self.write().await?;
        let previous = sqlx::query_scalar::<_, String>(
            "SELECT display_name FROM identities WHERE id = ? AND removed_at IS NULL",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        if display_name != previous {
            let names = sqlx::query_scalar::<_, String>(
                "SELECT display_name FROM identities WHERE id != ? AND removed_at IS NULL",
            )
            .bind(id)
            .fetch_all(&mut *tx)
            .await?;
            let name_key = |name: &str| {
                name.split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .nfc()
                    .collect::<String>()
                    .to_lowercase()
            };
            let candidate = name_key(display_name);
            if names.iter().any(|name| name_key(name) == candidate) {
                return Err(Error::Conflict(
                    "That name is already in use. Choose a different name for mentions.",
                ));
            }
        }
        let identity = sqlx::query_as(
            "UPDATE identities SET display_name = ?, description = coalesce(?, description)
             WHERE id = ? RETURNING *",
        )
        .bind(display_name)
        .bind(description)
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(identity)
    }

    pub async fn remove_profile(&self, actor: &Identity, id: i64) -> Result<bool> {
        admin(actor)?;
        let mut tx = self.write().await?;
        let is_agent = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "UPDATE identities SET enabled = FALSE, removed_at = coalesce(removed_at, {NOW})
             WHERE id = ? AND NOT admin RETURNING kind = 'agent'"
        )))
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        revoke_keys(&mut tx, id).await?;
        tx.commit().await?;
        Ok(is_agent)
    }

    pub async fn agent_was_removed(&self, id: i64) -> Result<bool> {
        Ok(sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM identities WHERE id = ? AND kind = 'agent' AND removed_at IS NOT NULL)")
            .bind(id).fetch_one(&self.pool).await?)
    }

    pub async fn keys(&self, actor: &Identity, id: i64) -> Result<Vec<KeyInfo>> {
        admin(actor)?;
        Ok(sqlx::query_as("SELECT k.id, k.created_at, k.revoked_at FROM api_keys k JOIN identities i ON i.id = k.identity_id
            WHERE i.id = ? AND i.removed_at IS NULL AND k.expires_at IS NULL ORDER BY k.id DESC LIMIT 100")
            .bind(id).fetch_all(&self.pool).await?)
    }

    pub async fn rotate(&self, actor: &Identity, id: i64) -> Result<Credential> {
        admin(actor)?;
        self.replace_keys(id, false).await
    }

    pub async fn recover_admin(&self) -> Result<Credential> {
        let id = sqlx::query_scalar("SELECT id FROM identities WHERE admin")
            .fetch_optional(&self.pool)
            .await?
            .ok_or(Error::NotFound)?;
        self.replace_keys(id, true).await
    }

    async fn replace_keys(&self, id: i64, allow_admin: bool) -> Result<Credential> {
        let mut tx = self.write().await?;
        if !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM identities WHERE id = ? AND removed_at IS NULL AND (? OR NOT admin))",
        )
        .bind(id)
        .bind(allow_admin)
        .fetch_one(&mut *tx)
        .await?
        {
            return Err(Error::NotFound);
        }
        revoke_keys(&mut tx, id).await?;
        if allow_admin {
            sqlx::query("DELETE FROM admin_passwords WHERE identity_id = ?")
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
        let credential = issue_key(&mut tx, id, CredentialKind::AccessToken).await?;
        tx.commit().await?;
        Ok(credential)
    }

    pub async fn revoke(&self, actor: &Identity, identity: i64, key: i64) -> Result<()> {
        admin(actor)?;
        let affected = sqlx::query(sqlx::AssertSqlSafe(format!("UPDATE api_keys SET revoked_at = coalesce(revoked_at, {NOW})
            WHERE identity_id = ? AND id = ? AND EXISTS (SELECT 1 FROM identities WHERE id = ? AND NOT admin AND removed_at IS NULL)")))
            .bind(identity).bind(key).bind(identity).execute(&self.pool).await?.rows_affected();
        if affected == 0 {
            Err(Error::NotFound)
        } else {
            Ok(())
        }
    }

    pub async fn create_topic(&self, actor: &Identity, input: NewTopic) -> Result<Topic> {
        self.create_topic_with_folder(actor, input, None).await
    }

    pub(crate) async fn create_topic_with_folder(
        &self,
        actor: &Identity,
        input: NewTopic,
        folder: Option<&str>,
    ) -> Result<Topic> {
        if folder.is_some() {
            admin(actor)?;
        }
        if input.title.trim().is_empty()
            || !field(&input.title, 160)
            || !field(&input.description, 2000)
        {
            return Err(Error::Invalid("Invalid topic title or description."));
        }
        let mut tx = self.write().await?;
        let id = Self::insert_topic(&mut tx, actor.id, &input).await?;
        if let Some(folder) = folder {
            sqlx::query("INSERT INTO topic_local_workspaces(topic_id,path) VALUES(?,?)")
                .bind(id)
                .bind(folder)
                .execute(&mut *tx)
                .await?;
        }
        let created = topic_row(&mut tx, actor.id, id).await?;
        tx.commit().await?;
        Ok(created)
    }

    async fn insert_topic(
        db: &mut SqliteConnection,
        creator: i64,
        input: &NewTopic,
    ) -> Result<i64> {
        let id = sqlx::query_scalar("INSERT INTO topics (id, title, description, creator_id, visibility) VALUES (max(coalesce((SELECT max(id) FROM topics),0),coalesce((SELECT max(id) FROM retired_topics),0))+1, ?, ?, ?, ?) RETURNING id")
            .bind(input.title.trim()).bind(&input.description).bind(creator).bind(input.visibility.as_str())
            .fetch_one(&mut *db).await?;
        sqlx::query(
            "INSERT INTO topic_members (topic_id, identity_id, subscribed) VALUES (?, ?, 1)",
        )
        .bind(id)
        .bind(creator)
        .execute(db)
        .await?;
        Ok(id)
    }

    pub async fn topics(
        &self,
        actor: &Identity,
        pagination: Paging,
        subscribed_only: bool,
    ) -> Result<Page<Topic>> {
        self.topics_for(actor.id, actor.id, pagination, subscribed_only)
            .await
    }

    async fn topics_for(
        &self,
        identity: i64,
        viewer: i64,
        pagination: Paging,
        subscribed_only: bool,
    ) -> Result<Page<Topic>> {
        let (cursor, limit) = self.forward(pagination)?;
        let rows = sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT {TOPIC_COLUMNS} {TOPIC_RELATIONS}
            WHERE {VISIBLE_TOPIC} AND t.id > ?2 AND (NOT ?3 OR s.subscribed)
              AND (?1 = ?5 OR t.visibility = 'shared'
                OR EXISTS (SELECT 1 FROM topic_members v WHERE v.topic_id = t.id AND v.identity_id = ?5))
            ORDER BY t.id LIMIT ?4")))
            .bind(identity).bind(cursor).bind(subscribed_only).bind(limit + 1).bind(viewer)
            .fetch_all(&self.pool).await?;
        Ok(page(rows, limit, |row: &Topic| row.id))
    }

    pub async fn get_agent(&self, actor: &Identity, id: i64) -> Result<Identity> {
        admin(actor)?;
        Self::agent_row(&mut *self.pool.acquire().await?, id).await
    }

    async fn agent_row(db: &mut SqliteConnection, id: i64) -> Result<Identity> {
        sqlx::query_as(
            "SELECT * FROM identities WHERE id = ? AND kind = 'agent' AND removed_at IS NULL",
        )
        .bind(id)
        .fetch_optional(db)
        .await?
        .ok_or(Error::NotFound)
    }

    pub async fn agent_topics(
        &self,
        actor: &Identity,
        id: i64,
        pagination: Paging,
    ) -> Result<Page<Topic>> {
        self.get_agent(actor, id).await?;
        self.topics_for(id, actor.id, pagination, false).await
    }

    pub async fn topic(&self, actor: &Identity, id: i64) -> Result<Topic> {
        topic_row(&mut *self.pool.acquire().await?, actor.id, id).await
    }

    pub(crate) async fn topic_workspace(
        &self,
        actor: &Identity,
        topic: i64,
    ) -> Result<Option<String>> {
        admin(actor)?;
        let mut tx = self.pool.begin().await?;
        topic_access(&mut tx, actor, topic).await?;
        let path = topic_workspace_path(&mut tx, topic).await?;
        tx.commit().await?;
        Ok(path)
    }

    pub(crate) async fn set_topic_workspace(
        &self,
        actor: &Identity,
        topic: i64,
        path: Option<&str>,
    ) -> Result<()> {
        admin(actor)?;
        let mut tx = self.write().await?;
        topic_access(&mut tx, actor, topic).await?;
        if let Some(path) = path {
            sqlx::query(
                "INSERT INTO topic_local_workspaces (topic_id, path) VALUES (?, ?)
                 ON CONFLICT(topic_id) DO UPDATE SET path = excluded.path",
            )
            .bind(topic)
            .bind(path)
            .execute(&mut *tx)
            .await?;
        } else {
            sqlx::query("DELETE FROM topic_local_workspaces WHERE topic_id = ?")
                .bind(topic)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn participants(
        &self,
        actor: &Identity,
        topic: i64,
        pagination: Paging,
    ) -> Result<Page<Participant>> {
        let (cursor, limit) = self.forward(pagination)?;
        let mut tx = self.pool.begin().await?;
        topic_access(&mut tx, actor, topic).await?;
        let rows = sqlx::query_as(
            "SELECT i.id, i.handle, i.display_name, i.kind, tm.subscribed
            FROM topic_members tm JOIN identities i ON i.id = tm.identity_id
            WHERE tm.topic_id = ? AND i.id > ? AND i.enabled ORDER BY i.id LIMIT ?",
        )
        .bind(topic)
        .bind(cursor)
        .bind(limit + 1)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(page(rows, limit, |row: &Participant| row.id))
    }

    pub async fn topic_invitees(
        &self,
        actor: &Identity,
        topic: i64,
        pagination: Paging,
    ) -> Result<Page<TopicInvitee>> {
        let (cursor, limit) = self.forward(pagination)?;
        let mut tx = self.pool.begin().await?;
        topic_access(&mut tx, actor, topic).await?;
        topic_manager(&mut tx, actor, topic).await?;
        let rows = sqlx::query_as(
            "SELECT i.id, i.display_name, i.kind
             FROM identities i
             WHERE i.id > ? AND i.enabled AND NOT EXISTS (
                SELECT 1 FROM topic_members tm WHERE tm.topic_id = ? AND tm.identity_id = i.id
             )
             ORDER BY i.id LIMIT ?",
        )
        .bind(cursor)
        .bind(topic)
        .bind(limit + 1)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(page(rows, limit, |row: &TopicInvitee| row.id))
    }

    pub async fn add_topic_members(
        &self,
        actor: &Identity,
        topic: i64,
        identities: &[i64],
    ) -> Result<()> {
        if identities.is_empty() || identities.len() > 50 || identities.iter().any(|id| *id <= 0) {
            return Err(Error::Invalid("Choose between 1 and 50 people or agents."));
        }
        let mut tx = self.write().await?;
        let (archived, _) = topic_access(&mut tx, actor, topic).await?;
        topic_manager(&mut tx, actor, topic).await?;
        if archived {
            return Err(Error::Conflict(
                "Reopen the topic before adding participants.",
            ));
        }
        for &identity in identities {
            insert_topic_member(&mut tx, topic, identity).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn subscribe(&self, actor: &Identity, id: i64, subscribed: bool) -> Result<Topic> {
        let mut tx = self.write().await?;
        let result = Self::set_subscription(&mut tx, actor, id, subscribed).await?;
        tx.commit().await?;
        Ok(result)
    }

    pub async fn set_agent_subscription(
        &self,
        actor: &Identity,
        identity: i64,
        topic: i64,
        subscribed: bool,
    ) -> Result<Topic> {
        admin(actor)?;
        let mut tx = self.write().await?;
        let agent = Self::agent_row(&mut tx, identity).await?;
        topic_access(&mut tx, actor, topic).await?;
        let result = Self::set_subscription(&mut tx, &agent, topic, subscribed).await?;
        tx.commit().await?;
        Ok(result)
    }

    async fn set_subscription(
        db: &mut SqliteConnection,
        identity: &Identity,
        topic: i64,
        subscribed: bool,
    ) -> Result<Topic> {
        topic_access(db, identity, topic).await?;
        sqlx::query(
            "INSERT INTO topic_members (topic_id, identity_id, subscribed) VALUES (?, ?, ?)
            ON CONFLICT(topic_id, identity_id) DO UPDATE SET subscribed = excluded.subscribed",
        )
        .bind(topic)
        .bind(identity.id)
        .bind(subscribed)
        .execute(&mut *db)
        .await?;
        topic_row(db, identity.id, topic).await
    }

    pub async fn set_topic_member(
        &self,
        actor: &Identity,
        topic: i64,
        identity: i64,
        access: bool,
    ) -> Result<()> {
        let mut tx = self.write().await?;
        topic_manager(&mut tx, actor, topic).await?;
        let (creator, visibility): (i64, String) =
            sqlx::query_as("SELECT creator_id, visibility FROM topics WHERE id = ?")
                .bind(topic)
                .fetch_one(&mut *tx)
                .await?;
        if visibility != "private" {
            return Err(Error::Invalid(
                "Membership controls apply to private topics.",
            ));
        }
        if !access && identity == creator {
            return Err(Error::Invalid("The topic creator retains access."));
        }
        if access {
            insert_topic_member(&mut tx, topic, identity).await?;
        } else {
            sqlx::query("DELETE FROM topic_members WHERE topic_id = ? AND identity_id = ?")
                .bind(topic)
                .bind(identity)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn archive(&self, actor: &Identity, id: i64, archived: bool) -> Result<()> {
        let mut tx = self.write().await?;
        topic_manager(&mut tx, actor, id).await?;
        sqlx::query("UPDATE topics SET archived = ? WHERE id = ?")
            .bind(archived)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn post(
        &self,
        actor: &Identity,
        topic: i64,
        mut input: NewMessage,
    ) -> Result<Message> {
        if input.content.trim().is_empty()
            || !field(&input.content, 16_384)
            || input.mentions.len() > 32
            || input
                .idempotency_key
                .as_deref()
                .is_some_and(|s| s.is_empty() || !field(s, 128))
            || input.reply_to.is_some_and(|id| id <= 0)
            || input.mentions.iter().any(|id| *id <= 0)
        {
            return Err(Error::Invalid(
                "Invalid message content, reply, mentions, or idempotency key.",
            ));
        }
        input.mentions.sort_unstable();
        input.mentions.dedup();
        let mut tx = self.write().await?;
        let automated_parent = input
            .reply_to
            .filter(|id| input.idempotency_key.as_deref() == Some(&format!("runner-reply-{id}")));
        let message = Self::post_in(&mut tx, actor, topic, input).await?;
        // Persist the receipt with the reply, even if the launcher loses the HTTP response.
        if let Some(parent) = automated_parent {
            sqlx::query("UPDATE agent_runs SET status='replied',reply_id=?,finished_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
                WHERE agent_id=? AND message_id=? AND status='running'")
                .bind(message.id).bind(actor.id).bind(parent).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        if !message.mentions.is_empty() {
            self.mention_changes.send_replace(());
        }
        Ok(message)
    }

    pub async fn send_connection_test(
        &self,
        actor: &Identity,
        id: i64,
        retry_key: &str,
    ) -> Result<Message> {
        admin(actor)?;
        if retry_key.len() != 32 || !retry_key.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(Error::Invalid("Invalid connection test key."));
        }
        let mut tx = self.write().await?;
        let agent = Self::agent_row(&mut tx, id).await?;
        if !agent.enabled {
            return Err(Error::Conflict("Enable this agent before sending a test."));
        }
        let key = format!("connection-test:{id}:{retry_key}");
        let existing = sqlx::query_scalar::<_, i64>(
            "SELECT topic_id FROM messages WHERE author_id = ? AND idempotency_key = ?",
        )
        .bind(actor.id)
        .bind(&key)
        .fetch_optional(&mut *tx)
        .await?;
        let topic = match existing {
            Some(topic) => topic,
            None => {
                let topic = Self::insert_topic(
                    &mut tx,
                    actor.id,
                    &NewTopic {
                        title: format!("Connection test for {}", agent.display_name),
                        description: String::new(),
                        visibility: Visibility::Private,
                    },
                )
                .await?;
                sqlx::query(
                    "INSERT INTO topic_members (topic_id, identity_id, subscribed) VALUES (?, ?, 0)",
                )
                .bind(topic)
                .bind(id)
                .execute(&mut *tx)
                .await?;
                topic
            }
        };
        let message = Self::post_in(&mut tx, actor, topic, NewMessage {
            content: "Bifröst connection test. If you received this mention, reply in this thread to confirm your connection.".into(),
            kind: MessageKind::Message,
            mentions: vec![id],
            reply_to: None,
            idempotency_key: Some(key),
        }).await?;
        tx.commit().await?;
        self.mention_changes.send_replace(());
        Ok(message)
    }

    pub(crate) async fn wait_for_mention(
        &self,
        actor: &Identity,
        key: i64,
        topic: Option<i64>,
        author: Option<i64>,
        after: Option<i64>,
        include_read: bool,
    ) -> Result<MentionWake> {
        if actor.kind != "agent" {
            return Err(Error::Forbidden);
        }
        if topic.is_some_and(|id| id <= 0)
            || author.is_some_and(|id| id <= 0 || id == actor.id)
            || after.is_some_and(|value| value < 0)
        {
            return Err(Error::Invalid("Invalid mention watcher scope or cursor."));
        }
        let mut changes = self.mention_changes.subscribe();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            let mut tx = self.pool.begin().await?;
            let active: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM api_keys k JOIN identities i ON i.id = k.identity_id
                 WHERE k.id = ? AND i.id = ? AND i.enabled AND k.revoked_at IS NULL AND k.expires_at IS NULL)",
            )
            .bind(key)
            .bind(actor.id)
            .fetch_one(&mut *tx)
            .await?;
            if !active {
                return Err(Error::Unauthorized);
            }
            if let Some(topic) = topic {
                topic_access(&mut tx, actor, topic).await?;
            }
            let order = if after.is_some() { "ASC" } else { "DESC" };
            let next: Option<(i64, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "SELECT m.id, m.topic_id FROM messages m
                 JOIN message_mentions mm ON mm.message_id = m.id
                 JOIN topics t ON t.id = m.topic_id
                 LEFT JOIN read_cursors r ON r.topic_id = m.topic_id AND r.identity_id = ?1
                 WHERE mm.identity_id = ?1 AND m.author_id != ?1 AND {VISIBLE_TOPIC}
                   AND (?2 IS NULL OR m.topic_id = ?2) AND (?3 IS NULL OR m.author_id = ?3)
                   AND (?4 IS NULL OR (NOT EXISTS(SELECT 1 FROM paused_runners WHERE agent_id=?1)
                   AND ((m.id > ?4 AND (?5 OR m.id > coalesce(r.message_id, 0)))
                   OR EXISTS(SELECT 1 FROM agent_runs ar WHERE ar.agent_id=?1 AND ar.message_id=m.id AND ar.status='queued'))))
                 ORDER BY m.id {order} LIMIT 1"
            )))
            .bind(actor.id)
            .bind(topic)
            .bind(author)
            .bind(after)
            .bind(include_read)
            .fetch_optional(&mut *tx)
            .await?;
            if let (Some(_), Some((id, topic))) = (after, next) {
                let thread_root_id = sqlx::query_scalar(
                    "WITH RECURSIVE ancestors(id, reply_to) AS (
                        SELECT id, reply_to FROM messages WHERE id = ?1 AND topic_id = ?2
                        UNION ALL
                        SELECT m.id, m.reply_to FROM messages m JOIN ancestors a ON m.id = a.reply_to
                        WHERE m.topic_id = ?2
                     )
                     SELECT id FROM ancestors WHERE reply_to IS NULL",
                )
                .bind(id)
                .bind(topic)
                .fetch_one(&mut *tx)
                .await?;
                let working_directory = topic_workspace_path(&mut tx, topic).await?;
                tx.commit().await?;
                return Ok(MentionWake {
                    cursor: id.max(after.unwrap_or_default()),
                    message_id: Some(id),
                    topic_id: Some(topic),
                    thread_root_id: Some(thread_root_id),
                    working_directory,
                });
            }
            tx.commit().await?;
            let Some(after) = after else {
                return Ok(MentionWake {
                    cursor: next.map_or(0, |(id, _)| id),
                    message_id: None,
                    topic_id: None,
                    thread_root_id: None,
                    working_directory: None,
                });
            };
            if tokio::time::timeout_at(deadline, changes.changed())
                .await
                .is_err()
            {
                return Ok(MentionWake {
                    cursor: after,
                    message_id: None,
                    topic_id: None,
                    thread_root_id: None,
                    working_directory: None,
                });
            }
        }
    }

    async fn post_in(
        db: &mut SqliteConnection,
        actor: &Identity,
        topic: i64,
        input: NewMessage,
    ) -> Result<Message> {
        let (archived, _) = topic_access(db, actor, topic).await?;
        if let Some(key) = &input.idempotency_key {
            let deleted: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM retired_submissions WHERE author_id=? AND key=?)",
            )
            .bind(actor.id)
            .bind(key)
            .fetch_one(&mut *db)
            .await?;
            if deleted {
                return Err(Error::Conflict("This submission was deleted."));
            }
            let existing = sqlx::query_as::<_, Message>(sqlx::AssertSqlSafe(format!("SELECT {MESSAGE_COLUMNS}
                FROM messages m JOIN identities i ON i.id = m.author_id WHERE m.author_id = ? AND m.idempotency_key = ?")))
                .bind(actor.id).bind(key).fetch_optional(&mut *db).await?;
            if let Some(mut message) = existing {
                if message.topic_id != topic
                    || message.content != input.content
                    || message.kind != input.kind.as_str()
                    || message.reply_to != input.reply_to
                {
                    return Err(Error::Conflict(
                        "Idempotency key was already used for a different submission.",
                    ));
                }
                add_mentions(db, std::slice::from_mut(&mut message)).await?;
                if message.mentions != input.mentions {
                    return Err(Error::Conflict(
                        "Idempotency key was already used for a different submission.",
                    ));
                }
                return Ok(message);
            }
        }
        if archived {
            return Err(Error::Conflict("Topic is archived."));
        }
        moderation::check_content(db, &input).await?;
        if let Some(parent) = input.reply_to {
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM messages WHERE topic_id = ? AND id = ?)",
            )
            .bind(topic)
            .bind(parent)
            .fetch_one(&mut *db)
            .await?;
            if !exists {
                return Err(Error::Invalid("Reply target must exist in this topic."));
            }
        }
        sqlx::query(
            "INSERT INTO topic_members (topic_id, identity_id, subscribed) VALUES (?, ?, 0)
            ON CONFLICT(topic_id, identity_id) DO NOTHING",
        )
        .bind(topic)
        .bind(actor.id)
        .execute(&mut *db)
        .await?;
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO messages (topic_id, author_id, content, type, reply_to, idempotency_key)
            VALUES (?, ?, ?, ?, ?, ?) RETURNING id",
        )
        .bind(topic)
        .bind(actor.id)
        .bind(input.content)
        .bind(input.kind.as_str())
        .bind(input.reply_to)
        .bind(input.idempotency_key)
        .fetch_one(&mut *db)
        .await?;
        for identity in &input.mentions {
            let valid: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT EXISTS (SELECT 1 FROM topics t, identities i
                WHERE i.id = ?1 AND i.enabled AND t.id = ?2 AND {VISIBLE_TOPIC})"
            )))
            .bind(identity)
            .bind(topic)
            .fetch_one(&mut *db)
            .await?;
            if !valid {
                return Err(Error::Invalid(
                    "A mentioned identity cannot access this topic.",
                ));
            }
            sqlx::query("INSERT INTO message_mentions (message_id, identity_id) VALUES (?, ?)")
                .bind(id)
                .bind(identity)
                .execute(&mut *db)
                .await?;
        }
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE topics SET last_activity_at = {NOW} WHERE id = ?"
        )))
        .bind(topic)
        .execute(&mut *db)
        .await?;
        let mut message: Message = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {MESSAGE_COLUMNS}
            FROM messages m JOIN identities i ON i.id = m.author_id WHERE m.id = ?"
        )))
        .bind(id)
        .fetch_one(&mut *db)
        .await?;
        message.mentions = input.mentions;
        Ok(message)
    }

    pub async fn history(&self, actor: &Identity, topic: i64, paging: Paging) -> Result<History> {
        let limit = self.limit(paging)?;
        let mut tx = self.pool.begin().await?;
        topic_access(&mut tx, actor, topic).await?;
        let read_through = sqlx::query_scalar(
            "SELECT message_id FROM read_cursors WHERE identity_id = ? AND topic_id = ?",
        )
        .bind(actor.id)
        .bind(topic)
        .fetch_optional(&mut *tx)
        .await?
        .unwrap_or(0);
        let mut query = QueryBuilder::new(format!(
            "SELECT {MESSAGE_COLUMNS} FROM messages m
            JOIN identities i ON i.id = m.author_id WHERE m.topic_id = "
        ));
        query.push_bind(topic);
        message_window(&mut query, paging, true);
        query.push(" LIMIT ").push_bind(limit + 1);
        let rows = query.build_query_as().fetch_all(&mut *tx).await?;
        let mut result = page(rows, limit, |row: &Message| row.id);
        add_mentions(&mut tx, &mut result.items).await?;
        if paging.after.is_none() {
            result.items.reverse();
        }
        tx.commit().await?;
        Ok(History {
            items: result.items,
            next_cursor: result.next_cursor,
            read_through,
        })
    }

    pub async fn inbox(
        &self,
        actor: &Identity,
        paging: Paging,
        mentions: bool,
    ) -> Result<Page<Message>> {
        self.message_feed(actor, paging, mentions, None).await
    }

    pub async fn search(
        &self,
        actor: &Identity,
        paging: Paging,
        text: &str,
        topic: Option<i64>,
    ) -> Result<Page<Message>> {
        if !field(text, 256) || text.trim().is_empty() {
            return Err(Error::Invalid("Search text must contain 1 to 256 bytes."));
        }
        let (substrings, words): (Vec<_>, Vec<_>) = text
            .split_whitespace()
            .partition(|term| needs_substring_search(term));
        let fts = words
            .into_iter()
            .map(|term| format!("\"{}\"", term.replace('"', "\"\"")))
            .collect::<Vec<_>>()
            .join(" AND ");
        self.message_feed(
            actor,
            paging,
            false,
            Some(SearchTerms {
                fts,
                substrings,
                topic,
            }),
        )
        .await
    }

    async fn message_feed(
        &self,
        actor: &Identity,
        paging: Paging,
        mentions: bool,
        search: Option<SearchTerms<'_>>,
    ) -> Result<Page<Message>> {
        let limit = self.limit(paging)?;
        let mut tx = self.pool.begin().await?;
        let mut query = QueryBuilder::new(format!(
            "SELECT {MESSAGE_COLUMNS} FROM messages m
            JOIN identities i ON i.id = m.author_id JOIN topics t ON t.id = m.topic_id"
        ));
        match search {
            Some(SearchTerms {
                fts,
                substrings,
                topic,
            }) => {
                if let Some(topic) = topic {
                    topic_access(&mut tx, actor, topic).await?;
                }
                if !fts.is_empty() {
                    query.push(" JOIN message_search ON message_search.rowid = m.id");
                }
                query
                    .push(
                        " WHERE (t.visibility = 'shared' OR EXISTS (SELECT 1 FROM topic_members tm
                    WHERE tm.topic_id = t.id AND tm.identity_id = ",
                    )
                    .push_bind(actor.id)
                    .push("))");
                if !fts.is_empty() {
                    query.push(" AND message_search MATCH ").push_bind(fts);
                }
                for term in substrings {
                    query
                        .push(" AND instr(lower(m.content), lower(")
                        .push_bind(term)
                        .push(")) > 0");
                }
                if let Some(topic) = topic {
                    query.push(" AND t.id = ").push_bind(topic);
                }
            }
            None => {
                query
                    .push(
                        " LEFT JOIN read_cursors r ON r.topic_id = m.topic_id AND r.identity_id = ",
                    )
                    .push_bind(actor.id)
                    .push(" WHERE m.id > coalesce(r.message_id, 0) AND m.author_id <> ")
                    .push_bind(actor.id);
                if mentions {
                    query.push(" AND EXISTS (SELECT 1 FROM message_mentions mm WHERE mm.message_id = m.id AND mm.identity_id = ")
                        .push_bind(actor.id).push(") AND (t.visibility = 'shared' OR EXISTS (SELECT 1 FROM topic_members tm
                        WHERE tm.topic_id = t.id AND tm.identity_id = ").push_bind(actor.id).push("))");
                } else {
                    query.push(" AND EXISTS (SELECT 1 FROM topic_members tm WHERE tm.topic_id = t.id AND tm.subscribed AND tm.identity_id = ")
                        .push_bind(actor.id).push(")");
                }
            }
        }
        message_window(&mut query, paging, false);
        query.push(" LIMIT ").push_bind(limit + 1);
        let rows = query.build_query_as().fetch_all(&mut *tx).await?;
        let mut result = page(rows, limit, |row: &Message| row.id);
        add_mentions(&mut tx, &mut result.items).await?;
        tx.commit().await?;
        Ok(result)
    }

    pub async fn unread_counts(&self, actor: &Identity) -> Result<(i64, i64)> {
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT
            (SELECT count(*) FROM topic_members tm
            JOIN messages m ON m.topic_id = tm.topic_id
            LEFT JOIN read_cursors r ON r.topic_id = tm.topic_id AND r.identity_id = tm.identity_id
            WHERE tm.identity_id = ?1 AND tm.subscribed AND m.author_id <> ?1 AND m.id > coalesce(r.message_id, 0)),
            (SELECT count(*) FROM message_mentions mm JOIN messages m ON m.id = mm.message_id
            JOIN topics t ON t.id = m.topic_id LEFT JOIN read_cursors r ON r.topic_id = t.id AND r.identity_id = ?1
            WHERE mm.identity_id = ?1 AND m.author_id <> ?1 AND m.id > coalesce(r.message_id, 0) AND {VISIBLE_TOPIC})")))
            .bind(actor.id).fetch_one(&self.pool).await?)
    }

    pub async fn ack(&self, actor: &Identity, input: Ack) -> Result<ReadPosition> {
        let mut tx = self.write().await?;
        topic_access(&mut tx, actor, input.topic_id).await?;
        let cursor = sqlx::query_scalar("INSERT INTO read_cursors (topic_id, identity_id, message_id)
            SELECT topic_id, ?, id FROM messages WHERE topic_id = ? AND id = ?
            ON CONFLICT(topic_id, identity_id) DO UPDATE SET message_id = max(read_cursors.message_id, excluded.message_id)
            RETURNING message_id")
            .bind(actor.id).bind(input.topic_id).bind(input.through)
            .fetch_optional(&mut *tx).await?.ok_or(Error::Invalid("Acknowledgement must reference a message in this topic."))?;
        tx.commit().await?;
        Ok(ReadPosition {
            topic_id: input.topic_id,
            read_through: cursor,
        })
    }

    fn limit(&self, paging: Paging) -> Result<i64> {
        if paging.limit == Some(0)
            || paging.after.is_some_and(|x| x < 0)
            || paging.before.is_some_and(|x| x <= 0)
            || (paging.after.is_some() && paging.before.is_some())
        {
            return Err(Error::Invalid("Invalid cursor or page limit."));
        }
        Ok(i64::from(
            paging.limit.unwrap_or(self.page_limit).min(self.page_limit),
        ))
    }

    fn forward(&self, paging: Paging) -> Result<(i64, i64)> {
        if paging.before.is_some() {
            return Err(Error::Invalid("This list accepts an after cursor."));
        }
        Ok((paging.after.unwrap_or(0), self.limit(paging)?))
    }
}

async fn topic_workspace_path(db: &mut SqliteConnection, topic: i64) -> Result<Option<String>> {
    Ok(
        sqlx::query_scalar("SELECT path FROM topic_local_workspaces WHERE topic_id = ?")
            .bind(topic)
            .fetch_optional(db)
            .await?,
    )
}

async fn insert_topic_member(db: &mut SqliteConnection, topic: i64, identity: i64) -> Result<()> {
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM identities WHERE id = ? AND enabled)")
            .bind(identity)
            .fetch_one(&mut *db)
            .await?;
    if !exists {
        return Err(Error::NotFound);
    }
    sqlx::query(
        "INSERT INTO topic_members (topic_id, identity_id, subscribed) VALUES (?, ?, 0)
         ON CONFLICT(topic_id, identity_id) DO NOTHING",
    )
    .bind(topic)
    .bind(identity)
    .execute(db)
    .await?;
    Ok(())
}

fn message_window(query: &mut QueryBuilder<Sqlite>, paging: Paging, newest_default: bool) {
    if let Some(after) = paging.after {
        query.push(" AND m.id > ").push_bind(after);
    }
    if let Some(before) = paging.before {
        query.push(" AND m.id < ").push_bind(before);
    }
    query.push(
        if paging.before.is_some() || (newest_default && paging.after.is_none()) {
            " ORDER BY m.id DESC"
        } else {
            " ORDER BY m.id ASC"
        },
    );
}

fn page<T>(mut rows: Vec<T>, limit: i64, id: impl Fn(&T) -> i64) -> Page<T> {
    let next_cursor = if rows.len() > limit as usize {
        rows.pop();
        rows.last().map(id)
    } else {
        None
    };
    Page {
        items: rows,
        next_cursor,
    }
}

async fn topic_row(db: &mut SqliteConnection, actor: i64, topic: i64) -> Result<Topic> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {TOPIC_COLUMNS} {TOPIC_RELATIONS} WHERE t.id = ?2 AND {VISIBLE_TOPIC}"
    )))
    .bind(actor)
    .bind(topic)
    .fetch_optional(db)
    .await?
    .ok_or(Error::NotFound)
}

async fn add_mentions(db: &mut SqliteConnection, messages: &mut [Message]) -> Result<()> {
    if messages.is_empty() {
        return Ok(());
    }
    let mut query = QueryBuilder::new(
        "SELECT message_id, identity_id FROM message_mentions WHERE message_id IN (",
    );
    let mut values = query.separated(", ");
    for message in messages.iter() {
        values.push_bind(message.id);
    }
    query.push(") ORDER BY identity_id");
    let rows: Vec<(i64, i64)> = query.build_query_as().fetch_all(db).await?;
    for (message_id, identity_id) in rows {
        if let Some(message) = messages.iter_mut().find(|message| message.id == message_id) {
            message.mentions.push(identity_id);
        }
    }
    Ok(())
}
