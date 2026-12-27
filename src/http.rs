use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{
    Json, Router,
    extract::{
        ConnectInfo, DefaultBodyLimit, Extension, FromRequest, FromRequestParts, Path, Query,
        Request, State,
        rejection::{JsonRejection, PathRejection, QueryRejection},
    },
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use rust_embed::RustEmbed;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::json;
use tokio::sync::Semaphore;

use crate::{
    VERSION,
    cli_setup::{CliSetup, Client, Connection},
    config::Config,
    mcp::Mcp,
    model::*,
    service::{BODY_LIMIT, Error, Service, SetupCode},
};

#[derive(RustEmbed)]
#[folder = "web/dist"]
#[allow_missing = true]
struct Assets;

#[derive(Clone)]
struct App {
    db: Service,
    config: Config,
    hosts: Vec<String>,
    origins: Vec<String>,
    limits: Arc<Mutex<Limits>>,
    mention_waiters: Arc<Semaphore>,
    runner_polls: Arc<Mutex<HashMap<(i64, PollKind), Instant>>>,
    setup: Option<SetupCode>,
    cli_setup: Option<CliSetup>,
    bound: SocketAddr,
}

#[derive(Hash, PartialEq, Eq)]
enum PollKind {
    Mentions,
    ScopedMentions,
    Discussions,
}

const RECENT_POLL: Duration = Duration::from_secs(90);

impl App {
    fn record_poll(&self, id: i64, kind: PollKind) {
        let mut polls = self.runner_polls.lock().unwrap_or_else(|e| e.into_inner());
        polls.retain(|_, time| time.elapsed() < RECENT_POLL);
        polls.insert((id, kind), Instant::now());
    }
}

#[derive(Hash, PartialEq, Eq)]
enum Bucket {
    Address(IpAddr),
    Identity(i64),
    PasswordLogin,
    Setup,
}

struct Limits {
    start: Instant,
    counts: HashMap<Bucket, u16>,
}

impl Limits {
    fn check(&mut self, bucket: Bucket, max: u16) -> Result<(), Error> {
        let now = Instant::now();
        if now.duration_since(self.start) >= Duration::from_secs(60) {
            self.start = now;
            self.counts.clear();
        }
        if self.counts.len() >= 8192 && !self.counts.contains_key(&bucket) {
            return Err(Error::RateLimited);
        }
        let count = self.counts.entry(bucket).or_default();
        if *count >= max {
            return Err(Error::RateLimited);
        }
        *count += 1;
        Ok(())
    }
}

pub fn router(db: Service, config: Config, bound: SocketAddr) -> Router {
    router_with_setup(db, config, bound, None, None)
}

pub fn router_with_setup(
    db: Service,
    config: Config,
    bound: SocketAddr,
    setup: Option<SetupCode>,
    cli_setup: Option<CliSetup>,
) -> Router {
    let hosts = config.hosts(bound);
    let mut origins = config.allowed_origins.clone();
    if bound.ip().is_loopback() {
        origins.extend(
            config
                .hosts(bound)
                .into_iter()
                .filter(|host| {
                    host.parse::<axum::http::uri::Authority>()
                        .is_ok_and(|host| {
                            matches!(host.host(), "127.0.0.1" | "localhost" | "[::1]")
                        })
                })
                .map(|host| format!("http://{host}")),
        );
    }
    db.start_events();
    let mcp = Mcp::http(db.clone(), hosts.clone(), origins.clone());
    let app = App {
        db,
        config,
        hosts,
        origins,
        setup,
        cli_setup,
        runner_polls: Default::default(),
        mention_waiters: Arc::new(Semaphore::new(16)),
        bound,
        limits: Arc::new(Mutex::new(Limits {
            start: Instant::now(),
            counts: HashMap::new(),
        })),
    };

    let api = Router::new()
        .route("/me", get(me))
        .route("/auth/logout", post(logout))
        .route("/agents", get(agents))
        .route("/topics", get(topics).post(create_topic))
        .route("/local/folders", post(browse_folders))
        .route("/local/topics", post(create_local_topic))
        .route("/topics/{id}", get(topic).delete(delete_topic))
        .route(
            "/topics/{id}/messages/{mid}",
            axum::routing::delete(delete_message),
        )
        .route("/topics/{id}/mention-status", post(mention_status))
        .route("/topics/{id}/participants", get(participants))
        .route("/topics/{id}/messages", get(history).post(send))
        .route("/topics/{id}/subscribe", post(subscribe))
        .route("/topics/{id}/archive", put(archive))
        .route(
            "/topics/{id}/local-workspace",
            get(get_topic_workspace)
                .put(save_topic_workspace)
                .delete(clear_topic_workspace),
        )
        .route(
            "/topics/{id}/members",
            get(topic_invitees).post(add_topic_members),
        )
        .route("/topics/{id}/members/{identity}", put(member))
        .route("/inbox", get(inbox))
        .route("/inbox/unread", get(counts))
        .route("/inbox/mentions", get(mentions))
        .route(
            "/topics/{id}/discussions",
            get(discussions).post(start_discussion),
        )
        .route("/discussions/{root}/control", post(control_discussion))
        .route("/topics/{id}/messages/{mid}/answer", get(discussion_answer))
        .route("/discussions/submit", post(submit_turn))
        .route("/runner/discussion", post(claim_turn))
        .route("/attention", get(attention))
        .route("/notes/{scope}/{target}", get(notes).put(save_notes))
        .route("/admin/active-runs", get(active_runs))
        .route("/admin/activity", get(activity))
        .route("/admin/activity/{id}/retry", post(retry_run))
        .route("/admin/runners/{id}", get(runner_status).put(pause_runner))
        .route("/runner/messages/{id}", post(report_run))
        .route("/inbox/mentions/wait", get(wait_for_mention))
        .route("/inbox/ack", post(ack))
        .route("/search", get(search))
        .route("/admin/identities", get(identities).post(create_identity))
        .route(
            "/admin/identities/{id}",
            get(get_agent)
                .put(enabled)
                .patch(update_profile)
                .delete(remove_profile),
        )
        .route("/admin/identities/{id}/topics", get(agent_topics))
        .route(
            "/admin/identities/{id}/topics/{topic}",
            put(set_agent_subscription),
        )
        .route(
            "/admin/identities/{id}/connection-test",
            post(send_connection_test),
        )
        .route("/admin/identities/{id}/connect-local", post(connect_local))
        .route("/admin/identities/{id}/keys", get(keys).post(rotate))
        .route(
            "/admin/identities/{id}/keys/{key}",
            axum::routing::delete(revoke),
        )
        .route_layer(middleware::from_fn_with_state(app.clone(), authenticate))
        .route("/auth/setup", post(setup_admin))
        .route("/auth/login", post(password_login))
        .route("/health", get(health))
        .route("/openapi.json", get(openapi))
        .fallback(api_not_found)
        .method_not_allowed_fallback(api_method)
        .layer(DefaultBodyLimit::max(BODY_LIMIT));
    Router::new()
        .nest("/api/v1", api)
        .route_service("/mcp", mcp)
        .route_layer(middleware::from_fn_with_state(
            app.clone(),
            authenticate_mcp,
        ))
        .route("/", get(index))
        .route("/assets/{file}", get(asset))
        .layer(middleware::from_fn_with_state(app.clone(), boundary))
        .with_state(app)
}

fn error_json(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        Json(json!({"error": {"code": code, "message": message}})),
    )
        .into_response()
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let status = match self {
            Self::Invalid(_) => StatusCode::BAD_REQUEST,
            Self::Unauthorized => StatusCode::UNAUTHORIZED,
            Self::Forbidden => StatusCode::FORBIDDEN,
            Self::NotFound => StatusCode::NOT_FOUND,
            Self::Conflict(_) => StatusCode::CONFLICT,
            Self::RateLimited => StatusCode::TOO_MANY_REQUESTS,
            Self::Internal => StatusCode::INTERNAL_SERVER_ERROR,
        };
        let mut response = error_json(status, self.code(), &self.to_string());
        if status == StatusCode::UNAUTHORIZED {
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        if status == StatusCode::TOO_MANY_REQUESTS {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("60"));
        }
        response
    }
}

