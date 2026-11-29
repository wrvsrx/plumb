use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::process::ExitCode;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path as AxumPath, Query as AxumQuery, RawQuery, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use clap::Args;
use notify::{RecursiveMode, Watcher};
use plumb_semantics::TaskStatus;
use plumb_workspace::{resolve_workspace_root, ItemSourcePart};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::{broadcast, mpsc, Mutex, RwLock};
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;
use tower_http::services::ServeFile;

use crate::model::ItemMutationError;
use crate::presentation::{
    render_backlinks, render_index, render_note_page, AGENDA_STATE_JS, APP_JS, FOCUS_JS,
    FORCE_GRAPH_JS, FORCE_GRAPH_LICENSE, QUERY_STATE_JS, REVISION_STATE_JS, STYLES_CSS,
    TASK_CONTEXT_JS, TASK_STICKY_JS, TASK_TREE_JS, TASK_UI_JS,
};
use crate::{
    render_note_html, GraphDirection, GraphQuery, WebEventInput, WebEventLocator, WebQuery,
    WebTaskInput, WebTaskLocator, WebTaskPlacement, WebView, WebWorkspace, GRAPH_PRESETS,
    TASK_PRESETS,
};

#[derive(Debug, Args)]
pub(crate) struct ServeConfig {
    /// Workspace root. Defaults to the nearest ancestor containing .plumb/.
    #[arg(long, value_name = "DIR")]
    root: Option<PathBuf>,

    /// Document to select initially, relative to the workspace root.
    #[arg(long, value_name = "PATH")]
    current: Option<PathBuf>,

    /// Address to bind. Defaults to loopback only.
    #[arg(long, default_value_t = IpAddr::V4(Ipv4Addr::LOCALHOST))]
    host: IpAddr,

    /// TCP port. Zero selects an available random port.
    #[arg(long, default_value_t = 0)]
    port: u16,

    /// Disable workspace file watching.
    #[arg(long)]
    no_watch: bool,

    /// Enable workspace mutations when binding to a non-loopback address.
    #[arg(long)]
    allow_mutations: bool,

    /// Public HTTP(S) origin used to validate browser mutations behind a proxy.
    #[arg(long, value_name = "ORIGIN")]
    public_origin: Option<PublicOrigin>,
    /// Hide notes whose CEL predicate evaluates to true.
    #[arg(long, value_name = "EXPR")]
    exclude: Option<String>,
}

#[derive(Clone)]
struct AppState {
    workspace: Arc<RwLock<Arc<WebWorkspace>>>,
    html_cache: Arc<Mutex<HashMap<(String, i64), String>>>,
    changes: broadcast::Sender<u64>,
    current: Option<String>,
    exclude: Option<Arc<str>>,
    allow_mutations: bool,
    public_origin: Option<PublicOrigin>,
    listen_addr: SocketAddr,
}

#[derive(Clone, Debug)]
struct PublicOrigin(url::Url);

impl FromStr for PublicOrigin {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let origin = url::Url::parse(value).map_err(|error| format!("invalid origin: {error}"))?;
        if !matches!(origin.scheme(), "http" | "https")
            || origin.host().is_none()
            || !origin.username().is_empty()
            || origin.password().is_some()
            || origin.path() != "/"
            || origin.query().is_some()
            || origin.fragment().is_some()
        {
            return Err("origin must contain only an http(s) scheme and authority".to_string());
        }
        Ok(Self(origin))
    }
}

pub(crate) fn serve(config: ServeConfig) -> ExitCode {
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("plumb site serve: cannot start runtime: {error}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(run(config)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("plumb site serve: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run(config: ServeConfig) -> Result<(), String> {
    let root = resolve_workspace_root(config.root.as_deref())?;
    let workspace = WebWorkspace::load(&root)?;
    workspace.graph_excluding(&GraphQuery::default(), config.exclude.as_deref())?;
    let current = config.current.as_ref().and_then(|path| {
        let path = if path.is_absolute() {
            path.clone()
        } else {
            workspace.root().join(path)
        };
        workspace.document_id(path).map(str::to_string)
    });
    let listener = tokio::net::TcpListener::bind(SocketAddr::new(config.host, config.port))
        .await
        .map_err(|error| format!("cannot bind server: {error}"))?;
    let listen_addr = listener
        .local_addr()
        .map_err(|error| format!("cannot read server address: {error}"))?;
    let (changes, _) = broadcast::channel(32);
    let state = AppState {
        workspace: Arc::new(RwLock::new(Arc::new(workspace))),
        html_cache: Arc::new(Mutex::new(HashMap::new())),
        changes,
        current,
        exclude: config.exclude.map(Arc::from),
        allow_mutations: mutations_enabled(config.host, config.allow_mutations),
        public_origin: config.public_origin,
        listen_addr,
    };
    if !config.no_watch {
        spawn_watcher(state.clone());
    }
    let mutations_enabled = state.allow_mutations;
    let router = router(state);
    let url = format!("http://{listen_addr}/");
    println!("{url}");
    eprintln!(
        "plumb site serve: listening on {url} (task mutations {})",
        if mutations_enabled {
            "enabled"
        } else {
            "disabled"
        }
    );
    axum::serve(listener, router)
        .await
        .map_err(|error| format!("server failed: {error}"))
}

fn mutations_enabled(host: IpAddr, explicitly_allowed: bool) -> bool {
    host.is_loopback() || explicitly_allowed
}

fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(|| async { Redirect::permanent("/graph") }))
        .route("/graph", get(index))
        .route("/tasks", get(index))
        .route("/agenda", get(index))
        .route("/api/query", post(query))
        .route("/api/query-presets", get(query_presets))
        .route("/api/graph", get(graph))
        .route("/api/task-candidates", get(task_candidates))
        .route("/api/task/{document_id}/{action}", post(update_task))
        .route("/api/events", get(event_snapshot))
        .route("/api/event/{document_id}/{action}", post(update_event))
        .route("/api/note/{id}", get(note_api))
        .route("/api/item-head/{id}", get(read_item_head).put(save_item_head))
        .route("/api/node/{id}", get(node_detail))
        .route("/note/{id}", get(note_page))
        .route("/resource/{id}/{name}", get(resource))
        .route("/events", get(events))
        .route("/favicon.ico", get(favicon))
        .route("/favicon.svg", get(favicon))
        .route("/app.js", get(app_js))
        .route("/agenda-state.js", get(agenda_state_js))
        .route("/query-state.js", get(query_state_js))
        .route("/task-ui.js", get(task_ui_js))
        .route("/task-tree.js", get(task_tree_js))
        .route("/task-sticky.js", get(task_sticky_js))
        .route("/task-context.js", get(task_context_js))
        .route("/focus.js", get(focus_js))
        .route("/revision-state.js", get(revision_state_js))
        .route("/styles.css", get(styles_css))
        .route("/vendor/force-graph.min.js", get(force_graph_js))
        .route("/vendor/FORCE-GRAPH-LICENSE.txt", get(force_graph_license))
        .layer(middleware::from_fn(log_requests))
        .with_state(state)
}

async fn log_requests(request: Request, next: Next) -> Response {
    let method = request.method().clone();
    let path = request.uri().path().to_string();
    let response = next.run(request).await;
    if method != Method::GET
        || response.status().is_client_error()
        || response.status().is_server_error()
    {
        eprintln!(
            "plumb site serve: {method} {path} -> {}",
            response.status().as_u16()
        );
    }
    response
}

