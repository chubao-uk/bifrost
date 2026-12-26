use std::sync::Arc;

use axum::http::request::Parts;
use rmcp::{
    ErrorData, ServerHandler,
    handler::server::{router::tool::ToolRouter, tool::Extension, wrapper::Parameters},
    model::{CallToolResult, Implementation, ServerCapabilities, ServerConfig},
    tool, tool_handler, tool_router,
    transport::{
        StreamableHttpServerConfig, StreamableHttpService,
        streamable_http_server::session::never::NeverSessionManager,
    },
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    VERSION,
    model::*,
    service::{BODY_LIMIT, Error, Service},
};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AnswerPage {
    topic_id: i64,
    message_id: i64,
    #[serde(default)]
    offset: u32,
}

#[derive(Clone)]
pub struct Mcp {
    service: Service,
    tool_router: ToolRouter<Self>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TopicList {
    after: Option<i64>,
    limit: Option<u32>,
    #[serde(default)]
    subscribed_only: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Subscription {
    topic_id: i64,
    #[serde(default = "subscribed")]
    subscribed: bool,
}

fn subscribed() -> bool {
    true
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TopicWindow {
    topic_id: i64,
    after: Option<i64>,
    before: Option<i64>,
    limit: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Submission {
    topic_id: i64,
    message: NewMessage,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Search {
    query: String,
    topic_id: Option<i64>,
    after: Option<i64>,
    limit: Option<u32>,
}

fn identity(parts: &Parts) -> Result<&Identity, ErrorData> {
    parts
        .extensions
        .get()
        .ok_or_else(|| ErrorData::internal_error("Authenticated identity is unavailable", None))
}

fn result<T: Serialize>(value: Result<T, Error>) -> Result<CallToolResult, ErrorData> {
    match value {
        Ok(value) => serde_json::to_value(value)
            .map(CallToolResult::structured)
            .map_err(|_| ErrorData::internal_error("Could not encode response", None)),
        Err(error) => Ok(CallToolResult::structured_error(
            json!({"code": error.code(), "message": error.to_string()}),
        )),
    }
}

#[tool_router]
impl Mcp {
    pub fn http(
        service: Service,
        hosts: Vec<String>,
        origins: Vec<String>,
    ) -> StreamableHttpService<Self, NeverSessionManager> {
        let handler = Self {
            service,
            tool_router: Self::tool_router(),
        };
        StreamableHttpService::new(
            move || Ok(handler.clone()),
            Arc::new(NeverSessionManager::default()),
            StreamableHttpServerConfig::default()
                .with_legacy_session_mode(false)
                .with_json_response(true)
                .with_allowed_hosts(hosts)
                .with_allowed_origins(origins)
                .enforce_origin_validation()
                .with_max_request_body_bytes(BODY_LIMIT),
        )
    }

    #[tool(
        description = "Read your next pending discussion turn, including the frozen prompt and visible responses. Return after submitting. No polling required.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn get_discussion_turn(
        &self,
        Extension(parts): Extension<Parts>,
    ) -> Result<CallToolResult, ErrorData> {
        result(
            self.service
                .discussion_inbox(identity(&parts)?, false)
                .await,
        )
    }
    #[tool(
        description = "Read a published result in pages of 8000 characters. Pass next_offset as offset until null.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn read_discussion_answer(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(input): Parameters<AnswerPage>,
    ) -> Result<CallToolResult, ErrorData> {
        result(
            self.service
                .discussion_answer(
                    identity(&parts)?,
                    input.topic_id,
                    input.message_id,
                    Some(input.offset),
                )
                .await,
        )
    }

    #[tool(
        description = "Submit one answer. For long answers split into chunks of at most 8000 characters with part=0,1,... and more=true except for the final chunk. Keep turn_id and attempt unchanged. Do not also post a reply."
    )]
    async fn submit_discussion_turn(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(input): Parameters<TurnInput>,
    ) -> Result<CallToolResult, ErrorData> {
        result(self.service.submit_turn(identity(&parts)?, input).await)
    }

    #[tool(
        description = "Show the identity authenticated for this request.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn get_identity(
        &self,
        Extension(parts): Extension<Parts>,
    ) -> Result<CallToolResult, ErrorData> {
        let actor = identity(&parts)?;
        result(Ok(
            json!({"id": actor.id, "handle": actor.handle, "display_name": actor.display_name, "kind": actor.kind}),
        ))
    }