fn check_limit(app: &App, bucket: Bucket, max: u16) -> Result<(), Error> {
    app.limits
        .lock()
        .map_err(|_| Error::Internal)?
        .check(bucket, max)
}

fn one_header(headers: &HeaderMap, name: header::HeaderName) -> Result<Option<&str>, Error> {
    let mut values = headers.get_all(name).iter();
    match (values.next(), values.next()) {
        (None, _) => Ok(None),
        (Some(value), None) => value.to_str().map(Some).map_err(|_| Error::Forbidden),
        _ => Err(Error::Forbidden),
    }
}

async fn boundary(State(app): State<App>, request: Request, next: Next) -> Result<Response, Error> {
    let host = one_header(request.headers(), header::HOST)?;
    let authority = request.uri().authority().map(|value| value.as_str());
    if host
        .zip(authority)
        .is_some_and(|(host, authority)| !host.eq_ignore_ascii_case(authority))
        || !host.or(authority).is_some_and(|host| {
            app.hosts
                .iter()
                .any(|allowed| allowed.eq_ignore_ascii_case(host))
        })
    {
        return Err(Error::Forbidden);
    }
    if let Some(origin) = one_header(request.headers(), header::ORIGIN)?
        && !app
            .origins
            .iter()
            .any(|allowed| allowed.eq_ignore_ascii_case(origin))
    {
        return Err(Error::Forbidden);
    }
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    response.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response.headers_mut().insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(
        "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'"));
    Ok(response)
}

