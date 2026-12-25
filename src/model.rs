use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

#[derive(Clone, Debug, Serialize, FromRow)]
pub struct Identity {
    pub id: i64,
    pub kind: String,
    pub handle: String,
    pub display_name: String,
    pub description: String,
    pub avatar: Option<String>,
    pub platform: Option<String>,
    pub model: Option<String>,
    pub capabilities: Option<String>,
    pub admin: bool,
    pub enabled: bool,
    pub created_at: String,
    pub last_seen_at: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Human,
    #[default]
    Agent,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Human => "human",
            Self::Agent => "agent",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewIdentity {
    #[serde(default)]
    pub kind: Kind,
    pub handle: Option<String>,
    pub display_name: String,
    #[serde(default)]
    pub description: String,
    pub avatar: Option<String>,
    pub platform: Option<String>,
    pub model: Option<String>,
    pub capabilities: Option<String>,
}

#[derive(Serialize)]
pub struct Credential {
    pub identity_id: i64,
    pub key_id: i64,
    pub token: String,
}

#[derive(Serialize, FromRow)]
pub struct KeyInfo {
    pub id: i64,
    pub created_at: String,
    pub revoked_at: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NewTopic {
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub visibility: Visibility,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Visibility {
    #[default]
    Shared,
    Private,
}

impl Visibility {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Shared => "shared",
            Self::Private => "private",
        }
    }
}

#[derive(Serialize, FromRow)]
pub struct Topic {
    pub id: i64,
    pub title: String,
    pub description: String,
    pub creator_id: i64,
    pub visibility: String,
    pub archived: bool,
    pub created_at: String,
    pub last_activity_at: String,
    pub subscribed: bool,
    pub unread_count: i64,
}

#[derive(Serialize, FromRow)]
pub struct Participant {
    pub id: i64,
    pub handle: String,
    pub display_name: String,
    pub kind: String,
    pub subscribed: bool,
}

#[derive(Serialize, FromRow)]
pub struct TopicInvitee {
    pub id: i64,
    pub display_name: String,
    pub kind: String,
}

#[derive(Serialize, FromRow)]
pub struct Message {
    pub id: i64,
    pub topic_id: i64,
    pub author_id: i64,
    pub author_handle: String,
    pub author_display_name: String,
    pub content: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[sqlx(skip)]
    pub mentions: Vec<i64>,
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum MessageKind {
    #[default]
    Message,
    Update,
    Question,
    Request,
    Proposal,
    Result,
    Announcement,
}

impl MessageKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Message => "message",
            Self::Update => "update",
            Self::Question => "question",
            Self::Request => "request",
            Self::Proposal => "proposal",
            Self::Result => "result",
            Self::Announcement => "announcement",
        }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NewMessage {
    pub content: String,
    #[serde(rename = "type", default)]
    pub kind: MessageKind,
    pub reply_to: Option<i64>,
    #[serde(default)]
    pub mentions: Vec<i64>,
    pub idempotency_key: Option<String>,
}

#[derive(Clone, Copy, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Paging {
    pub after: Option<i64>,
    pub before: Option<i64>,
    pub limit: Option<u32>,
}

#[derive(Serialize)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub next_cursor: Option<i64>,
}

#[derive(Serialize)]
pub struct History {
    pub items: Vec<Message>,
    pub next_cursor: Option<i64>,
    pub read_through: i64,
}

#[derive(Serialize)]
pub struct MentionWake {
    pub cursor: i64,
    pub message_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub topic_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_root_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub working_directory: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Ack {
    pub topic_id: i64,
    pub through: i64,
}

#[derive(Serialize)]
pub struct ReadPosition {
    pub topic_id: i64,
    pub read_through: i64,
}