async fn index(State(state): State<AppState>) -> Response {
    let config = json!({
        "queryUrl": "/api/query",
        "presetsUrl": "/api/query-presets",
        "graphRoute": "/graph",
        "tasksRoute": "/tasks",
        "agendaRoute": "/agenda",
        "noteApiBase": "/api/note/",
        "itemHeadApiBase": state.allow_mutations.then_some("/api/item-head/"),
        "nodeApiBase": "/api/node/",
        "noteApiSuffix": "",
        "notePageBase": "/note/",
        "notePageSuffix": "",
        "eventsUrl": "/events",
        "eventSnapshotUrl": "/api/events",
        "eventActionBase": "/api/event/",
        "taskActionBase": "/api/task/",
        "taskCandidatesUrl": "/api/task-candidates",
        "taskMutations": state.allow_mutations,
        "eventMutations": state.allow_mutations,
        "current": state.current,
    });
    secure_html(render_index(&config, "/", "/"))
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct TaskCandidateQuery {
    #[serde(default)]
    query: String,
    document_id: Option<String>,
    limit: Option<usize>,
}

async fn task_candidates(
    State(state): State<AppState>,
    AxumQuery(query): AxumQuery<TaskCandidateQuery>,
) -> Response {
    let workspace = state.workspace.read().await;
    let limit = query.limit.unwrap_or(50).min(500);
    let tasks = match workspace.task_candidates(&query.query, query.document_id.as_deref(), limit) {
        Ok(tasks) => tasks,
        Err(error) => return (StatusCode::INTERNAL_SERVER_ERROR, error).into_response(),
    };
    Json(json!({
        "revision": workspace.revision(),
        "tasks": tasks,
    }))
    .into_response()
}

#[derive(Debug, Deserialize, Default)]
struct EventPageQuery {
    cursor: Option<String>,
    direction: Option<String>,
    selected: Option<String>,
    selected_revision: Option<i64>,
}

async fn event_snapshot(
    State(state): State<AppState>,
    AxumQuery(query): AxumQuery<EventPageQuery>,
) -> Response {
    let workspace = state.workspace.read().await;
    if let Some(expected) = query.selected_revision {
        let document = query.selected.as_deref().and_then(|key| key.rsplit_once(':')).map(|(id, _)| id);
        if document.and_then(|id| workspace.document_revision(id)) != Some(expected) {
            return (StatusCode::CONFLICT, "selected event document changed").into_response();
        }
    }
    let result = match query.selected.as_deref() {
        Some(selected) if query.cursor.is_none() && query.direction.is_none() => {
            workspace.event_page_for_selection(selected)
        }
        Some(_) => Err("selected event cannot be combined with a page cursor".into()),
        None => workspace.event_page(query.cursor.as_deref(), query.direction.as_deref()),
    };
    match result {
        Ok(page) => Json(page).into_response(),
        Err(error) => (StatusCode::BAD_REQUEST, error).into_response(),
    }
}

async fn query(State(state): State<AppState>, Json(query): Json<WebQuery>) -> Response {
    let workspace = state.workspace.read().await;
    let result = match query.view {
        WebView::Graph => workspace
            .query_graph_presentation(&query, state.exclude.as_deref())
            .map(|snapshot| {
                json!({ "view": "graph", "graph": snapshot.graph,
                "revision": snapshot.revision, "visibleNodes": snapshot.visible_nodes,
                "complete": snapshot.complete })
            }),
        WebView::Tasks => workspace
            .query_tasks(&query)
            .map(|snapshot| json!({ "view": "tasks", "tasks": snapshot })),
    };
    match result {
        Ok(result) => Json(result).into_response(),
        Err(error) => (StatusCode::BAD_REQUEST, Json(error)).into_response(),
    }
}

async fn query_presets() -> Response {
    Json(json!({ "graph": GRAPH_PRESETS, "tasks": TASK_PRESETS })).into_response()
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TaskActionRequest {
    revision: String,
    locator: Option<WebTaskLocator>,
    task: Option<WebTaskInput>,
    placement: Option<WebTaskPlacement>,
}

async fn update_task(
    State(state): State<AppState>,
    AxumPath((document_id, action)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Json(request): Json<TaskActionRequest>,
) -> Response {
    if !state.allow_mutations {
        return (
            StatusCode::FORBIDDEN,
            "task mutations are disabled for non-loopback servers",
        )
            .into_response();
    }
    if !same_origin(&headers, state.public_origin.as_ref(), Some(state.listen_addr)) {
        return (
            StatusCode::FORBIDDEN,
            "cross-origin task mutations are forbidden",
        )
            .into_response();
    }
    eprintln!(
        "plumb site serve: received task {action} for {document_id} ({:?})",
        request.locator
    );
    let (path, generated_task, retained_task) = {
        let workspace = state.workspace.read().await;
        let mut generated_task = None;
        let mut retained_task = None;
        let result = match action.as_str() {
            "mark-document" | "unmark-document" => workspace.set_document_task_facet(
                &document_id, &request.revision, action == "mark-document",
            ),
            "complete" | "cancel" => request
                .locator
                .as_ref()
                .ok_or_else(|| "task status action requires a locator".to_string())
                .and_then(|locator| {
                    workspace.set_task_status(
                        &document_id,
                        locator,
                        &request.revision,
                        if action == "complete" {
                            TaskStatus::Done
                        } else {
                            TaskStatus::Canceled
                        },
                    ).map(|key| { generated_task = key; })
                }),
            "focus" | "unfocus" => request
                .locator
                .as_ref()
                .ok_or_else(|| "task focus action requires a locator".to_string())
                .and_then(|locator| {
                    if action == "focus" {
                        workspace.focus_task(&document_id, locator, &request.revision)
                    } else {
                        workspace.unfocus_task(&document_id, locator, &request.revision)
                    }.map(|task| { retained_task = task; })
                }),
            "create" => request
                .task
                .as_ref()
                .ok_or_else(|| "task create requires fields".to_string())
                .and_then(|task| {
                    let placement = request.placement.clone().unwrap_or_default();
                    workspace.create_task(&document_id, &request.revision, task, &placement)
                }),
            "update" => request
                .locator
                .as_ref()
                .zip(request.task.as_ref())
                .ok_or_else(|| "task update requires locator and fields".to_string())
                .and_then(|(locator, task)| {
                    workspace.update_task_fields(
                        &document_id,
                        locator,
                        &request.revision,
                        task,
                        request.placement.as_ref(),
                    )
                }),
            _ => return (StatusCode::NOT_FOUND, "unknown task action").into_response(),
        };
        if let Err(error) = result {
            eprintln!(
                "plumb site serve: task {action} rejected for {document_id} ({:?}): {error}",
                request.locator
            );
            return (StatusCode::CONFLICT, error).into_response();
        }
        (
            workspace
                .document_path(&document_id)
                .expect("validated task document id")
                .to_path_buf(),
            generated_task,
            retained_task,
        )
    };
    let mut retained_selection = None;
    let revision = {
        let mut snapshot = state.workspace.write().await;
        let revision = snapshot.revision() + 1;
        if let Err(error) = Arc::make_mut(&mut snapshot).refresh_document(&path, revision) {
            return (StatusCode::INTERNAL_SERVER_ERROR, error).into_response();
        }
        if let Some(retained) = retained_task {
            retained_selection = snapshot.retained_focus_selection(&document_id, retained);
        }
        revision
    };
    state.html_cache.lock().await.clear();
    let _ = state.changes.send(revision);
    eprintln!(
        "plumb site serve: task {action} completed for {document_id} ({:?})",
        request.locator
    );
    if let Some(selection) = retained_selection {
        (
            [("x-plumb-revision", revision.to_string())],
            Json(serde_json::json!({ "retainedTask": selection })),
        ).into_response()
    } else if let Some(key) = generated_task {
        (
            [("x-plumb-revision", revision.to_string())],
            Json(serde_json::json!({ "generatedTask": key })),
        ).into_response()
    } else {
        (StatusCode::NO_CONTENT, [("x-plumb-revision", revision.to_string())]).into_response()
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EventActionRequest {
    revision: String,
    locator: Option<WebEventLocator>,
    event: Option<WebEventInput>,
}

async fn update_event(
    State(state): State<AppState>,
    AxumPath((document_id, action)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Json(request): Json<EventActionRequest>,
) -> Response {
    if !state.allow_mutations {
        return (
            StatusCode::FORBIDDEN,
            "event mutations are disabled for non-loopback servers",
        )
            .into_response();
    }
    if !same_origin(&headers, state.public_origin.as_ref(), Some(state.listen_addr)) {
        return (
            StatusCode::FORBIDDEN,
            "cross-origin event mutations are forbidden",
        )
            .into_response();
    }
    let mut snapshot = state.workspace.write().await;
    let result = {
        let workspace = &*snapshot;
        match action.as_str() {
            "create" => request
                .event
                .as_ref()
                .ok_or_else(|| "create requires event fields".to_string())
                .and_then(|event| workspace.create_event(&document_id, &request.revision, event)),
            "update" => request
                .locator
                .as_ref()
                .zip(request.event.as_ref())
                .ok_or_else(|| "update requires locator and event fields".to_string())
                .and_then(|(locator, event)| {
                    workspace.update_event(&document_id, locator, &request.revision, event)
                }),
            "delete" => request
                .locator
                .as_ref()
                .ok_or_else(|| "delete requires an event locator".to_string())
                .and_then(|locator| {
                    workspace.delete_event(&document_id, locator, &request.revision)
                }),
            _ => return (StatusCode::NOT_FOUND, "unknown event action").into_response(),
        }
    };
    if let Err(error) = result {
        return (StatusCode::CONFLICT, error).into_response();
    }
    let (root, revision) = (snapshot.root().to_path_buf(), snapshot.revision() + 1);
    let mut refreshed = match WebWorkspace::load_with_revision(root, revision) {
        Ok(workspace) => workspace,
        Err(error) => return (StatusCode::INTERNAL_SERVER_ERROR, error).into_response(),
    };
    refreshed.inherit_derived_state(&snapshot);
    let selected = if action == "delete" {
        None
    } else {
        refreshed.event_key_after_mutation(
            &document_id,
            request.locator.as_ref(),
            request.event.as_ref(),
        )
    };
    let page = match selected.as_deref() {
        Some(selected) => refreshed.event_page_for_selection(selected),
        None => refreshed.event_page(None, None),
    };
    let events = match page {
        Ok(events) => events,
        Err(error) => return (StatusCode::INTERNAL_SERVER_ERROR, error).into_response(),
    };
    *snapshot = Arc::new(refreshed);
    let _ = state.changes.send(revision);
    drop(snapshot);
    state.html_cache.lock().await.clear();
    ([("x-plumb-revision", revision.to_string())], Json(events)).into_response()
}

fn same_origin(headers: &HeaderMap, public_origin: Option<&PublicOrigin>, listen_addr: Option<SocketAddr>) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return public_origin.is_none();
    };
    let Ok(origin) = origin
        .to_str()
        .ok()
        .and_then(|origin| PublicOrigin::from_str(origin).ok())
        .ok_or(())
    else {
        return false;
    };
    if let Some(addr) = listen_addr {
        if addr.ip().is_loopback()
            && origin.0.scheme() == "http"
            && origin.0.port_or_known_default() == Some(addr.port())
            && matches!(origin.0.host_str(), Some("localhost" | "127.0.0.1"))
        {
            return true;
        }
    }
    if let Some(public_origin) = public_origin {
        return origin.0 == public_origin.0;
    }
    let Some(host) = headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok())
    else {
        return false;
    };
    let authority = &origin.0[url::Position::BeforeHost..url::Position::AfterPort];
    origin.0.scheme() == "http" && authority.eq_ignore_ascii_case(host)
}

async fn graph(State(state): State<AppState>, RawQuery(raw_query): RawQuery) -> Response {
    let query = match parse_graph_query(raw_query.as_deref().unwrap_or_default()) {
        Ok(query) => query,
        Err(error) => return (StatusCode::BAD_REQUEST, error).into_response(),
    };
    match state
        .workspace
        .read()
        .await
        .graph_excluding(&query, state.exclude.as_deref())
    {
        Ok(graph) => Json(graph).into_response(),
        Err(error) => (StatusCode::INTERNAL_SERVER_ERROR, error).into_response(),
    }
}

fn parse_graph_query(raw: &str) -> Result<GraphQuery, String> {
    let mut query = GraphQuery::default();
    for (key, value) in url::form_urlencoded::parse(raw.as_bytes()) {
        match key.as_ref() {
            "current" => query.current = Some(value.into_owned()),
            "depth" => {
                query.depth = Some(
                    value
                        .parse()
                        .map_err(|_| "depth must be a non-negative integer".to_string())?,
                )
            }
            "limit" => {
                query.limit = Some(
                    value
                        .parse()
                        .map_err(|_| "limit must be a non-negative integer".to_string())?,
                )
            }
            "direction" => {
                query.direction = match value.as_ref() {
                    "incoming" => GraphDirection::Incoming,
                    "outgoing" => GraphDirection::Outgoing,
                    "both" => GraphDirection::Both,
                    _ => return Err("direction must be incoming, outgoing, or both".to_string()),
                }
            }
            "kinds" => query.kinds.extend(
                value
                    .split(',')
                    .filter(|kind| !kind.is_empty())
                    .map(str::to_string),
            ),
            _ => {}
        }
    }
    Ok(query)
}

#[derive(Deserialize)]
struct ItemHeadLocator {
    revision: String,
    start: usize,
    #[serde(default)]
    properties: bool,
}

impl ItemHeadLocator {
    fn part(&self) -> ItemSourcePart {
        if self.properties { ItemSourcePart::Properties } else { ItemSourcePart::Head }
    }
}

#[derive(Deserialize)]
struct SaveItemHead {
    #[serde(flatten)]
    locator: ItemHeadLocator,
    source: String,
}

async fn read_item_head(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    AxumQuery(locator): AxumQuery<ItemHeadLocator>,
) -> Response {
    if !state.allow_mutations {
        return (StatusCode::FORBIDDEN, "item editing is disabled for this server").into_response();
    }
    let Ok(revision) = locator.revision.parse() else {
        return (StatusCode::BAD_REQUEST, "invalid document revision").into_response();
    };
    let workspace = state.workspace.read().await.clone();
    match tokio::task::spawn_blocking(move || workspace.item_source(&id, revision, locator.start, locator.part())).await {
        Ok(Ok(source)) => ([(header::CACHE_CONTROL, "no-store")], Json(json!({"source": source}))).into_response(),
        Ok(Err(error)) => item_error_response(error),
        Err(error) => (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
    }
}

async fn save_item_head(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Json(request): Json<SaveItemHead>,
) -> Response {
    if !state.allow_mutations || !same_origin(&headers, state.public_origin.as_ref(), Some(state.listen_addr)) {
        return (StatusCode::FORBIDDEN, "item editing is disabled or the request is not same-origin").into_response();
    }
    let Ok(previous_revision) = request.locator.revision.parse() else {
        return (StatusCode::BAD_REQUEST, "invalid document revision").into_response();
    };
    let mut snapshot = state.workspace.clone().write_owned().await;
    let changes = state.changes.clone();
    let save_id = id.clone();
    let result = tokio::task::spawn_blocking(move || {
        let before = snapshot.revision();
        let result = Arc::make_mut(&mut snapshot).save_item_source(
            &save_id, previous_revision, request.locator.start, request.locator.part(), &request.source,
        );
        let workspace_revision = snapshot.revision();
        if workspace_revision != before {
            let _ = changes.send(workspace_revision);
        }
        result.map(|(revision, edits)| (revision, edits, workspace_revision))
    }).await;
    match result {
        Ok(Ok((revision, edits, workspace_revision))) => {
            if !edits.is_empty() {
                state.html_cache.lock().await.remove(&(id, previous_revision));
            }
            ([("x-plumb-revision", workspace_revision.to_string())], Json(json!({
                "revision": revision.to_string(), "changed": !edits.is_empty(), "changes": edits,
            }))).into_response()
        }
        Ok(Err(error)) => item_error_response(error),
        Err(error) => (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
    }
}

fn item_error_response(error: ItemMutationError) -> Response {
    match error {
        ItemMutationError::Unavailable => (StatusCode::NOT_FOUND, "item is not available").into_response(),
        ItemMutationError::Conflict => (StatusCode::CONFLICT, "the document changed on disk or in another editor; reopen the item before retrying").into_response(),
        ItemMutationError::InvalidSource(error) => (StatusCode::UNPROCESSABLE_ENTITY, error).into_response(),
        ItemMutationError::Io(error) => (StatusCode::INTERNAL_SERVER_ERROR, error).into_response(),
        ItemMutationError::WrittenButNotPublished(error) => (StatusCode::ACCEPTED, format!("Saved to disk, but the workspace could not publish this revision: {error}. Refresh before editing again.")).into_response(),
    }
}

async fn node_detail(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    AxumQuery(mut query): AxumQuery<crate::model::detail::DetailQuery>,
) -> Response {
    query.item_edit_targets &= state.allow_mutations;
    let workspace = state.workspace.read().await.clone();
    if workspace.document_path(&id).is_none() {
        return (StatusCode::NOT_FOUND, "unknown document").into_response();
    }
    match tokio::task::spawn_blocking(move || workspace.node_detail(&id, &query)).await {
        Ok(Ok(detail)) => Json(detail).into_response(),
        Ok(Err(error)) => (StatusCode::CONFLICT, error).into_response(),
        Err(error) => (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
    }
}

async fn note_api(State(state): State<AppState>, AxumPath(id): AxumPath<String>) -> Response {
    let workspace = state.workspace.read().await.clone();
    let note = match workspace.note(&id) {
        Ok(Some(note)) => note,
        Ok(None) => return (StatusCode::NOT_FOUND, "unknown note").into_response(),
        Err(error) => return (StatusCode::INTERNAL_SERVER_ERROR, error).into_response(),
    };
    let html = match cached_html(&state, &workspace, &id, note.revision).await {
        Ok(html) => html,
        Err(error) => return (StatusCode::INTERNAL_SERVER_ERROR, error).into_response(),
    };
    Json(json!({
        "id": note.id,
        "title": note.title,
        "path": note.path,
        "revision": note.revision,
        "location": note.location,
        "backlinks": note.backlinks,
        "html": html,
    }))
    .into_response()
}

async fn note_page(State(state): State<AppState>, AxumPath(id): AxumPath<String>) -> Response {
    let workspace = state.workspace.read().await.clone();
    let note = match workspace.note(&id) {
        Ok(Some(note)) => note,
        Ok(None) => return (StatusCode::NOT_FOUND, "unknown note").into_response(),
        Err(error) => return (StatusCode::INTERNAL_SERVER_ERROR, error).into_response(),
    };
    let html = match cached_html(&state, &workspace, &id, note.revision).await {
        Ok(html) => html,
        Err(error) => return (StatusCode::INTERNAL_SERVER_ERROR, error).into_response(),
    };
    let backlinks = render_backlinks(&workspace, &note.backlinks, "/note/", "");
    secure_html(render_note_page(
        &note.title,
        &note.path,
        &id,
        &html,
        &backlinks,
        "/",
        "/graph",
    ))
}

async fn cached_html(
    state: &AppState,
    workspace: &Arc<WebWorkspace>,
    id: &str,
    revision: i64,
) -> Result<String, String> {
    let key = (id.to_string(), revision);
    if let Some(html) = state.html_cache.lock().await.get(&key).cloned() {
        return Ok(html);
    }
    let workspace = Arc::clone(workspace);
    let id = id.to_string();
    let html = tokio::task::spawn_blocking(move || render_note_html(&workspace, &id))
        .await
        .map_err(|error| format!("HTML render task failed: {error}"))??;
    state.html_cache.lock().await.insert(key, html.clone());
    Ok(html)
}

async fn resource(
    State(state): State<AppState>,
    AxumPath((id, name)): AxumPath<(String, String)>,
    request: Request,
) -> Response {
    let record = match state.workspace.read().await.resource(&id) {
        Ok(record) => record.cloned(),
        Err(error) => return (StatusCode::INTERNAL_SERVER_ERROR, error).into_response(),
    };
    let Some(record) = record else {
        return (StatusCode::NOT_FOUND, "unknown resource").into_response();
    };
    if name != record.name {
        return (StatusCode::NOT_FOUND, "unknown resource").into_response();
    }
    let mut response = match ServeFile::new(&record.path).try_call(request).await {
        Ok(response) => response.into_response(),
        Err(_) => return (StatusCode::NOT_FOUND, "resource is unavailable").into_response(),
    };
    response.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response
}

async fn events(
    State(state): State<AppState>,
) -> Sse<impl tokio_stream::Stream<Item = Result<Event, std::convert::Infallible>>> {
    let stream = BroadcastStream::new(state.changes.subscribe()).filter_map(|result| {
        result.ok().map(|revision| {
            Ok(Event::default()
                .event("workspace")
                .data(revision.to_string()))
        })
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}

async fn app_js() -> Response {
    asset("application/javascript; charset=utf-8", APP_JS)
}

async fn agenda_state_js() -> Response {
    asset("application/javascript; charset=utf-8", AGENDA_STATE_JS)
}

async fn query_state_js() -> Response {
    asset("application/javascript; charset=utf-8", QUERY_STATE_JS)
}

async fn task_ui_js() -> Response {
    asset("application/javascript; charset=utf-8", TASK_UI_JS)
}

async fn task_context_js() -> Response {
    asset("application/javascript; charset=utf-8", TASK_CONTEXT_JS)
}

async fn task_sticky_js() -> Response {
    asset("application/javascript; charset=utf-8", TASK_STICKY_JS)
}

async fn task_tree_js() -> Response {
    asset("application/javascript; charset=utf-8", TASK_TREE_JS)
}

async fn focus_js() -> Response {
    asset("application/javascript; charset=utf-8", FOCUS_JS)
}

async fn revision_state_js() -> Response {
    asset("application/javascript; charset=utf-8", REVISION_STATE_JS)
}

async fn styles_css() -> Response {
    asset("text/css; charset=utf-8", STYLES_CSS)
}

async fn force_graph_js() -> Response {
    asset("application/javascript; charset=utf-8", FORCE_GRAPH_JS)
}

async fn force_graph_license() -> Response {
    asset("text/plain; charset=utf-8", FORCE_GRAPH_LICENSE)
}

async fn favicon() -> Response {
    asset("image/svg+xml", include_str!("../assets/favicon.svg"))
}

fn asset(content_type: &'static str, body: &'static str) -> Response {
    (
        [
            (header::CONTENT_TYPE, HeaderValue::from_static(content_type)),
            (
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
        ],
        body,
    )
        .into_response()
}

fn secure_html(html: String) -> Response {
    let mut response = Html(html).into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: https:; media-src 'self' https:; connect-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'",
        ),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn spawn_watcher(state: AppState) {
    tokio::spawn(async move {
        let root = state.workspace.read().await.root().to_path_buf();
        let (sender, mut receiver) = mpsc::unbounded_channel();
        let mut watcher = match notify::recommended_watcher(move |event| match event {
            Ok(event) if watch_event_affects_workspace(&event) => {
                let _ = sender.send(event.paths.into_iter().filter(|path| watch_path_affects_workspace(path)).collect::<Vec<_>>());
            }
            Ok(_) => {}
            Err(error) => eprintln!("plumb site serve: workspace watcher failed: {error}"),
        }) {
            Ok(watcher) => watcher,
            Err(error) => {
                eprintln!("plumb site serve: cannot create workspace watcher: {error}");
                return;
            }
        };
        if let Err(error) = watcher.watch(&root, RecursiveMode::Recursive) {
            eprintln!("plumb site serve: cannot watch workspace: {error}");
            return;
        }
        while let Some(mut changed_paths) = receiver.recv().await {
            tokio::time::sleep(Duration::from_millis(180)).await;
            while let Ok(paths) = receiver.try_recv() {
                changed_paths.extend(paths);
            }
            changed_paths.sort();
            changed_paths.dedup();
            let render_dependency_changed = changed_paths.iter().any(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "json")
            });
            let mut snapshot = state.workspace.write().await;
            let already_current = !changed_paths.is_empty() && changed_paths.iter().all(|path| {
                path.extension().is_some_and(|extension| extension == "plumb")
                    && snapshot.document_source_matches_disk(path)
            });
            if already_current {
                continue;
            }
            let revision = snapshot.revision() + 1;
            match WebWorkspace::load_with_revision(&root, revision) {
                Ok(mut workspace) => {
                    workspace.inherit_derived_state(&snapshot);
                    if let Err(error) =
                        workspace.graph_excluding(&GraphQuery::default(), state.exclude.as_deref())
                    {
                        eprintln!("plumb site serve: cannot apply graph exclusion: {error}");
                        continue;
                    }
                    if !render_dependency_changed && snapshot.has_same_documents(&workspace) {
                        continue;
                    }
                    *snapshot = Arc::new(workspace);
                    state.html_cache.lock().await.clear();
                    let _ = state.changes.send(revision);
                }
                Err(error) => eprintln!("plumb site serve: cannot refresh workspace: {error}"),
            }
        }
    });
}

fn watch_event_affects_workspace(event: &notify::Event) -> bool {
    matches!(
        event.kind,
        notify::EventKind::Create(_) | notify::EventKind::Modify(_) | notify::EventKind::Remove(_)
    ) && event.paths.iter().any(|path| watch_path_affects_workspace(path))
}

fn watch_path_affects_workspace(path: &std::path::Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension == "plumb" || extension == "json")
        || path.file_name().is_some_and(|name| name == ".ignore")
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use axum::body::{to_bytes, Body};
    use axum::http::{header, Request, StatusCode};
    use notify::event::{AccessKind, CreateKind, ModifyKind, RemoveKind};
    use notify::{Event, EventKind};
    use tokio::sync::{broadcast, Mutex, RwLock};
    use tower::ServiceExt;

    use super::*;

    #[test]
    fn workspace_watcher_ignores_reads_and_unrelated_files() {
        let read = Event::new(EventKind::Access(AccessKind::Read)).add_path("note.plumb".into());
        let rust = Event::new(EventKind::Modify(ModifyKind::Data(
            notify::event::DataChange::Any,
        )))
        .add_path("main.rs".into());

        assert!(!watch_event_affects_workspace(&read));
        assert!(!watch_event_affects_workspace(&rust));
    }

    #[test]
    fn workspace_watcher_accepts_plumb_content_changes() {
        let events = [
            Event::new(EventKind::Create(CreateKind::File)).add_path("new.plumb".into()),
            Event::new(EventKind::Modify(ModifyKind::Any)).add_path("note.plumb".into()),
            Event::new(EventKind::Remove(RemoveKind::File)).add_path("old.plumb".into()),
        ];

        assert!(events.iter().all(watch_event_affects_workspace));
        let ignore = Event::new(EventKind::Modify(ModifyKind::Any)).add_path(".ignore".into());
        assert!(watch_event_affects_workspace(&ignore));
        let bibliography =
            Event::new(EventKind::Modify(ModifyKind::Any)).add_path("library.json".into());
        assert!(watch_event_affects_workspace(&bibliography));
    }

    #[test]
    fn task_mutations_reject_cross_origin_browser_requests() {
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, HeaderValue::from_static("127.0.0.1:4242"));
        assert!(same_origin(&headers, None, Some("127.0.0.1:4242".parse().unwrap())));
        headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("http://127.0.0.1:4242"),
        );
        assert!(same_origin(&headers, None, Some("127.0.0.1:4242".parse().unwrap())));
        headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://example.test"),
        );
        assert!(!same_origin(&headers, None, Some("127.0.0.1:4242".parse().unwrap())));
        assert!(mutations_enabled(IpAddr::V4(Ipv4Addr::LOCALHOST), false));
        assert!(!mutations_enabled(IpAddr::V4(Ipv4Addr::UNSPECIFIED), false));
        assert!(mutations_enabled(IpAddr::V4(Ipv4Addr::UNSPECIFIED), true));
    }

    #[test]
    fn public_origin_validates_proxied_https_mutations() {
        let public = PublicOrigin::from_str("https://Example.test:443").unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, HeaderValue::from_static("127.0.0.1:3000"));
        assert!(!same_origin(&headers, Some(&public), None));

        headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://example.test"),
        );
        assert!(same_origin(&headers, Some(&public), None));
        headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://example.test:9162"),
        );
        assert!(!same_origin(&headers, Some(&public), None));

        assert!(PublicOrigin::from_str("https://example.test:9162").is_ok());
        for invalid in [
            "file:///tmp/site",
            "https://user@example.test",
            "https://example.test/path",
            "https://example.test/?query",
            "https://example.test/#fragment",
        ] {
            assert!(PublicOrigin::from_str(invalid).is_err(), "{invalid}");
        }
    }

    #[tokio::test]
    async fn item_head_http_guards_the_revision_source_and_origin() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("note.plumb");
        let source = "`# Heading\n   `- Original\n     continuation\n    `@ stable\n    `- Child\n   `- Sibling\n";
        std::fs::write(&path, source).unwrap();
        let workspace = WebWorkspace::load(root.path()).unwrap();
        let id = workspace.document_id(&path).unwrap().to_string();
        let note = workspace.note(&id).unwrap().unwrap();
        let revision = note.revision.to_string();
        let start = source.find("`- Original").unwrap();
        let endpoint = format!("/api/item-head/{id}");
        let read = format!("{endpoint}?revision={revision}&start={start}");
        let (changes, mut published) = broadcast::channel(4);
        let state = AppState {
            workspace: Arc::new(RwLock::new(Arc::new(workspace))),
            html_cache: Arc::new(Mutex::new(HashMap::new())),
            changes,
            current: None,
            exclude: None,
            allow_mutations: true,
            public_origin: None,
            listen_addr: "127.0.0.1:3000".parse().unwrap(),
        };
        let old = state.workspace.read().await.clone();
        let app = router(state.clone());
        let send = |revision: &str, source: &str, origin: &str| {
            Request::put(&endpoint).header(header::CONTENT_TYPE, "application/json").header(header::ORIGIN, origin)
                .body(Body::from(json!({"revision":revision, "start":start, "source":source}).to_string())).unwrap()
        };
        let good_origin = "http://127.0.0.1:3000";
        let response = app.clone().oneshot(Request::get(&read).body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let data: serde_json::Value = serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(data["source"], "`- Original\n  continuation");

        let locked = router(AppState { allow_mutations: false, ..state.clone() });
        assert_eq!(locked.clone().oneshot(Request::get(&read).body(Body::empty()).unwrap()).await.unwrap().status(), StatusCode::FORBIDDEN);
        assert_eq!(locked.oneshot(send(&revision, "`- Updated", good_origin)).await.unwrap().status(), StatusCode::FORBIDDEN);
        for (source, origin, expected) in [
            ("`- Updated", "https://other.test", StatusCode::FORBIDDEN),
            ("`- Invalid {", good_origin, StatusCode::UNPROCESSABLE_ENTITY),
            ("`- New\n `- Would alter children", good_origin, StatusCode::UNPROCESSABLE_ENTITY),
        ] {
            let response = app.clone().oneshot(send(&revision, source, origin)).await.unwrap();
            assert_eq!(response.status(), expected);
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
        let noop = app.clone().oneshot(send(&revision, "`- Original\n  continuation", good_origin)).await.unwrap();
        assert_eq!(noop.status(), StatusCode::OK);
        assert_eq!(published.try_recv(), Err(broadcast::error::TryRecvError::Empty));
        let saved = app.clone().oneshot(send(&revision, "`- Updated\n   new line", good_origin)).await.unwrap();
        assert_eq!(saved.status(), StatusCode::OK);
        assert_eq!(saved.headers()["x-plumb-revision"], "2");
        let saved: serde_json::Value = serde_json::from_slice(&to_bytes(saved.into_body(), 4096).await.unwrap()).unwrap();
        let next = saved["revision"].as_str().unwrap();
        assert_ne!(next, revision);
        assert_eq!(published.try_recv().unwrap(), 2);
        let old_head = "`- Original\n     continuation";
        let new_head = "`- Updated\n      new line";
        assert_eq!(saved["changes"][0], json!({
            "start": start, "end": start + old_head.len(),
            "byteDelta": new_head.len() as isize - old_head.len() as isize,
        }));
        let updated = source.replace(old_head, new_head);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), updated);
        assert_eq!(old.note(&id).unwrap().unwrap().revision.to_string(), revision);
        assert_eq!(app.clone().oneshot(send(&revision, "`- Stale", good_origin)).await.unwrap().status(), StatusCode::CONFLICT);

        let property_write = |revision: &str, source: &str, origin: &str| {
            Request::put(&endpoint).header(header::CONTENT_TYPE, "application/json").header(header::ORIGIN, origin)
                .body(Body::from(json!({"revision":revision, "start":start, "source":source, "properties": true}).to_string())).unwrap()
        };
        let property_read = format!("{endpoint}?revision={next}&start={start}&properties=true");
        let response = app.clone().oneshot(Request::get(property_read).body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let data: serde_json::Value = serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(data["source"], "");
        let noop = app.clone().oneshot(property_write(next, "", good_origin)).await.unwrap();
        assert_eq!(noop.status(), StatusCode::OK);
        let data: serde_json::Value = serde_json::from_slice(&to_bytes(noop.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(data["changes"], json!([]));
        assert_eq!(published.try_recv(), Err(broadcast::error::TryRecvError::Empty));
        for (revision, fragment, origin, status) in [
            (next, "`= custom data", "https://other.test", StatusCode::FORBIDDEN),
            (&revision, "`= custom data", good_origin, StatusCode::CONFLICT),
            (next, "`= custom data\n`@ changed", good_origin, StatusCode::UNPROCESSABLE_ENTITY),
        ] {
            assert_eq!(app.clone().oneshot(property_write(revision, fragment, origin)).await.unwrap().status(), status);
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), updated);
        let property = app.clone().oneshot(property_write(next, "`= custom data", good_origin)).await.unwrap();
        assert_eq!(property.status(), StatusCode::OK);
        assert_eq!(published.try_recv().unwrap(), 3);
        let changed: serde_json::Value = serde_json::from_slice(&to_bytes(property.into_body(), 4096).await.unwrap()).unwrap();
        let next = changed["revision"].as_str().unwrap();
        assert!(std::fs::read_to_string(&path).unwrap().contains("    `= custom data\n"));
        std::fs::write(&path, "`- External\n").unwrap();
        assert_eq!(app.clone().oneshot(send(next, "`- Would overwrite", good_origin)).await.unwrap().status(), StatusCode::CONFLICT);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "`- External\n");
        std::fs::remove_file(&path).unwrap();
        assert_eq!(app.oneshot(send(next, "`- Would recreate", good_origin)).await.unwrap().status(), StatusCode::CONFLICT);
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn indexed_resources_stream_full_partial_and_head_responses() {
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        let bytes = b"0123456789abcdefghijklmnopqrstuvwxyz";
        let file = root.join("media.mp4");
        std::fs::write(&file, bytes).unwrap();
        std::fs::write(root.join("note.plumb"), "`->{Media `\"media.mp4\" `+{embed}}\n").unwrap();
        let workspace = WebWorkspace::load(&root).unwrap();
        let record = workspace.resource_for_path(&file).unwrap().unwrap();
        let uri = format!("/resource/{}/{}", record.id, record.name);
        let (changes, _) = broadcast::channel(2);
        let app = router(AppState {
            workspace: Arc::new(RwLock::new(Arc::new(workspace))),
            html_cache: Arc::new(Mutex::new(HashMap::new())),
            changes,
            current: None,
            exclude: None,
            allow_mutations: true,
            public_origin: None,
            listen_addr: "127.0.0.1:3000".parse().unwrap(),
        });

        for (range, status, content_range, expected) in [
            (None, StatusCode::OK, None, bytes.as_slice()),
            (
                Some("bytes=3-7"),
                StatusCode::PARTIAL_CONTENT,
                Some("bytes 3-7/36"),
                &bytes[3..8],
            ),
            (
                Some("bytes=30-"),
                StatusCode::PARTIAL_CONTENT,
                Some("bytes 30-35/36"),
                &bytes[30..],
            ),
            (
                Some("bytes=-4"),
                StatusCode::PARTIAL_CONTENT,
                Some("bytes 32-35/36"),
                &bytes[32..],
            ),
        ] {
            let mut request = Request::get(&uri);
            if let Some(range) = range {
                request = request.header(header::RANGE, range);
            }
            let response = app
                .clone()
                .oneshot(request.body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), status);
            assert_eq!(response.headers()[header::CONTENT_TYPE], "video/mp4");
            assert_eq!(response.headers()[header::ACCEPT_RANGES], "bytes");
            assert_eq!(
                response.headers()[header::CONTENT_LENGTH],
                expected.len().to_string()
            );
            assert_eq!(
                response.headers()[header::X_CONTENT_TYPE_OPTIONS],
                "nosniff"
            );
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-cache");
            assert_eq!(
                response
                    .headers()
                    .get(header::CONTENT_RANGE)
                    .map(|value| value.to_str().unwrap()),
                content_range
            );
            assert_eq!(
                to_bytes(response.into_body(), 1024).await.unwrap().as_ref(),
                expected
            );
        }

        let response = app
            .clone()
            .oneshot(
                Request::get(&uri)
                    .header(header::RANGE, "bytes=36-")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(response.headers()[header::CONTENT_RANGE], "bytes */36");
        assert_eq!(response.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-cache");
        assert!(to_bytes(response.into_body(), 1024)
            .await
            .unwrap()
            .is_empty());

        let response = app
            .clone()
            .oneshot(Request::head(&uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "video/mp4");
        assert_eq!(response.headers()[header::CONTENT_LENGTH], "36");
        assert_eq!(response.headers()[header::ACCEPT_RANGES], "bytes");
        assert_eq!(response.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-cache");
        assert!(to_bytes(response.into_body(), 1024)
            .await
            .unwrap()
            .is_empty());

        for unavailable in [
            "/resource/unknown/media.mp4".to_string(),
            uri.replace("media.mp4", "wrong.mp4"),
        ] {
            let response = app
                .clone()
                .oneshot(Request::get(unavailable).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
        }
        std::fs::remove_file(&file).unwrap();
        let response = app
            .oneshot(Request::get(&uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn published_workspace_snapshots_do_not_change_existing_readers() {
        let root = temp_dir();
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("tasks.plumb");
        std::fs::write(&path, "`- First\n\n `+ task\n\n `@ first\n").unwrap();
        let shared = Arc::new(RwLock::new(Arc::new(
            WebWorkspace::load_with_revision(&root, 1).unwrap(),
        )));
        let old_reader = shared.read().await.clone();

        std::fs::write(&path, "`- Second\n\n `+ task\n\n `@ second\n").unwrap();
        let replacement = Arc::new(WebWorkspace::load_with_revision(&root, 2).unwrap());
        *shared.write().await = replacement;
        let new_reader = shared.read().await.clone();

        assert_eq!(old_reader.revision(), 1);
        assert!(!old_reader.document_source_matches_disk(&path));
        assert_eq!(new_reader.revision(), 2);
        assert!(new_reader.document_source_matches_disk(&path));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn web_cel_tags_http_queries_filter_graph_and_task_nodes() {
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("tasks.plumb"),
            concat!(
                "`= title Project\n`+ task\n`= tags project/xxx\n",
                "`- Child\n `+ task\n `= tags selected\n",
            ),
        )
        .unwrap();
        let (changes, _) = broadcast::channel(2);
        let app = router(AppState {
            workspace: Arc::new(RwLock::new(Arc::new(WebWorkspace::load(&root).unwrap()))),
            html_cache: Arc::new(Mutex::new(HashMap::new())),
            changes,
            current: None,
            exclude: None,
            allow_mutations: true,
            public_origin: None,
            listen_addr: "127.0.0.1:3000".parse().unwrap(),
        });
        for (view, expression, expected) in [
            ("graph", "tags.contains(\"project/xxx\")", 1),
            ("graph", "tags.contains(\"selected\")", 0),
            ("tasks", "tags.contains(\"project/xxx\")", 1),
            ("tasks", "tags.contains(\"missing\")", 0),
        ] {
            let body = json!({ "view": view, "filters": [expression], "presets": [] });
            let response = app
                .clone()
                .oneshot(
                    Request::post("/api/query")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(body.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{view}: {expression}");
            let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
            let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            let items = if view == "graph" {
                &value["graph"]["nodes"]
            } else {
                &value["tasks"]["tasks"]
            };
            assert_eq!(items.as_array().unwrap().len(), expected, "{value}");
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn web_routes_restore_views_and_execute_structured_queries() {
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("tasks.plumb"),
            "`- Ready task\n\n `+ task\n\n `@ ready\n",
        )
        .unwrap();
        let (changes, _) = broadcast::channel(2);
        let state = AppState {
            workspace: Arc::new(RwLock::new(Arc::new(WebWorkspace::load(&root).unwrap()))),
            html_cache: Arc::new(Mutex::new(HashMap::new())),
            changes,
            current: None,
            exclude: None,
            allow_mutations: true,
            public_origin: None,
            listen_addr: "127.0.0.1:3000".parse().unwrap(),
        };
        let app = router(state);

        let root_response = app
            .clone()
            .oneshot(Request::get("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(root_response.status(), StatusCode::PERMANENT_REDIRECT);
        assert_eq!(root_response.headers()[header::LOCATION], "/graph");
        for path in [
            "/graph?preset=connected",
            "/tasks?preset=ready",
            "/agenda",
            "/agenda-state.js",
            "/task-ui.js",
            "/task-tree.js",
            "/task-sticky.js",
            "/task-context.js",
            "/focus.js",
        ] {
            let response = app
                .clone()
                .oneshot(Request::get(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{path}");
        }

        let response = app
            .clone()
            .oneshot(Request::get("/api/events").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["events"].as_array().unwrap().len(), 0);
        assert_eq!(value["documents"].as_array().unwrap().len(), 1);

        let response = app.clone().oneshot(
            Request::post("/api/query")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"view":"tasks","presets":["ready"],"query":"Ready","sort":["source"],"traversal":{}}"#))
                .unwrap(),
        ).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["view"], "tasks");
        assert_eq!(value["tasks"]["tasks"].as_array().unwrap().len(), 1);

        let response = app
            .clone()
            .oneshot(
                Request::post("/api/query")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"view":"graph","query":"zzzznonexistent"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["graph"]["nodes"].as_array().unwrap().len(), 1);
        assert!(value["visibleNodes"].as_array().unwrap().is_empty());
        assert_eq!(value["revision"], value["graph"]["revision"]);
        let cached_query = json!({ "view": "graph", "graphRevision": value["revision"] });
        let response = app
            .clone()
            .oneshot(
                Request::post("/api/query")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(cached_query.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(value["graph"].is_null());
        assert_eq!(value["visibleNodes"].as_array().unwrap().len(), 1);
        assert_eq!(value["complete"], true);

        let response = app
            .clone()
            .oneshot(
                Request::get("/api/task-candidates")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["tasks"].as_array().unwrap().len(), 1);

        let response = app
            .clone()
            .oneshot(
                Request::get("/api/task-candidates?query=missing&limit=1")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(value["tasks"].as_array().unwrap().is_empty());

        let response = app.clone().oneshot(
            Request::post("/api/query")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"view":"tasks","filters":["title.contains('Ready')","state == 'ready'"],"traversal":{}}"#))
                .unwrap(),
        ).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["tasks"]["tasks"].as_array().unwrap().len(), 1);

        let legacy = app
            .clone()
            .oneshot(Request::get("/api/tasks").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(legacy.status(), StatusCode::NOT_FOUND);

        let response = app
            .clone()
            .oneshot(
                Request::post("/api/query")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"view":"tasks","limit":100,"traversal":{}}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let tasks: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let document = &tasks["tasks"]["documents"][0];
        let request = json!({
            "revision": document["revision"],
            "task": {
                "title": "Created from API", "created": null, "due": null,
                "wait": null, "recur": null, "prev": null, "depends": [], "priority": 3
            },
            "placement": { "parent": null, "after": null }
        });
        let response = app
            .clone()
            .oneshot(
                Request::post(format!(
                    "/api/task/{}/create",
                    document["id"].as_str().unwrap()
                ))
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::HOST, "127.0.0.1:4242")
                .header(header::ORIGIN, "http://127.0.0.1:4242")
                .body(Body::from(request.to_string()))
                .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert_eq!(response.headers()["x-plumb-revision"], "2");
        assert!(to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .is_empty());
        let source = std::fs::read_to_string(root.join("tasks.plumb")).unwrap();
        assert!(source.contains("Created from API"));
        assert!(source.contains("`= priority 3"), "{source}");

        let response = app
            .oneshot(
                Request::post("/api/query")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"view":"tasks","filter":"title","traversal":{}}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["source"], "custom");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn anonymous_focus_handoff_projects_filtered_selection_and_rejects_stale_revision() {
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("tasks.plumb");
        std::fs::write(&path, "`- Target\n `+ task\n`- Neighbor\n `+ task\n `@ neighbor\n").unwrap();
        let workspace = WebWorkspace::load_with_revision(&root, 1).unwrap();
        let task = workspace.tasks().unwrap().tasks.into_iter().find(|task| task.title == "Target").unwrap();
        let shared = Arc::new(RwLock::new(Arc::new(workspace)));
        let (changes, _) = broadcast::channel(4);
        let app = router(AppState {
            workspace: shared.clone(), html_cache: Arc::new(Mutex::new(HashMap::new())),
            changes, current: None, exclude: None, allow_mutations: true,
            public_origin: None, listen_addr: "127.0.0.1:4242".parse().unwrap(),
        });
        let mut revision = task.revision.clone();
        for action in ["focus", "focus", "unfocus", "unfocus"] {
            let response = app.clone().oneshot(
                Request::post(format!("/api/task/{}/{action}", task.document_id))
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::HOST, "127.0.0.1:4242")
                    .header(header::ORIGIN, "http://127.0.0.1:4242")
                    .body(Body::from(json!({"revision": revision, "locator": task.locator}).to_string())).unwrap()
            ).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let response: serde_json::Value = serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
            let retained = &response["retainedTask"];
            assert_eq!(retained["key"], task.key);
            assert_eq!(retained["locator"]["kind"], "offset");
            revision = retained["revision"].as_str().unwrap().to_owned();
            let response = app.clone().oneshot(
                Request::post("/api/query").header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(json!({"view":"tasks", "filter":"focused", "selectedTask":task.key,
                        "selectedTaskRevision":revision, "limit":1}).to_string())).unwrap()
            ).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let response: serde_json::Value = serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
            assert_eq!(response["tasks"]["selectedTask"]["title"], "Target");
            assert_eq!(response["tasks"]["selectedTask"]["revision"], revision);
            assert_eq!(response["tasks"]["selectedInResults"], action == "focus");
            assert_eq!(response["tasks"]["tasks"].as_array().unwrap().len(), usize::from(action == "focus"));
        }
        assert!(!std::fs::read_to_string(&path).unwrap().contains("`@ target"));
        std::fs::write(&path, "`- Replacement\n `+ task\n").unwrap();
        {
            let mut snapshot = shared.write().await;
            Arc::make_mut(&mut snapshot).refresh_document(&path, 9).unwrap();
        }
        let response = app.oneshot(
            Request::post("/api/query").header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({"view":"tasks", "selectedTask":task.key,
                    "selectedTaskRevision":revision}).to_string())).unwrap()
        ).await.unwrap();
        let response: serde_json::Value = serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert!(response["tasks"]["selectedTask"].is_null());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn task_query_preserves_focus_actions_without_a_web_next_view() {
        let root = temp_dir();
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("tasks.plumb");
        std::fs::write(
            &path,
            concat!(
                "`- In flight\n\n `+ task\n\n `@ in-flight\n\n `= focused 2026-09-18T09:00:00+08:00--\n",
                "`- Ready one\n\n `+ task\n\n `@ ready-one\n\n `= priority 3\n",
                "`- Ready two\n\n `+ task\n\n `@ ready-two\n\n `= priority 2\n",
                "`- Ready three\n\n `+ task\n\n `@ ready-three\n\n `= priority 1\n",
                "`- Ready four\n\n `+ task\n\n `@ ready-four\n",
            ),
        )
        .unwrap();
        let workspace = WebWorkspace::load(&root).unwrap();
        let document_id = workspace
            .document_id(root.join("tasks.plumb"))
            .unwrap()
            .to_string();
        let revision = workspace
            .tasks()
            .unwrap()
            .tasks
            .iter()
            .find(|task| task.id.as_deref() == Some("ready-one"))
            .unwrap()
            .revision
            .clone();
        let (changes, _) = broadcast::channel(4);
        let app = router(AppState {
            workspace: Arc::new(RwLock::new(Arc::new(workspace))),
            html_cache: Arc::new(Mutex::new(HashMap::new())),
            changes,
            current: None,
            exclude: None,
            allow_mutations: true,
            public_origin: None,
            listen_addr: "127.0.0.1:3000".parse().unwrap(),
        });

        let query = |body: &'static str| {
            Request::post("/api/query")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body))
                .unwrap()
        };
        let response = app
            .clone()
            .oneshot(query(r#"{"view":"next","traversal":{}}"#))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);

        // Cross-origin focus requests are refused before any edit.
        let focus_body = json!({
            "revision": revision,
            "locator": { "kind": "id", "id": "ready-one" },
        })
        .to_string();
        let response = app
            .clone()
            .oneshot(
                Request::post(format!("/api/task/{document_id}/focus"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::HOST, "127.0.0.1:4242")
                    .header(header::ORIGIN, "https://example.test")
                    .body(Body::from(focus_body.clone()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);

        // Same-origin focus writes one open interval.
        let response = app
            .clone()
            .oneshot(
                Request::post(format!("/api/task/{document_id}/focus"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::HOST, "127.0.0.1:4242")
                    .header(header::ORIGIN, "http://127.0.0.1:4242")
                    .body(Body::from(focus_body.clone()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert_eq!(response.headers()["x-plumb-revision"], "2");
        let source = std::fs::read_to_string(&path).unwrap();
        assert!(source.contains("`= focused "), "{source}");
        assert_eq!(source.matches("`= focused").count(), 2, "{source}");

        // The stale revision is now rejected instead of overwriting the file.
        let response = app
            .clone()
            .oneshot(
                Request::post(format!("/api/task/{document_id}/unfocus"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::HOST, "127.0.0.1:4242")
                    .header(header::ORIGIN, "http://127.0.0.1:4242")
                    .body(Body::from(focus_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), source);

        // A refreshed unfocus closes the interval.
        let refreshed = app
            .clone()
            .oneshot(query(r#"{"view":"tasks","limit":100,"traversal":{}}"#))
            .await
            .unwrap();
        let body = to_bytes(refreshed.into_body(), usize::MAX).await.unwrap();
        let tasks: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let focused = tasks["tasks"]["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|task| task["id"] == "ready-one")
            .unwrap();
        let response = app
            .clone()
            .oneshot(
                Request::post(format!("/api/task/{document_id}/unfocus"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::HOST, "127.0.0.1:4242")
                    .header(header::ORIGIN, "http://127.0.0.1:4242")
                    .body(Body::from(
                        json!({ "revision": focused["revision"], "locator": focused["locator"] })
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        let response = app
            .clone()
            .oneshot(query(r#"{"view":"tasks","traversal":{}}"#))
            .await
            .unwrap();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let tasks = value["tasks"]["tasks"].as_array().unwrap();
        assert_eq!(
            tasks.iter().filter(|task| task["focused"] == true).count(),
            1
        );
        assert_eq!(tasks[0]["id"], "in-flight");
        let unfocused = tasks.iter().find(|task| task["id"] == "ready-one").unwrap();
        assert_eq!(unfocused["focused"], false);
        assert_eq!(unfocused["focusIntervals"].as_array().unwrap().len(), 1);
        // Unknown actions keep their 404 contract.
        let response = app
            .oneshot(
                Request::post(format!("/api/task/{document_id}/explode"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::HOST, "127.0.0.1:4242")
                    .header(header::ORIGIN, "http://127.0.0.1:4242")
                    .body(Body::from(json!({ "revision": "1" }).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        std::fs::remove_dir_all(root).unwrap();
    }

    fn temp_dir() -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        std::env::temp_dir().join(format!(
            "plumb-web-server-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ))
    }
}