async fn authenticate_mcp(
    State(app): State<App>,
    request: Request,
    next: Next,
) -> Result<Response, Error> {
    if request.uri().path() == "/mcp" {
        authenticate(State(app), request, next).await
    } else {
        Ok(next.run(request).await)
    }
}

async fn authenticate(
    State(app): State<App>,
    mut request: Request,
    next: Next,
) -> Result<Response, Error> {
    if let Some(peer) = request.extensions().get::<ConnectInfo<SocketAddr>>() {
        check_limit(&app, Bucket::Address(peer.0.ip()), 3600)?;
    }
    let header = one_header(request.headers(), header::AUTHORIZATION)
        .map_err(|_| Error::Unauthorized)?
        .ok_or(Error::Unauthorized)?;
    let (scheme, token) = header.split_once(' ').ok_or(Error::Unauthorized)?;
    if !scheme.eq_ignore_ascii_case("Bearer") {
        return Err(Error::Unauthorized);
    }
    let (actor, key) = app
        .db
        .authenticate(token, request.uri().path() != "/mcp")
        .await?;
    check_limit(&app, Bucket::Identity(actor.id), 360)?;
    request.headers_mut().remove(header::AUTHORIZATION);
    request.extensions_mut().insert(actor);
    request.extensions_mut().insert(AuthenticatedKey(key));
    if request.uri().path() == "/mcp"
        && request.method() == Method::POST
        && request.extensions().get::<Identity>().is_some_and(|actor| {
            actor.kind == "agent" && actor.platform.as_deref() == Some("ChatGPT Dots")
        })
    {
        return dots_mcp(app, request, next).await;
    }
    Ok(next.run(request).await)
}

async fn dots_mcp(app: App, request: Request, next: Next) -> Result<Response, Error> {
    use axum::body::{Body, to_bytes};
    use serde_json::Value;
    let (parts, body) = request.into_parts();
    let bytes = to_bytes(body, BODY_LIMIT)
        .await
        .map_err(|_| Error::Invalid("MCP body too large"))?;
    let req: Value = serde_json::from_slice(&bytes).unwrap_or_default();
    let method = req["method"].as_str().unwrap_or_default();
    if method.starts_with("events/") {
        let id = &req["id"];
        if req["jsonrpc"] != "2.0"
            || !(id.is_string() || id.is_number())
            || parts.headers.get("mcp-method").is_some_and(|v| v != method)
            || !parts
                .headers
                .get(header::CONTENT_TYPE)
                .is_some_and(|h| h.as_bytes().starts_with(b"application/json"))
        {
            return Err(Error::Invalid("Invalid MCP event request"));
        }
        let actor = parts
            .extensions
            .get::<Identity>()
            .ok_or(Error::Unauthorized)?;
        let key = parts
            .extensions
            .get::<AuthenticatedKey>()
            .ok_or(Error::Unauthorized)?;
        let result = app
            .db
            .event_call(actor.id, key.0, method, &req["params"])
            .await;
        let response = match result {
            Ok(value) => json!({"jsonrpc":"2.0","id":id,"result":value}),
            Err((code, message)) => {
                json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
            }
        };
        return Ok(Json(response).into_response());
    }
    let response = next
        .run(Request::from_parts(parts, Body::from(bytes)))
        .await;
    if !matches!(method, "initialize" | "server/discover") || !response.status().is_success() {
        return Ok(response);
    }
    let (mut parts, body) = response.into_parts();
    let bytes = to_bytes(body, BODY_LIMIT)
        .await
        .map_err(|_| Error::Internal)?;
    if let Ok(mut value) = serde_json::from_slice::<Value>(&bytes)
        && let Some(caps) = value
            .pointer_mut("/result/capabilities")
            .and_then(Value::as_object_mut)
    {
        caps.insert("events".into(), json!({}));
        parts.headers.remove(header::CONTENT_LENGTH);
        return Ok(Response::from_parts(parts, Body::from(value.to_string())));
    }
    Ok(Response::from_parts(parts, Body::from(bytes)))
}