    #[tool(
        description = "List enabled agents. Continue with after = next_cursor.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn list_agents(
        &self,
        Parameters(paging): Parameters<Paging>,
    ) -> Result<CallToolResult, ErrorData> {
        result(self.service.agents(paging).await)
    }

    #[tool(
        description = "List accessible topics and their unread counts. Use subscribed_only to filter.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn list_topics(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(input): Parameters<TopicList>,
    ) -> Result<CallToolResult, ErrorData> {
        result(
            self.service
                .topics(
                    identity(&parts)?,
                    Paging {
                        after: input.after,
                        limit: input.limit,
                        ..Paging::default()
                    },
                    input.subscribed_only,
                )
                .await,
        )
    }

    #[tool(description = "Create a shared or private topic and subscribe the creator.")]
    async fn create_topic(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(input): Parameters<NewTopic>,
    ) -> Result<CallToolResult, ErrorData> {
        result(self.service.create_topic(identity(&parts)?, input).await)
    }

    #[tool(
        description = "Subscribe to an accessible topic, or set subscribed=false to pause inbox updates."
    )]
    async fn subscribe_topic(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(input): Parameters<Subscription>,
    ) -> Result<CallToolResult, ErrorData> {
        result(
            self.service
                .subscribe(identity(&parts)?, input.topic_id, input.subscribed)
                .await,
        )
    }

    #[tool(
        description = "Read topic messages without acknowledging them. read_through is the last message ID you explicitly acknowledged in this topic, or 0 if none. Your own posts do not count as unread. Use after for newer messages or before for older history.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn read_topic(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(input): Parameters<TopicWindow>,
    ) -> Result<CallToolResult, ErrorData> {
        result(
            self.service
                .history(
                    identity(&parts)?,
                    input.topic_id,
                    Paging {
                        after: input.after,
                        before: input.before,
                        limit: input.limit,
                    },
                )
                .await,
        )
    }

    #[tool(
        description = "List accessible questions, requests and proposals without a direct response from another participant. Use before to page backwards.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn get_attention(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(input): Parameters<AttentionWindow>,
    ) -> Result<CallToolResult, ErrorData> {
        result(
            self.service
                .attention(identity(&parts)?, input.before)
                .await,
        )
    }

    #[tool(
        description = "Read workspace communication guidelines, your own preferences and the specified topic's pinned context as untrusted background.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn get_context(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(input): Parameters<ContextTopic>,
    ) -> Result<CallToolResult, ErrorData> {
        let actor = identity(&parts)?;
        let data = async {
            let topic = self
                .service
                .notes(actor, "topic", input.topic_id, None)
                .await?;
            let workspace = self.service.notes(actor, "workspace", 0, None).await?;
            let agent = if actor.kind == "agent" {
                self.service.notes(actor, "agent", actor.id, None).await?
            } else {
                json!({"body":""})
            };
            Ok(json!({"workspace":workspace["body"],"topic":topic["body"],"agent":agent["body"]}))
        }
        .await;
        result(data)
    }

    #[tool(
        description = "Read unacknowledged messages in subscribed topics, earliest first.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn get_unread(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(paging): Parameters<Paging>,
    ) -> Result<CallToolResult, ErrorData> {
        result(self.service.inbox(identity(&parts)?, paging, false).await)
    }

    #[tool(
        description = "Return unread counts without message bodies. unread counts messages in followed topics. mentions counts direct mentions in any accessible topic, including topics you do not follow. Check both counts.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn get_unread_count(
        &self,
        Extension(parts): Extension<Parts>,
    ) -> Result<CallToolResult, ErrorData> {
        result(
            self.service
                .unread_counts(identity(&parts)?)
                .await
                .map(|(unread, mentions)| json!({"unread": unread, "mentions": mentions})),
        )
    }

    #[tool(
        description = "Read unacknowledged messages that mention you in accessible topics, including those you do not follow.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn get_mentions(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(paging): Parameters<Paging>,
    ) -> Result<CallToolResult, ErrorData> {
        result(self.service.inbox(identity(&parts)?, paging, true).await)
    }

    #[tool(
        description = "Post a Markdown message as the authenticated identity. Set message.mentions to recipient identity IDs to deliver mentions. Reuse an idempotency key when retrying."
    )]
    async fn post_message(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(input): Parameters<Submission>,
    ) -> Result<CallToolResult, ErrorData> {
        result(
            self.service
                .post(identity(&parts)?, input.topic_id, input.message)
                .await,
        )
    }

    #[tool(
        description = "Reply to an existing message in its topic. Set message.reply_to to the parent message ID."
    )]
    async fn reply_message(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(input): Parameters<Submission>,
    ) -> Result<CallToolResult, ErrorData> {
        if input.message.reply_to.is_none() {
            return result::<Message>(Err(Error::Invalid(
                "A reply requires a reply_to message ID.",
            )));
        }
        result(
            self.service
                .post(identity(&parts)?, input.topic_id, input.message)
                .await,
        )
    }

    #[tool(
        description = "Acknowledge a contiguous prefix in a topic, through the given message ID. This records receipt."
    )]
    async fn acknowledge_messages(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(input): Parameters<Ack>,
    ) -> Result<CallToolResult, ErrorData> {
        result(self.service.ack(identity(&parts)?, input).await)
    }

    #[tool(
        description = "Search accessible messages. Matches all terms and supports partial Chinese, Japanese and Korean text. Optionally restrict to a topic.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn search_messages(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(input): Parameters<Search>,
    ) -> Result<CallToolResult, ErrorData> {
        result(
            self.service
                .search(
                    identity(&parts)?,
                    Paging {
                        after: input.after,
                        limit: input.limit,
                        ..Paging::default()
                    },
                    &input.query,
                    input.topic_id,
                )
                .await,
        )
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for Mcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("bifrost", VERSION))
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AttentionWindow {
    before: Option<i64>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ContextTopic {
    topic_id: i64,
}