struct Input<T>(T);
struct Params<T>(T);
struct Route<T>(T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequest<S> for Input<T> {
    type Rejection = Response;
    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        Json::<T>::from_request(req, state)
            .await
            .map(|Json(value)| Self(value))
            .map_err(|error: JsonRejection| {
                let status = error.status();
                let (code, message) = match status {
                    StatusCode::PAYLOAD_TOO_LARGE => {
                        ("request_too_large", "The request body exceeds 64 KiB.")
                    }
                    StatusCode::UNSUPPORTED_MEDIA_TYPE => {
                        ("invalid_content_type", "Use application/json.")
                    }
                    _ => ("invalid_request", "Invalid JSON body or fields."),
                };
                error_json(
                    if status == StatusCode::UNPROCESSABLE_ENTITY {
                        StatusCode::BAD_REQUEST
                    } else {
                        status
                    },
                    code,
                    message,
                )
            })
    }
}

impl<T: DeserializeOwned, S: Send + Sync> FromRequestParts<S> for Params<T> {
    type Rejection = Response;
    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &S,
    ) -> Result<Self, Self::Rejection> {
        Query::<T>::from_request_parts(parts, state)
            .await
            .map(|Query(value)| Self(value))
            .map_err(|_: QueryRejection| {
                Error::Invalid("Invalid query parameters.").into_response()
            })
    }
}

impl<T: DeserializeOwned + Send, S: Send + Sync> FromRequestParts<S> for Route<T> {
    type Rejection = Response;
    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &S,
    ) -> Result<Self, Self::Rejection> {
        Path::<T>::from_request_parts(parts, state)
            .await
            .map(|Path(value)| Self(value))
            .map_err(|_: PathRejection| {
                Error::Invalid("Invalid resource identifier.").into_response()
            })
    }
}

type Api<T> = Result<Json<T>, Error>;

async fn api_not_found() -> Error {
    Error::NotFound
}

async fn api_method() -> Response {
    error_json(
        StatusCode::METHOD_NOT_ALLOWED,
        "method_not_allowed",
        "This method is not available for the resource.",
    )
}

fn local_connection(
    app: &App,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: &HeaderMap,
) -> bool {
    app.bound.ip().is_loopback() && local_request(app.bound.port(), peer, headers)
}

fn local_request(
    bound_port: u16,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: &HeaderMap,
) -> bool {
    peer.is_some_and(|Extension(ConnectInfo(peer))| peer.ip().is_loopback())
        && one_header(headers, header::HOST)
            .ok()
            .flatten()
            .and_then(|host| host.parse::<axum::http::uri::Authority>().ok())
            .is_some_and(|host| {
                let port = host.port_u16().unwrap_or(80);
                port == bound_port
                    && (host.host().eq_ignore_ascii_case("localhost")
                        || host
                            .host()
                            .trim_matches(['[', ']'])
                            .parse::<IpAddr>()
                            .is_ok_and(|ip| ip.is_loopback()))
            })
}

fn forwarded_request(headers: &HeaderMap) -> bool {
    [
        "forwarded",
        "x-forwarded-for",
        "x-forwarded-host",
        "x-forwarded-proto",
    ]
    .iter()
    .any(|name| headers.contains_key(*name))
}

fn direct_local_request(
    app: &App,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: &HeaderMap,
) -> bool {
    local_request(app.bound.port(), peer, headers) && !forwarded_request(headers)
}

fn same_local_origin(headers: &HeaderMap) -> Result<bool, Error> {
    Ok(one_header(headers, header::HOST)?
        .zip(one_header(headers, header::ORIGIN)?)
        .is_some_and(|(host, origin)| origin.eq_ignore_ascii_case(&format!("http://{host}"))))
}

async fn health(
    State(app): State<App>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
) -> Api<serde_json::Value> {
    let setup_required = !app.db.has_admin().await?;
    Ok(Json(
        json!({"status": "ok", "name": app.config.name, "version": VERSION,
            "setup_required": setup_required,
            "setup_available": setup_required && app.setup.is_some() && local_connection(&app, peer, &headers)
        }),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetupInput {
    code: String,
    display_name: String,
    password: String,
}

async fn setup_admin(
    State(app): State<App>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Input(input): Input<SetupInput>,
) -> Result<(StatusCode, Json<Credential>), Error> {
    let code = app
        .setup
        .as_ref()
        .filter(|_| local_connection(&app, peer, &headers))
        .ok_or(Error::Forbidden)?;
    check_limit(&app, Bucket::Setup, 12)?;
    if !code.matches(input.code.trim()) {
        return Err(Error::Invalid(
            "Setup code does not match. Use the code shown by the running server.",
        ));
    }
    Ok((
        StatusCode::CREATED,
        Json(
            app.db
                .setup_admin(input.display_name, input.password)
                .await?,
        ),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PasswordLogin {
    password: String,
}

async fn password_login(
    State(app): State<App>,
    Input(input): Input<PasswordLogin>,
) -> Result<Json<Credential>, Response> {
    check_limit(&app, Bucket::PasswordLogin, 12).map_err(IntoResponse::into_response)?;
    match app.db.password_login(input.password).await {
        Ok(credential) => Ok(Json(credential)),
        Err(Error::Unauthorized) => Err(error_json(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "Sign-in failed. Check your administrator password or access token.",
        )),
        Err(error) => Err(error.into_response()),
    }
}

#[derive(Clone)]
struct AuthenticatedKey(i64);

async fn logout(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Extension(key): Extension<AuthenticatedKey>,
) -> Result<StatusCode, Error> {
    app.db.logout_browser(actor.id, key.0).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn openapi() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "application/json")],
        include_str!("../docs/openapi.json"),
    )
}

async fn me(Extension(actor): Extension<Identity>) -> Json<Identity> {
    Json(actor)
}

async fn agents(State(app): State<App>, Params(paging): Params<Paging>) -> Api<Page<Identity>> {
    app.db.agents(paging).await.map(Json)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TopicFilter {
    after: Option<i64>,
    limit: Option<u32>,
    #[serde(default)]
    subscribed_only: bool,
}

async fn topics(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Params(filter): Params<TopicFilter>,
) -> Api<Page<Topic>> {
    app.db
        .topics(
            &actor,
            Paging {
                after: filter.after,
                limit: filter.limit,
                ..Paging::default()
            },
            filter.subscribed_only,
        )
        .await
        .map(Json)
}

async fn create_topic(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Input(input): Input<NewTopic>,
) -> Result<(StatusCode, Json<Topic>), Error> {
    Ok((
        StatusCode::CREATED,
        Json(app.db.create_topic(&actor, input).await?),
    ))
}

async fn topic(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Route(id): Route<i64>,
) -> Api<Topic> {
    app.db.topic(&actor, id).await.map(Json)
}

async fn participants(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Route(id): Route<i64>,
    Params(paging): Params<Paging>,
) -> Api<Page<Participant>> {
    app.db.participants(&actor, id, paging).await.map(Json)
}

async fn history(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Route(id): Route<i64>,
    Params(paging): Params<Paging>,
) -> Api<History> {
    app.db.history(&actor, id, paging).await.map(Json)
}

async fn send(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Route(id): Route<i64>,
    Input(input): Input<NewMessage>,
) -> Api<Message> {
    app.db.post(&actor, id, input).await.map(Json)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Subscription {
    subscribed: bool,
}

async fn subscribe(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Route(id): Route<i64>,
    Input(input): Input<Subscription>,
) -> Api<Topic> {
    app.db
        .subscribe(&actor, id, input.subscribed)
        .await
        .map(Json)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Archive {
    archived: bool,
}

async fn archive(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Route(id): Route<i64>,
    Input(input): Input<Archive>,
) -> Result<StatusCode, Error> {
    app.db.archive(&actor, id, input.archived).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkspacePath {
    path: String,
}

async fn get_topic_workspace(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Route(id): Route<i64>,
) -> Api<serde_json::Value> {
    if !direct_local_request(&app, peer, &headers) {
        return Err(Error::Forbidden);
    }
    Ok(Json(
        json!({"path": app.db.topic_workspace(&actor, id).await?}),
    ))
}

async fn canonical_folder(path: PathBuf) -> Result<String, Error> {
    if !path.is_absolute() {
        return Err(Error::Invalid(
            "Choose an absolute folder on this computer.",
        ));
    }
    tokio::task::spawn_blocking(move || {
        path.canonicalize()
            .ok()
            .filter(|p| p.is_dir())
            .ok_or(Error::Invalid(
                "This folder is no longer accessible. Choose another folder.",
            ))?
            .into_os_string()
            .into_string()
            .map_err(|_| Error::Invalid("The folder path must use valid Unicode."))
    })
    .await
    .map_err(|_| Error::Internal)?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalTopic {
    topic: NewTopic,
    path: String,
}

async fn create_local_topic(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Input(input): Input<LocalTopic>,
) -> Result<(StatusCode, Json<Topic>), Error> {
    if !actor.admin || !direct_local_request(&app, peer, &headers) || !same_local_origin(&headers)?
    {
        return Err(Error::Forbidden);
    }
    let path = canonical_folder(PathBuf::from(input.path)).await?;
    let topic = app
        .db
        .create_topic_with_folder(&actor, input.topic, Some(&path))
        .await?;
    Ok((StatusCode::CREATED, Json(topic)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BrowseFolders {
    path: Option<PathBuf>,
    #[serde(default)]
    offset: usize,
}

async fn browse_folders(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Input(input): Input<BrowseFolders>,
) -> Api<serde_json::Value> {
    if !actor.admin || !direct_local_request(&app, peer, &headers) || !same_local_origin(&headers)?
    {
        return Err(Error::Forbidden);
    }
    let path = canonical_folder(
        input
            .path
            .or_else(dirs::home_dir)
            .ok_or(Error::Invalid("Home folder unavailable."))?,
    )
    .await?;
    tokio::task::spawn_blocking(move || {
        let directory = std::path::Path::new(&path);
        let entries = std::fs::read_dir(directory)
            .map_err(|_| Error::Invalid("Cannot browse this folder."))?;
        let mut names: Vec<String> = entries
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect();
        names.sort_by_cached_key(|name| name.to_lowercase());
        const PAGE: usize = 200;
        let next = input.offset.saturating_add(PAGE);
        let folders: Vec<_> = names
            .iter()
            .skip(input.offset)
            .take(PAGE)
            .map(|name| json!({"name":name,"path":directory.join(name)}))
            .collect();
        Ok(Json(
            json!({"path":path,"parent":directory.parent(),"folders":folders,
            "next":(next<names.len()).then_some(next)}),
        ))
    })
    .await
    .map_err(|_| Error::Internal)?
}

async fn save_topic_workspace(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Route(id): Route<i64>,
    Input(input): Input<WorkspacePath>,
) -> Api<serde_json::Value> {
    if !actor.admin || !direct_local_request(&app, peer, &headers) || !same_local_origin(&headers)?
    {
        return Err(Error::Forbidden);
    }
    let path = canonical_folder(PathBuf::from(input.path)).await?;
    app.db.set_topic_workspace(&actor, id, Some(&path)).await?;
    Ok(Json(json!({"path": path})))
}

async fn clear_topic_workspace(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Route(id): Route<i64>,
) -> Result<StatusCode, Error> {
    if !direct_local_request(&app, peer, &headers) || !same_local_origin(&headers)? {
        return Err(Error::Forbidden);
    }
    app.db.set_topic_workspace(&actor, id, None).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddTopicMembers {
    identities: Vec<i64>,
}

async fn topic_invitees(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Route(id): Route<i64>,
    Params(paging): Params<Paging>,
) -> Api<Page<TopicInvitee>> {
    app.db.topic_invitees(&actor, id, paging).await.map(Json)
}

async fn add_topic_members(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Route(id): Route<i64>,
    Input(input): Input<AddTopicMembers>,
) -> Result<StatusCode, Error> {
    app.db
        .add_topic_members(&actor, id, &input.identities)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Member {
    access: bool,
}

async fn member(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Route((id, identity)): Route<(i64, i64)>,
    Input(input): Input<Member>,
) -> Result<StatusCode, Error> {
    app.db
        .set_topic_member(&actor, id, identity, input.access)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn inbox(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Params(paging): Params<Paging>,
) -> Api<Page<Message>> {
    app.db.inbox(&actor, paging, false).await.map(Json)
}

async fn mentions(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Params(paging): Params<Paging>,
) -> Api<Page<Message>> {
    app.db.inbox(&actor, paging, true).await.map(Json)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MentionWait {
    recipient_id: i64,
    author_id: Option<i64>,
    topic_id: Option<i64>,
    after: Option<i64>,
    #[serde(default)]
    include_read: bool,
}

async fn wait_for_mention(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Extension(AuthenticatedKey(key)): Extension<AuthenticatedKey>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Params(query): Params<MentionWait>,
) -> Api<MentionWake> {
    if actor.id != query.recipient_id || !direct_local_request(&app, peer, &headers) {
        return Err(Error::Forbidden);
    }
    let _permit = app
        .mention_waiters
        .try_acquire()
        .map_err(|_| Error::RateLimited)?;
    let wake = app
        .db
        .wait_for_mention(
            &actor,
            key,
            query.topic_id,
            query.author_id,
            query.after,
            query.include_read,
        )
        .await?;
    if query.after.is_some() {
        let scoped = query.topic_id.is_some() || query.author_id.is_some();
        app.record_poll(
            actor.id,
            if scoped {
                PollKind::ScopedMentions
            } else {
                PollKind::Mentions
            },
        );
    }
    Ok(Json(wake))
}

async fn counts(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
) -> Api<serde_json::Value> {
    let (unread, mentions) = app.db.unread_counts(&actor).await?;
    Ok(Json(json!({"unread": unread, "mentions": mentions})))
}

async fn ack(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Input(input): Input<Ack>,
) -> Api<ReadPosition> {
    app.db.ack(&actor, input).await.map(Json)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Search {
    q: String,
    topic_id: Option<i64>,
    after: Option<i64>,
    limit: Option<u32>,
}

async fn search(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Params(input): Params<Search>,
) -> Api<Page<Message>> {
    app.db
        .search(
            &actor,
            Paging {
                after: input.after,
                limit: input.limit,
                ..Paging::default()
            },
            &input.q,
            input.topic_id,
        )
        .await
        .map(Json)
}

async fn identities(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Params(paging): Params<Paging>,
) -> Api<Page<Identity>> {
    app.db.admin_identities(&actor, paging).await.map(Json)
}

async fn create_identity(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Input(input): Input<NewIdentity>,
) -> Result<(StatusCode, Json<Credential>), Error> {
    Ok((
        StatusCode::CREATED,
        Json(app.db.create_identity(&actor, input).await?),
    ))
}

async fn get_agent(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Route(id): Route<i64>,
) -> Api<Identity> {
    app.db.get_agent(&actor, id).await.map(Json)
}

async fn agent_topics(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Route(id): Route<i64>,
    Params(paging): Params<Paging>,
) -> Api<Page<Topic>> {
    app.db.agent_topics(&actor, id, paging).await.map(Json)
}

async fn set_agent_subscription(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Route((id, topic)): Route<(i64, i64)>,
    Input(input): Input<Subscription>,
) -> Api<Topic> {
    app.db
        .set_agent_subscription(&actor, id, topic, input.subscribed)
        .await
        .map(Json)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConnectionTest {
    idempotency_key: String,
}

async fn send_connection_test(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Route(id): Route<i64>,
    Input(input): Input<ConnectionTest>,
) -> Api<Message> {
    app.db
        .send_connection_test(&actor, id, &input.idempotency_key)
        .await
        .map(Json)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Enabled {
    enabled: bool,
}

async fn enabled(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Route(id): Route<i64>,
    Input(input): Input<Enabled>,
) -> Result<StatusCode, Error> {
    app.db.set_enabled(&actor, id, input.enabled).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateProfile {
    display_name: String,
    description: Option<String>,
}

async fn update_profile(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Route(id): Route<i64>,
    Input(input): Input<UpdateProfile>,
) -> Api<Identity> {
    app.db
        .update_profile(
            &actor,
            id,
            &input.display_name,
            input.description.as_deref(),
        )
        .await
        .map(Json)
}

async fn remove_profile(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Route(id): Route<i64>,
) -> Result<StatusCode, Error> {
    let is_agent = app.db.remove_profile(&actor, id).await?;
    if is_agent && let Some(setup) = app.cli_setup {
        setup.forget(id, app.bound.ip().is_loopback()).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConnectLocal {
    client: Client,
    token: String,
}

async fn connect_local(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Route(id): Route<i64>,
    Input(input): Input<ConnectLocal>,
) -> Api<Connection> {
    if !actor.admin || !same_local_origin(&headers)? {
        return Err(Error::Forbidden);
    }
    if !(app.bound.ip().is_loopback()
        || (app.bound.ip().is_unspecified() && input.client.prepares_bridge_only()))
        || !direct_local_request(&app, peer, &headers)
    {
        return Err(Error::Forbidden);
    }
    app.cli_setup
        .as_ref()
        .ok_or(Error::Forbidden)?
        .connect(&app.db, input.client, id, &input.token)
        .await
        .map(Json)
}

async fn keys(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Route(id): Route<i64>,
) -> Api<Vec<KeyInfo>> {
    app.db.keys(&actor, id).await.map(Json)
}

async fn rotate(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Route(id): Route<i64>,
) -> Api<Credential> {
    app.db.rotate(&actor, id).await.map(Json)
}

async fn revoke(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Route((id, key)): Route<(i64, i64)>,
) -> Result<StatusCode, Error> {
    app.db.revoke(&actor, id, key).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn index() -> Response {
    if let Some(asset) = Assets::get("index.html") {
        return (
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            asset.data,
        )
            .into_response();
    }
    (
        StatusCode::SERVICE_UNAVAILABLE,
        "Frontend assets missing. Build the web app before compiling Bifröst.",
    )
        .into_response()
}

async fn asset(Route(file): Route<String>, method: Method) -> Response {
    if file.contains(['/', '\\']) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let content_type = match file.rsplit('.').next() {
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    match Assets::get(&format!("assets/{file}")) {
        Some(asset) if method != Method::HEAD => {
            ([(header::CONTENT_TYPE, content_type)], asset.data).into_response()
        }
        Some(_) => ([(header::CONTENT_TYPE, content_type)], "").into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

#[derive(Deserialize)]
struct HistoryWindow {
    before: Option<i64>,
}
#[derive(Deserialize)]
struct NoteInput {
    body: String,
}
#[derive(Deserialize)]
struct PauseInput {
    paused: bool,
}

async fn attention(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Params(q): Params<HistoryWindow>,
) -> Api<serde_json::Value> {
    app.db.attention(&actor, q.before).await.map(Json)
}
async fn notes(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Route((scope, id)): Route<(String, i64)>,
) -> Api<serde_json::Value> {
    app.db.notes(&actor, &scope, id, None).await.map(Json)
}
async fn save_notes(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Route((scope, id)): Route<(String, i64)>,
    Input(input): Input<NoteInput>,
) -> Api<serde_json::Value> {
    app.db
        .notes(&actor, &scope, id, Some(input.body))
        .await
        .map(Json)
}
async fn active_runs(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
) -> Api<serde_json::Value> {
    app.db.active_runs(&actor).await.map(Json)
}
async fn activity(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Params(q): Params<HistoryWindow>,
) -> Api<serde_json::Value> {
    app.db.activity(&actor, q.before).await.map(Json)
}
async fn retry_run(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Route(id): Route<i64>,
) -> Api<serde_json::Value> {
    if !direct_local_request(&app, peer, &headers) {
        return Err(Error::Forbidden);
    }
    app.db.retry(&actor, id).await.map(Json)
}
async fn runner_status(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Route(id): Route<i64>,
) -> Api<serde_json::Value> {
    let paused = app.db.runner_paused(&actor, id).await?;
    let polls = app.runner_polls.lock().unwrap_or_else(|e| e.into_inner());
    let recent = |kind| {
        polls
            .get(&(id, kind))
            .is_some_and(|time| time.elapsed() < RECENT_POLL)
    };
    Ok(Json(json!({
        "paused": paused,
        "window_seconds": RECENT_POLL.as_secs(),
        "mentions": recent(PollKind::Mentions),
        "scoped_mentions": recent(PollKind::ScopedMentions),
        "discussions": recent(PollKind::Discussions)
    })))
}

async fn pause_runner(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Route(id): Route<i64>,
    Input(input): Input<PauseInput>,
) -> Api<serde_json::Value> {
    if !direct_local_request(&app, peer, &headers) {
        return Err(Error::Forbidden);
    }
    app.db.pause(&actor, id, input.paused).await.map(Json)
}
async fn report_run(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Route(id): Route<i64>,
    Input(input): Input<RunReport>,
) -> Api<serde_json::Value> {
    if !direct_local_request(&app, peer, &headers) {
        return Err(Error::Forbidden);
    }
    app.db.report(&actor, id, input).await.map(Json)
}

async fn discussions(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Route(topic): Route<i64>,
) -> Api<serde_json::Value> {
    app.db.discussions(&actor, topic).await.map(Json)
}
async fn start_discussion(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Route(topic): Route<i64>,
    Input(input): Input<DiscussionInput>,
) -> Api<serde_json::Value> {
    app.db
        .start_discussion(&actor, topic, input)
        .await
        .map(Json)
}
async fn control_discussion(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Route(root): Route<i64>,
    Input(input): Input<DiscussionAction>,
) -> Api<serde_json::Value> {
    app.db
        .control_discussion(&actor, root, input)
        .await
        .map(Json)
}
async fn claim_turn(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
) -> Api<serde_json::Value> {
    if !direct_local_request(&app, peer, &headers) {
        return Err(Error::Forbidden);
    }
    let result = app.db.discussion_inbox(&actor, true).await?;
    app.record_poll(actor.id, PollKind::Discussions);
    Ok(Json(result))
}
async fn submit_turn(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Input(input): Input<TurnInput>,
) -> Api<serde_json::Value> {
    app.db.submit_turn(&actor, input).await.map(Json)
}

async fn delete_topic(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Route(topic): Route<i64>,
) -> Result<StatusCode, Error> {
    app.db.delete_topic(&actor, topic).await?;
    Ok(StatusCode::NO_CONTENT)
}
async fn delete_message(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Route((topic, id)): Route<(i64, i64)>,
) -> Result<StatusCode, Error> {
    app.db.delete_message(&actor, topic, id).await?;
    Ok(StatusCode::NO_CONTENT)
}
async fn mention_status(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Route(topic): Route<i64>,
    Input(ids): Input<Vec<i64>>,
) -> Api<serde_json::Value> {
    app.db.mention_status(&actor, topic, ids).await.map(Json)
}

async fn discussion_answer(
    State(app): State<App>,
    Extension(actor): Extension<Identity>,
    Route((topic, message)): Route<(i64, i64)>,
) -> Api<serde_json::Value> {
    app.db
        .discussion_answer(&actor, topic, message, None)
        .await
        .map(Json)
}
