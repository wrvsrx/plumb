use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use cel::{Context, Program, Value};
use chrono::{Local, SecondsFormat};
use plumb_semantics::{TaskRecord, TaskStatus};
use plumb_workspace::{
    apply_document_edit, display_workspace_path as display_path, load_bibliography, normalize,
    scan_workspace_files, search_score, sort_task_records_by, ApplyDocumentEditError,
    BatchIndexOptions, DocumentEntry, EventEditError, EventInput, ResolvedTarget, SearchRecordKind,
    SqliteSemanticStore, TaskAuthoringError, TaskAuthoringInput, TaskPageQuery, TaskPageQueryError,
    TaskPlacement, TaskSelection, TaskQueryFilter, TaskQueryFilterGroup, TaskRef, TaskSortFacts, TaskSortOrder,
    Workspace, WorkspaceEvent, WorkspaceEventCursor, WorkspaceOperationError, WorkspaceTask,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebTaskSelection {
    pub key: String,
    pub revision: String,
    pub locator: WebTaskLocator,
}

/// Internal proof, published only after the refreshed snapshot matches this source.
#[derive(Debug)]
pub struct RetainedFocusTask {
    pub offset: usize,
    pub source: String,
}

pub(crate) mod detail;
pub(crate) use mutations::ItemMutationError;
mod mutations;
mod query;

use query::{assign_task_parents, propagate_task_priorities, sort_task_tree, task_source_order};

const DEFAULT_GRAPH_LIMIT: usize = 2_000;
const MAX_GRAPH_LIMIT: usize = 20_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceLocation {
    pub path: String,
    pub start: usize,
    pub end: usize,
}

impl SourceLocation {
    fn new(root: &Path, path: &Path, range: Range<usize>) -> Self {
        Self {
            path: display_path(root, path),
            start: range.start,
            end: range.end,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphNode {
    pub id: String,
    pub title: String,
    pub path: Option<String>,
    pub location: Option<SourceLocation>,
    pub unresolved: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphEdge {
    pub id: String,
    pub source: String,
    pub target: String,
    pub kind: String,
    pub target_fragment: Option<String>,
    pub location: SourceLocation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphSnapshot {
    pub revision: u64,
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
    pub complete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphPresentation {
    pub revision: u64,
    pub graph: Option<GraphSnapshot>,
    pub visible_nodes: Vec<String>,
    pub complete: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum GraphDirection {
    Incoming,
    Outgoing,
    #[default]
    Both,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct GraphQuery {
    pub current: Option<String>,
    pub depth: Option<usize>,
    #[serde(default)]
    pub direction: GraphDirection,
    #[serde(default)]
    pub kinds: Vec<String>,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteDocument {
    pub id: String,
    pub title: String,
    pub path: String,
    pub revision: i64,
    pub location: SourceLocation,
    pub source: String,
    pub backlinks: Vec<SourceLocation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum WebTaskLocator {
    Document,
    Id { id: String },
    Offset { offset: usize },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebTask {
    pub context: Vec<plumb_semantics::NodeAncestor>,
    pub source_start: usize,
    pub ancestry: Vec<String>,
    pub matched: bool,
    pub key: String,
    pub document_id: String,
    pub title: String,
    pub path: String,
    pub revision: String,
    pub id: Option<String>,
    pub locator: WebTaskLocator,
    pub state: String,
    pub created: Option<String>,
    pub due: Option<String>,
    pub priority: Option<i32>,
    pub effective_priority: i32,
    pub wait: Option<String>,
    pub done: Option<String>,
    pub canceled: Option<String>,
    pub focused: bool,
    pub focused_since: Option<String>,
    pub focus_intervals: Vec<WebFocusInterval>,
    /// All-time allocated event duration; null means accounting is incomplete.
    pub time_spent_seconds: Option<f64>,
    pub recur: Option<String>,
    pub prev: Option<String>,
    pub prev_on: Option<String>,
    pub depends: Vec<String>,
    pub depends_on: Vec<String>,
    pub directly_blocking: Vec<String>,
    pub blocked: bool,
    pub actionable: bool,
    pub wait_reasons: Vec<String>,
    pub depth: usize,
    pub parent_key: Option<String>,
    pub location: SourceLocation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebFocusInterval {
    pub start: String,
    pub end: Option<String>,
}

/// Focus history projected for display. The document stays authoritative.
pub fn web_focus_intervals(task: &TaskRecord) -> Vec<WebFocusInterval> {
    task.focused
        .intervals
        .iter()
        .map(|interval| WebFocusInterval {
            start: interval.start.clone(),
            end: interval.end.clone(),
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskSnapshot {
    pub revision: u64,
    pub tasks: Vec<WebTask>,
    pub documents: Vec<WebTaskDocument>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebTaskDocument {
    pub id: String,
    pub path: String,
    pub revision: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebTaskInput {
    pub title: String,
    pub created: Option<String>,
    pub due: Option<String>,
    pub wait: Option<String>,
    pub recur: Option<String>,
    pub prev: Option<WebTaskReferenceInput>,
    #[serde(default)]
    pub depends: Vec<WebTaskReferenceInput>,
    pub priority: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebTaskReferenceInput {
    pub document_id: String,
    pub locator: WebTaskLocator,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct WebTaskPlacement {
    pub parent: Option<WebTaskLocator>,
    pub after: Option<WebTaskLocator>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebEventLocator {
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebEvent {
    pub key: String,
    pub document_id: String,
    pub path: String,
    pub revision: String,
    pub title: String,
    pub details: String,
    pub id: Option<String>,
    pub date: Option<String>,
    pub timezone: Option<String>,
    pub when: Option<String>,
    pub at: Option<String>,
    pub start: Option<String>,
    pub end: Option<String>,
    pub tasks: Vec<String>,
    pub depth: usize,
    pub locator: WebEventLocator,
    pub location: SourceLocation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventSnapshot {
    pub revision: u64,
    pub events: Vec<WebEvent>,
    pub documents: Vec<WebEventDocument>,
    pub earlier_cursor: Option<String>,
    pub later_cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebEventDocument {
    pub id: String,
    pub path: String,
    pub revision: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebEventInput {
    pub title: String,
    pub at: Option<String>,
    pub start: Option<String>,
    pub end: Option<String>,
    #[serde(default)]
    pub tasks: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum WebView {
    #[default]
    Graph,
    Tasks,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum QuerySort {
    #[default]
    Source,
    Priority,
    Due,
    Relevance,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryPreset {
    pub id: &'static str,
    pub label: &'static str,
    pub expression: &'static str,
    pub group: Option<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct WebQuery {
    pub selected_task: Option<String>,
    pub selected_task_revision: Option<String>,
    #[serde(default)]
    pub view: WebView,
    #[serde(default)]
    pub query: String,
    #[serde(default)]
    pub presets: Vec<String>,
    #[serde(default)]
    pub filter: String,
    #[serde(default)]
    pub filters: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_sort_keys")]
    pub sort: Vec<QuerySort>,
    pub limit: Option<usize>,
    pub cursor: Option<String>,
    pub graph_revision: Option<u64>,
    #[serde(default)]
    pub retained_documents: Vec<String>,
    #[serde(default)]
    pub traversal: GraphQuery,
}

fn deserialize_sort_keys<'de, D>(deserializer: D) -> Result<Vec<QuerySort>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum SortInput {
        One(QuerySort),
        Many(Vec<QuerySort>),
    }
    Ok(match SortInput::deserialize(deserializer)? {
        SortInput::One(sort) => vec![sort],
        SortInput::Many(sorts) => sorts,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryFailure {
    pub source: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskQuerySnapshot {
    pub selected_task: Option<WebTask>,
    pub selected_in_results: bool,
    pub revision: u64,
    pub tasks: Vec<WebTask>,
    pub all_tasks: Vec<WebTaskCandidate>,
    pub complete: bool,
    pub next_cursor: Option<String>,
    pub documents: Vec<WebTaskDocument>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebTaskCandidate {
    pub key: String,
    pub document_id: String,
    pub title: String,
    pub path: String,
    pub revision: String,
    pub id: Option<String>,
    pub locator: WebTaskLocator,
    pub depth: usize,
    pub parent_key: Option<String>,
}

pub const TASK_PRESETS: &[QueryPreset] = &[
    QueryPreset {
        id: "ready",
        label: "Ready",
        expression: "state == 'ready'",
        group: Some("state"),
    },
    QueryPreset {
        id: "waiting",
        label: "Waiting",
        expression: "state == 'waiting'",
        group: Some("state"),
    },
    QueryPreset {
        id: "blocked",
        label: "Blocked",
        expression: "state == 'blocked'",
        group: Some("state"),
    },
    QueryPreset {
        id: "done",
        label: "Done",
        expression: "state == 'done'",
        group: Some("state"),
    },
    QueryPreset {
        id: "canceled",
        label: "Canceled",
        expression: "state == 'canceled'",
        group: Some("state"),
    },
    QueryPreset {
        id: "conflicted",
        label: "Conflicted",
        expression: "state == 'conflicted'",
        group: Some("state"),
    },
];

pub const GRAPH_PRESETS: &[QueryPreset] = &[
    QueryPreset {
        id: "connected",
        label: "Connected",
        expression: "degree > 0",
        group: Some("connection"),
    },
    QueryPreset {
        id: "orphans",
        label: "Orphans",
        expression: "degree == 0 && !unresolved",
        group: Some("connection"),
    },
    QueryPreset {
        id: "unresolved",
        label: "Unresolved",
        expression: "unresolved",
        group: Some("connection"),
    },
    QueryPreset {
        id: "has-tasks",
        label: "Has tasks",
        expression: "task_count > 0",
        group: None,
    },
    QueryPreset {
        id: "has-open-tasks",
        label: "Has open tasks",
        expression: "open_task_count > 0",
        group: None,
    },
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceRecord {
    pub id: String,
    pub path: PathBuf,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct WebWorkspace {
    root: PathBuf,
    workspace: Workspace,
    index_store: Option<SqliteSemanticStore>,
    documents: im::OrdMap<PathBuf, Arc<SourceDocument>>,
    revision: u64,
    document_ids: Arc<BTreeMap<PathBuf, String>>,
    paths_by_document_id: Arc<HashMap<String, PathBuf>>,
    titles: im::HashMap<PathBuf, String>,
    resource_index: Arc<OnceLock<Result<ResourceIndex, String>>>,
}

#[derive(Debug)]
struct SourceDocument {
    revision: i64,
    source: Arc<str>,
    #[cfg(test)]
    generation_reused: bool,
    #[cfg(test)]
    materializations: std::sync::atomic::AtomicUsize,
}

#[derive(Clone, Debug, Default)]
struct ResourceIndex {
    resources: im::OrdMap<PathBuf, ResourceRecord>,
    resources_by_id: im::HashMap<String, PathBuf>,
    references: im::OrdMap<PathBuf, usize>,
    source_paths: im::OrdMap<PathBuf, im::OrdSet<PathBuf>>,
}

impl WebWorkspace {
    pub fn load(root: impl AsRef<Path>) -> Result<Self, String> {
        Self::load_with_revision(root, 1)
    }

    pub fn load_with_revision(root: impl AsRef<Path>, revision: u64) -> Result<Self, String> {
        let root = normalize(root.as_ref());
        if !root.is_dir() {
            return Err(format!(
                "workspace root is not a directory: {}",
                root.display()
            ));
        }
        let paths = scan_workspace_files(&root).into_result()?;
        let cache_path = web_semantic_cache_path(&root);
        if let Some(parent) = cache_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("cannot create Web cache directory: {error}"))?;
        }
        let index_store = SqliteSemanticStore::open(&cache_path)
            .or_else(|_| SqliteSemanticStore::open_in_memory())
            .map_err(|error| format!("cannot open Web semantic cache: {error}"))?;
        let mut index_workspace = Workspace::with_sqlite_store(index_store.clone());
        let batch = index_workspace
            .index_disk_files(
                &paths,
                BatchIndexOptions {
                    prune_missing: true,
                    retain_sources: true,
                },
                |path| file_revision(path).unwrap_or(0),
                || false,
            )
            .map_err(|error| error.to_string())?;
        if !batch.is_complete() {
            return Err(batch
                .failures
                .iter()
                .map(|failure| {
                    format!(
                        "cannot read {}: {}",
                        failure.path.display(),
                        failure.message
                    )
                })
                .collect::<Vec<_>>()
                .join("\n"));
        }
        let mut documents = im::OrdMap::new();
        for document in batch.documents {
            #[cfg(not(test))]
            let _ = document.cache_hit;
            documents.insert(
                document.path,
                Arc::new(SourceDocument {
                    revision: document.revision,
                    source: document
                        .source
                        .expect("Web batch indexing retains source text"),
                    #[cfg(test)]
                    generation_reused: document.cache_hit,
                    #[cfg(test)]
                    materializations: Default::default(),
                }),
            );
        }

        let query_store = index_store
            .readonly_snapshot()
            .map_err(|error| error.to_string())?;
        Self::from_snapshot(
            root,
            Workspace::with_sqlite_store(query_store),
            Some(index_store),
            documents,
            revision,
        )
    }

    pub fn from_workspace(
        root: impl AsRef<Path>,
        workspace: Workspace,
        revision: u64,
    ) -> Result<Self, String> {
        let documents = workspace
            .documents()
            .map(|entry| {
                (
                    entry.path.clone(),
                    Arc::new(SourceDocument {
                        revision: entry.revision,
                        source: Arc::from(entry.parsed.source()),
                        #[cfg(test)]
                        generation_reused: false,
                        #[cfg(test)]
                        materializations: Default::default(),
                    }),
                )
            })
            .collect();
        Self::from_snapshot(root, workspace, None, documents, revision)
    }

    fn from_snapshot(
        root: impl AsRef<Path>,
        mut workspace: Workspace,
        index_store: Option<SqliteSemanticStore>,
        documents: im::OrdMap<PathBuf, Arc<SourceDocument>>,
        revision: u64,
    ) -> Result<Self, String> {
        let root = normalize(root.as_ref());
        if !root.is_dir() {
            return Err(format!(
                "workspace root is not a directory: {}",
                root.display()
            ));
        }
        // Web writes follow the same root editing policy as LSP and CLI.
        let config = plumb_workspace::WorkspaceConfig::load(&root, &[])?;
        workspace.set_editing_settings(&root, config.editing);

        let note_records = workspace
            .search_records(
                &root,
                Some(SearchRecordKind::Note),
                "",
                usize::MAX,
                Local::now().fixed_offset(),
            )
            .map_err(|error| error.to_string())?
            .value
            .items;
        let valid_paths = note_records
            .iter()
            .filter(|record| documents.contains_key(&record.path))
            .map(|record| record.path.clone())
            .collect::<Vec<_>>();
        let document_ids = valid_paths
            .iter()
            .map(|path| (path.clone(), opaque_id("d", &display_path(&root, path))))
            .collect::<BTreeMap<_, _>>();
        let paths_by_document_id = document_ids
            .iter()
            .map(|(path, id)| (id.clone(), path.clone()))
            .collect();
        let titles = note_records
            .into_iter()
            .filter(|record| documents.contains_key(&record.path))
            .map(|record| (record.path, record.title))
            .collect();

        Ok(Self {
            root,
            workspace,
            index_store,
            documents,
            revision,
            document_ids: Arc::new(document_ids),
            paths_by_document_id: Arc::new(paths_by_document_id),
            titles,
            resource_index: Arc::new(OnceLock::new()),
        })
    }

    pub(crate) fn inherit_derived_state(&mut self, previous: &Self) {
        self.workspace.inherit_derived_state(&previous.workspace);
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn document_id(&self, path: impl AsRef<Path>) -> Option<&str> {
        self.document_ids
            .get(&normalize(path.as_ref()))
            .map(String::as_str)
    }

    pub fn document_path(&self, id: &str) -> Option<&Path> {
        self.paths_by_document_id.get(id).map(PathBuf::as_path)
    }

    pub(crate) fn document_revision(&self, id: &str) -> Option<i64> {
        self.documents.get(self.document_path(id)?).map(|doc| doc.revision)
    }

    pub fn resource(&self, id: &str) -> Result<Option<&ResourceRecord>, String> {
        let index = self.resource_index()?;
        let Some(path) = index.resources_by_id.get(id) else {
            return Ok(None);
        };
        Ok(index.resources.get(path))
    }

    pub fn resource_for_path(
        &self,
        path: impl AsRef<Path>,
    ) -> Result<Option<&ResourceRecord>, String> {
        Ok(self
            .resource_index()?
            .resources
            .get(&normalize(path.as_ref())))
    }

    pub fn refresh_document(
        &mut self,
        path: impl AsRef<Path>,
        revision: u64,
    ) -> Result<(), String> {
        let path = normalize(path.as_ref());
        if !self.document_ids.contains_key(&path) {
            return Err(format!("document is not indexed: {}", path.display()));
        }
        let source = std::fs::read_to_string(&path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        let file_revision = file_revision(&path).unwrap_or(0);
        let index_store = self
            .index_store
            .as_ref()
            .ok_or_else(|| "Web workspace has no persistent index".to_string())?;
        let mut index_workspace = Workspace::with_sqlite_store(index_store.clone());
        index_workspace
            .insert_disk(&path, file_revision, source.clone())
            .map_err(|error| format!("cannot index {}: {error}", path.display()))?;
        let stored = index_store
            .document(&path)
            .map_err(|error| error.to_string())?
            .filter(|document| document.valid)
            .ok_or_else(|| format!("updated document is invalid: {}", path.display()))?;
        let document = SourceDocument {
            revision: file_revision,
            source: Arc::from(source),
            #[cfg(test)]
            generation_reused: false,
            #[cfg(test)]
            materializations: Default::default(),
        };
        let workspace = self.workspace.with_updated_store(
            index_store
                .readonly_snapshot()
                .map_err(|error| error.to_string())?,
        );
        let resource_index = if let Some(Ok(index)) = self.resource_index.get() {
            let mut index = index.clone();
            let inputs = self.resource_paths_for_document(&workspace, &path)?;
            index.replace_source(&self.root, &path, inputs);
            OnceLock::from(Ok(index))
        } else {
            OnceLock::new()
        };
        self.documents.insert(path.clone(), Arc::new(document));
        self.workspace = workspace;
        self.revision = revision;
        self.titles.insert(path, stored.title);
        self.resource_index = Arc::new(resource_index);
        Ok(())
    }

    pub fn document_source_matches_disk(&self, path: impl AsRef<Path>) -> bool {
        let path = normalize(path.as_ref());
        let Some(document) = self.documents.get(&path) else {
            return false;
        };
        std::fs::read_to_string(path).is_ok_and(|source| source == document.source.as_ref())
    }

    pub fn resources(&self) -> Result<impl Iterator<Item = &ResourceRecord>, String> {
        Ok(self.resource_index()?.resources.values())
    }

    pub fn tasks(&self) -> Result<TaskSnapshot, String> {
        self.task_snapshot(None, true)
    }

    fn task_snapshot(
        &self,
        retained: Option<&BTreeSet<(String, usize)>>,
        include_relations: bool,
    ) -> Result<TaskSnapshot, String> {
        let now = Local::now().fixed_offset();
        let records = self
            .workspace
            .search_records(
                &self.root,
                Some(SearchRecordKind::Task),
                "",
                usize::MAX,
                now,
            )
            .map_err(|error| error.to_string())?
            .value;
        let durations = self.workspace.task_durations_for(
            records
                .items
                .iter()
                .filter(|record| {
                    retained.is_none_or(|retained| {
                        retained.contains(&(record.relative_path.clone(), record.range.start))
                    })
                })
                .map(|record| plumb_workspace::AgendaItem {
                    path: record.path.clone(),
                    id: record.id.clone(),
                }),
        )?;
        let mut tasks = Vec::new();
        for record in records.items {
            if retained.is_some_and(|retained| {
                !retained.contains(&(record.relative_path.clone(), record.range.start))
            }) {
                continue;
            }
            let Some(document_id) = self.document_id(&record.path).map(str::to_string) else {
                continue;
            };
            let Some(state) = record.task_state.map(|state| state.as_str()) else {
                continue;
            };
            let Some(task) = self
                .workspace
                .indexed_task_at_selection(&record.path, record.range.start)
                .map_err(|e| e.to_string())?
                .value
            else {
                continue;
            };
            let (key, locator) = web_task_identity(&document_id, &task);
            let depends_on = if include_relations {
                self.workspace
                    .task_dependencies(&record.path, &task)
                    .map_err(|error| error.to_string())?
                    .value
                    .into_iter()
                    .map(|dependency| display_task_ref(&self.root, &dependency.target))
                    .collect()
            } else {
                Vec::new()
            };
            let directly_blocking = if include_relations {
                match record.id.as_deref() {
                    Some(id) => self
                        .workspace
                        .directly_blocking_tasks(&record.path, id)
                        .map_err(|error| error.to_string())?
                        .value
                        .into_iter()
                        .map(|target| display_task_ref(&self.root, &target))
                        .collect(),
                    None => Vec::new(),
                }
            } else {
                Vec::new()
            };
            let prev_on = if include_relations {
                self.workspace
                    .task_previous(&record.path, &task)
                    .map_err(|error| error.to_string())?
                    .value
                    .map(|target| display_task_ref(&self.root, &target))
            } else {
                None
            };
            let focused = task.is_focused();
            let focused_since = task.focused_since().map(str::to_string);
            let focus_intervals = web_focus_intervals(&task);
            tasks.push(WebTask {
                context: task.ancestors.clone(),
                source_start: task.range.start,
                ancestry: std::iter::once(self.title(&record.path)).chain(task.ancestors.iter().map(|ancestor| ancestor.title.clone())).collect(),
                matched: true,
                key,
                document_id,
                title: record.title,
                path: record.relative_path,
                revision: self.documents[&record.path].revision.to_string(),
                id: record.id,
                locator,
                state: state.to_string(),
                created: task.created.as_ref().map(|field| field.value.clone()),
                due: task.due.as_ref().map(|field| field.value.clone()),
                priority: task.priority,
                effective_priority: record.effective_priority.unwrap_or_default(),
                wait: task.wait.as_ref().map(|field| field.value.clone()),
                done: task.done.as_ref().map(|field| field.value.clone()),
                canceled: task.canceled.as_ref().map(|field| field.value.clone()),
                focused,
                focused_since,
                focus_intervals,
                time_spent_seconds: durations.seconds_for(
                    &record.path,
                    task.owner,
                    task.id.as_ref().map(|id| id.value.as_str()),
                ),
                recur: task.recur.as_ref().map(|field| field.value.clone()),
                prev: task.prev.as_ref().map(|field| field.value.clone()),
                prev_on,
                depends: task
                    .depends
                    .iter()
                    .map(|item| item.source.clone())
                    .collect(),
                depends_on,
                directly_blocking,
                blocked: record.blocked.unwrap_or(false),
                actionable: record.actionable.unwrap_or(false),
                wait_reasons: record
                    .wait_reasons
                    .unwrap_or_default()
                    .into_iter()
                    .map(|reason| reason.as_str().to_string())
                    .collect(),
                depth: record.depth.unwrap_or_default(),
                parent_key: None,
                location: SourceLocation::new(&self.root, &record.path, record.range),
            });
        }
        tasks.sort_by(task_source_order);
        assign_task_parents(&mut tasks);
        if include_relations {
            propagate_task_priorities(&mut tasks);
        }
        sort_task_tree(
            &mut tasks,
            &[QuerySort::Priority, QuerySort::Due],
            &HashMap::new(),
        );
        Ok(TaskSnapshot {
            revision: self.revision,
            tasks,
            documents: self.task_documents()?,
        })
    }

    pub fn task_candidates(
        &self,
        query: &str,
        requested_document: Option<&str>,
        limit: usize,
    ) -> Result<Vec<WebTaskCandidate>, String> {
        let records = self
            .workspace
            .search_records(
                &self.root,
                Some(SearchRecordKind::Task),
                query,
                requested_document.map_or(limit, |_| usize::MAX),
                Local::now().fixed_offset(),
            )
            .map_err(|error| error.to_string())?
            .value
            .items;
        let mut candidates = Vec::new();
        for record in records {
            let Some(document_id) = self.document_id(&record.path).map(str::to_string) else {
                continue;
            };
            if requested_document.is_some_and(|requested| requested != document_id) {
                continue;
            }
            let Some(task) = self
                .workspace
                .indexed_task_at_selection(&record.path, record.range.start)
                .map_err(|e| e.to_string())?
                .value
            else {
                continue;
            };
            let (key, locator) = web_task_identity(&document_id, &task);
            candidates.push(WebTaskCandidate {
                key,
                document_id,
                title: record.title,
                path: record.relative_path,
                revision: self.documents[&record.path].revision.to_string(),
                id: record.id,
                locator,
                depth: record.depth.unwrap_or_default(),
                parent_key: None,
            });
        }
        assign_candidate_parents(&mut candidates);
        candidates.truncate(limit);
        Ok(candidates)
    }

    fn task_documents(&self) -> Result<Vec<WebTaskDocument>, String> {
        let mut documents = Vec::new();
        for (path, id) in self.document_ids.iter() {
            let Some(document) = self.documents.get(path) else {
                continue;
            };
            documents.push(WebTaskDocument {
                id: id.clone(),
                path: display_path(&self.root, path),
                revision: document.revision.to_string(),
            });
        }
        Ok(documents)
    }

    pub fn events(&self) -> Result<EventSnapshot, String> {
        let mut events = Vec::new();
        for path in self.document_ids.keys() {
            for event in self
                .workspace
                .document_events(path)
                .map_err(|e| e.to_string())?
                .value
            {
                let record = WorkspaceEvent {
                    path: path.clone(),
                    revision: self.documents[path].revision,
                    event,
                };
                if let Some(event) = self.web_event(&record)? {
                    events.push(event);
                }
            }
        }
        events.sort_by(|left, right| {
            left.at
                .as_deref()
                .or(left.start.as_deref())
                .and_then(|time| chrono::DateTime::parse_from_rfc3339(time).ok())
                .cmp(
                    &right
                        .at
                        .as_deref()
                        .or(right.start.as_deref())
                        .and_then(|time| chrono::DateTime::parse_from_rfc3339(time).ok()),
                )
                .then(left.path.cmp(&right.path))
                .then(left.locator.start.cmp(&right.locator.start))
        });
        Ok(EventSnapshot {
            revision: self.revision,
            events,
            documents: self.event_documents()?,
            earlier_cursor: None,
            later_cursor: None,
        })
    }

    pub fn event_page(
        &self,
        cursor: Option<&str>,
        direction: Option<&str>,
    ) -> Result<EventSnapshot, String> {
        const PAGE_SIZE: usize = 240;
        let boundary = match cursor {
            Some(cursor) => Some(self.decode_event_cursor(cursor)?),
            None => None,
        };
        let (records, has_earlier, has_later) = match (boundary.as_ref(), direction) {
            (Some(boundary), Some("earlier")) => {
                let records = self
                    .workspace
                    .events_page_before(boundary, PAGE_SIZE + 1)
                    .map_err(|error| error.to_string())?
                    .value;
                let has_earlier = records.len() > PAGE_SIZE;
                let records = if has_earlier {
                    records.into_iter().skip(1).collect()
                } else {
                    records
                };
                let has_later = !records.is_empty();
                (records, has_earlier, has_later)
            }
            (Some(boundary), Some("later")) => {
                let mut records = self
                    .workspace
                    .events_page_after(Some(boundary), PAGE_SIZE + 1)
                    .map_err(|error| error.to_string())?
                    .value;
                let has_later = records.len() > PAGE_SIZE;
                if has_later {
                    records.pop();
                }
                let has_earlier = !records.is_empty();
                (records, has_earlier, has_later)
            }
            (Some(_), _) => return Err("event cursor requires earlier or later direction".into()),
            (None, Some(_)) => return Err("event page direction requires a cursor".into()),
            (None, None) => {
                let now = WorkspaceEventCursor {
                    sort_millis: Some(Local::now().timestamp_millis()),
                    path: PathBuf::new(),
                    start: 0,
                };
                let mut earlier = self
                    .workspace
                    .events_page_before(&now, PAGE_SIZE / 2 + 1)
                    .map_err(|error| error.to_string())?
                    .value;
                let mut later = self
                    .workspace
                    .events_page_after(Some(&now), PAGE_SIZE / 2 + 1)
                    .map_err(|error| error.to_string())?
                    .value;
                let has_earlier = earlier.len() > PAGE_SIZE / 2;
                let has_later = later.len() > PAGE_SIZE / 2;
                if has_earlier {
                    earlier.remove(0);
                }
                if has_later {
                    later.pop();
                }
                earlier.extend(later);
                (earlier, has_earlier, has_later)
            }
        };
        let events = records
            .iter()
            .map(|record| self.web_event(record))
            .collect::<Result<Vec<_>, String>>()?
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
        let earlier_cursor = records
            .first()
            .map(|record| self.encode_event_cursor(record));
        let later_cursor = records
            .last()
            .map(|record| self.encode_event_cursor(record));
        Ok(EventSnapshot {
            revision: self.revision,
            events,
            documents: self.event_documents()?,
            earlier_cursor: earlier_cursor.filter(|_| has_earlier),
            later_cursor: later_cursor.filter(|_| has_later),
        })
    }

    pub fn event_page_for_selection(&self, selected: &str) -> Result<EventSnapshot, String> {
        const BEFORE: usize = 119;
        const AFTER: usize = 120;
        let (document, start) = selected
            .rsplit_once(':')
            .and_then(|(document, start)| {
                start.parse::<usize>().ok().map(|start| (document, start))
            })
            .ok_or("selected event identity is malformed")?;
        let path = self
            .document_path(document)
            .ok_or("selected event document is unavailable")?;
        let event = self
            .workspace
            .indexed_event(path, start)
            .map_err(|e| e.to_string())?
            .value
            .ok_or("selected event is unavailable")?;
        let boundary = WorkspaceEventCursor {
            sort_millis: event.sort_datetime().map(|value| value.timestamp_millis()),
            path: path.to_path_buf(),
            start,
        };
        let mut earlier = self
            .workspace
            .events_page_before(&boundary, BEFORE + 1)
            .map_err(|error| error.to_string())?
            .value;
        let mut later = self
            .workspace
            .events_page_after(Some(&boundary), AFTER + 1)
            .map_err(|error| error.to_string())?
            .value;
        let has_earlier = earlier.len() > BEFORE;
        let has_later = later.len() > AFTER;
        if has_earlier {
            earlier.remove(0);
        }
        if has_later {
            later.pop();
        }
        earlier.push(WorkspaceEvent {
            path: path.to_path_buf(),
            revision: self.documents[path].revision,
            event,
        });
        earlier.extend(later);
        let earlier_cursor = earlier
            .first()
            .map(|record| self.encode_event_cursor(record))
            .filter(|_| has_earlier);
        let later_cursor = earlier
            .last()
            .map(|record| self.encode_event_cursor(record))
            .filter(|_| has_later);
        Ok(EventSnapshot {
            revision: self.revision,
            events: earlier
                .iter()
                .map(|record| self.web_event(record))
                .collect::<Result<Vec<_>, String>>()?
                .into_iter()
                .flatten()
                .collect(),
            documents: self.event_documents()?,
            earlier_cursor,
            later_cursor,
        })
    }

    pub fn event_key_after_mutation(
        &self,
        document_id: &str,
        locator: Option<&WebEventLocator>,
        input: Option<&WebEventInput>,
    ) -> Option<String> {
        let path = self.document_path(document_id)?;
        let events = self.workspace.document_events(path).ok()?.value;
        let event = locator
            .and_then(|locator| {
                events
                    .iter()
                    .find(|event| event.range.start == locator.start)
            })
            .or_else(|| {
                input.and_then(|input| events.iter().rev().find(|event| event.title == input.title))
            })?;
        Some(format!("{document_id}:{}", event.range.start))
    }

    fn event_documents(&self) -> Result<Vec<WebEventDocument>, String> {
        Ok(self
            .document_ids
            .iter()
            .filter_map(|(path, id)| {
                self.documents.get(path).map(|document| WebEventDocument {
                    id: id.clone(),
                    path: display_path(&self.root, path),
                    revision: document.revision.to_string(),
                })
            })
            .collect())
    }

    fn web_event(&self, record: &WorkspaceEvent) -> Result<Option<WebEvent>, String> {
        let event = &record.event;
        let Some(document_id) = self.document_id(&record.path).map(str::to_string) else {
            return Ok(None);
        };
        Ok(Some(WebEvent {
            key: format!("{document_id}:{}", event.range.start),
            document_id,
            path: display_path(&self.root, &record.path),
            revision: record.revision.to_string(),
            title: event.title.clone(),
            details: event.details.clone(),
            id: event.id.as_ref().map(|field| field.value.clone()),
            date: event.date.as_ref().map(|field| field.value.clone()),
            timezone: event.timezone.as_ref().map(|field| field.value.clone()),
            when: event.when.as_ref().map(|field| field.value.clone()),
            at: event.at.as_ref().map(|field| field.value.clone()),
            start: event.start.as_ref().map(|field| field.value.clone()),
            end: event.end.as_ref().map(|field| field.value.clone()),
            tasks: self
                .workspace
                .event_task_references(&record.path, event)
                .map_err(|error| error.to_string())?
                .value
                .into_iter()
                .map(|reference| reference.source.clone())
                .collect(),
            depth: event.depth,
            locator: WebEventLocator {
                start: event.range.start,
                end: event.range.end,
            },
            location: SourceLocation::new(&self.root, &record.path, event.selection_range.clone()),
        }))
    }

    fn encode_event_cursor(&self, record: &WorkspaceEvent) -> String {
        let millis = record
            .event
            .sort_datetime()
            .map(|value| value.timestamp_millis())
            .map_or_else(|| "n".into(), |value| value.to_string());
        let document = self
            .document_id(&record.path)
            .expect("event document has an id");
        format!(
            "{}:{millis}:{document}:{}",
            self.revision, record.event.range.start
        )
    }

    fn decode_event_cursor(&self, cursor: &str) -> Result<WorkspaceEventCursor, String> {
        let mut parts = cursor.splitn(4, ':');
        let revision = parts.next().and_then(|value| value.parse::<u64>().ok());
        let millis = parts.next();
        let document = parts.next();
        let start = parts.next().and_then(|value| value.parse::<usize>().ok());
        if revision != Some(self.revision)
            || millis.is_none()
            || document.is_none()
            || start.is_none()
        {
            return Err("event cursor is stale or malformed".into());
        }
        let sort_millis = match millis.unwrap() {
            "n" => None,
            value => Some(value.parse().map_err(|_| "event cursor is malformed")?),
        };
        let path = self
            .document_path(document.unwrap())
            .ok_or("event cursor document is unavailable")?
            .to_path_buf();
        Ok(WorkspaceEventCursor {
            sort_millis,
            path,
            start: start.unwrap(),
        })
    }

    pub fn has_same_documents(&self, other: &Self) -> bool {
        self.documents.len() == other.documents.len()
            && self.documents.iter().all(|(path, document)| {
                other
                    .documents
                    .get(path)
                    .is_some_and(|other| document.source == other.source)
            })
    }

    pub fn note(&self, id: &str) -> Result<Option<NoteDocument>, String> {
        let Some(path) = self.document_path(id) else {
            return Ok(None);
        };
        let Some(document) = self.documents.get(path) else {
            return Ok(None);
        };
        let backlinks = self
            .workspace
            .references_to_document(path)
            .map_err(|error| error.to_string())?
            .value
            .into_iter()
            .map(|(source, reference)| {
                SourceLocation::new(&self.root, &source, reference.source_range)
            })
            .collect();
        Ok(Some(NoteDocument {
            id: id.to_string(),
            title: self.title(path),
            path: display_path(&self.root, path),
            revision: document.revision,
            location: SourceLocation::new(&self.root, path, 0..document.source.len()),
            source: document.source.to_string(),
            backlinks,
        }))
    }

    pub fn graph(&self, query: &GraphQuery) -> Result<GraphSnapshot, String> {
        self.graph_with_excluded(query, &BTreeSet::new(), true)
    }

    pub fn graph_excluding(
        &self,
        query: &GraphQuery,
        predicate: Option<&str>,
    ) -> Result<GraphSnapshot, String> {
        let excluded = self.excluded_documents(predicate)?;
        self.graph_with_excluded(query, &excluded, true)
    }

    fn excluded_documents(&self, predicate: Option<&str>) -> Result<BTreeSet<String>, String> {
        Ok(match predicate {
            Some(predicate) => self
                .workspace
                .search_records_filtered(
                    &self.root,
                    Some(SearchRecordKind::Note),
                    "",
                    usize::MAX,
                    Local::now().fixed_offset(),
                    Some(predicate),
                )
                .map_err(|error| error.to_string())?
                .value
                .items
                .into_iter()
                .filter_map(|record| self.document_ids.get(&record.path).cloned())
                .collect(),
            None => BTreeSet::new(),
        })
    }

    fn graph_with_excluded(
        &self,
        query: &GraphQuery,
        excluded: &BTreeSet<String>,
        apply_limit: bool,
    ) -> Result<GraphSnapshot, String> {
        let (mut nodes, mut edges) = self.full_graph()?;
        nodes.retain(|id, _| !excluded.contains(id));
        edges.retain(|edge| nodes.contains_key(&edge.source) && nodes.contains_key(&edge.target));
        let connected = edges
            .iter()
            .flat_map(|edge| [&edge.source, &edge.target])
            .collect::<BTreeSet<_>>();
        nodes.retain(|id, node| !node.unresolved || connected.contains(id));
        if !query.kinds.is_empty() {
            let kinds = query
                .kinds
                .iter()
                .map(String::as_str)
                .collect::<BTreeSet<_>>();
            edges.retain(|edge| kinds.contains(edge.kind.as_str()));
        }
        if let Some(current) = query.current.as_ref().filter(|id| nodes.contains_key(*id)) {
            let depth = query.depth.unwrap_or(1).min(32);
            let mut included = BTreeSet::from([current.clone()]);
            let mut queue = VecDeque::from([(current.clone(), 0usize)]);
            while let Some((node, distance)) = queue.pop_front() {
                if distance >= depth {
                    continue;
                }
                for edge in &edges {
                    let neighbor = match query.direction {
                        GraphDirection::Outgoing if edge.source == node => Some(&edge.target),
                        GraphDirection::Incoming if edge.target == node => Some(&edge.source),
                        GraphDirection::Both if edge.source == node => Some(&edge.target),
                        GraphDirection::Both if edge.target == node => Some(&edge.source),
                        _ => None,
                    };
                    if let Some(neighbor) = neighbor {
                        if included.insert(neighbor.clone()) {
                            queue.push_back((neighbor.clone(), distance + 1));
                        }
                    }
                }
            }
            nodes.retain(|id, _| included.contains(id));
            edges.retain(|edge| included.contains(&edge.source) && included.contains(&edge.target));
        }

        let complete = !apply_limit
            || nodes.len()
                <= query
                    .limit
                    .unwrap_or(DEFAULT_GRAPH_LIMIT)
                    .min(MAX_GRAPH_LIMIT);
        if apply_limit {
            let limit = query
                .limit
                .unwrap_or(DEFAULT_GRAPH_LIMIT)
                .min(MAX_GRAPH_LIMIT);
            let retained = nodes.keys().take(limit).cloned().collect::<BTreeSet<_>>();
            nodes.retain(|id, _| retained.contains(id));
            edges.retain(|edge| retained.contains(&edge.source) && retained.contains(&edge.target));
        }
        Ok(GraphSnapshot {
            revision: self.revision,
            nodes: nodes.into_values().collect(),
            edges,
            complete,
        })
    }

    pub fn pandoc_document(&self, id: &str) -> Result<serde_json::Value, String> {
        let note = self
            .note(id)?
            .ok_or_else(|| format!("unknown document id '{id}'"))?;
        plumb_export::export(&note.source)
    }

    pub fn bibliography(&self, id: &str) -> Result<plumb_workspace::Bibliography, String> {
        let path = self
            .document_path(id)
            .ok_or_else(|| format!("unknown document id '{id}'"))?;
        let entry = self.document_entry(path)?;
        let metadata = &entry
            .as_ref()
            .and_then(|entry| entry.current.as_ref())
            .ok_or_else(|| format!("document '{}' is not semantically valid", path.display()))?
            .output
            .metadata();
        Ok(load_bibliography(&self.root, path, metadata))
    }

    fn full_graph(&self) -> Result<(BTreeMap<String, GraphNode>, Vec<GraphEdge>), String> {
        let mut nodes = self
            .document_ids
            .iter()
            .map(|(path, id)| {
                let source_len = self
                    .documents
                    .get(path)
                    .expect("indexed document has source bytes")
                    .source
                    .len();
                (
                    id.clone(),
                    GraphNode {
                        id: id.clone(),
                        title: self.title(path),
                        path: Some(display_path(&self.root, path)),
                        location: Some(SourceLocation::new(&self.root, path, 0..source_len)),
                        unresolved: false,
                    },
                )
            })
            .collect::<BTreeMap<_, _>>();
        let mut edges = Vec::new();
        let mut ghost_ids = BTreeMap::<String, String>::new();
        for (path, source_id) in self.document_ids.iter() {
            for link in self
                .workspace
                .document_links(path)
                .map_err(|e| e.to_string())?
                .value
            {
                self.push_resolved_edge(
                    &mut nodes,
                    &mut ghost_ids,
                    &mut edges,
                    path,
                    source_id,
                    "link",
                    link.target.value.as_str(),
                    link.selection_range.clone(),
                    self.workspace
                        .resolve_link(path, &link)
                        .map_err(|error| error.to_string())?
                        .value,
                );
            }
            for task in self
                .workspace
                .document_tasks(path)
                .map_err(|e| e.to_string())?
                .value
            {
                if let Some(prev) = &task.prev {
                    self.push_resolved_edge(
                        &mut nodes,
                        &mut ghost_ids,
                        &mut edges,
                        path,
                        source_id,
                        "task-prev",
                        &prev.value,
                        prev.range.clone(),
                        self.workspace
                            .resolve_task_reference(
                                path,
                                &plumb_semantics::parse_task_reference_target(&prev.value),
                            )
                            .map_err(|error| error.to_string())?
                            .value,
                    );
                }
                for dependency in &task.depends {
                    self.push_resolved_edge(
                        &mut nodes,
                        &mut ghost_ids,
                        &mut edges,
                        path,
                        source_id,
                        "task-depends",
                        &dependency.source,
                        dependency.range.clone(),
                        self.workspace
                            .resolve_task_reference(path, &dependency.target)
                            .map_err(|error| error.to_string())?
                            .value,
                    );
                }
            }
        }
        Ok((nodes, edges))
    }

    #[allow(clippy::too_many_arguments)]
    fn push_resolved_edge(
        &self,
        nodes: &mut BTreeMap<String, GraphNode>,
        ghost_ids: &mut BTreeMap<String, String>,
        edges: &mut Vec<GraphEdge>,
        source_path: &Path,
        source_id: &str,
        kind: &str,
        raw_target: &str,
        range: Range<usize>,
        resolved: ResolvedTarget,
    ) {
        let (target_path, fragment, unresolved) = match resolved {
            ResolvedTarget::Anchor { path, id, .. } => (Some(path), Some(id), false),
            ResolvedTarget::Document { path } => (Some(path), None, false),
            ResolvedTarget::UnresolvedAnchor { path, id }
            | ResolvedTarget::AmbiguousAnchor { path, id } => (Some(path), Some(id), true),
            ResolvedTarget::UnresolvedPath { path } => (Some(path), None, true),
            ResolvedTarget::External
            | ResolvedTarget::File { .. }
            | ResolvedTarget::UnresolvedFile { .. }
            | ResolvedTarget::Other => return,
        };
        let target_id = target_path
            .as_ref()
            .and_then(|path| self.document_ids.get(path).cloned())
            .unwrap_or_else(|| {
                let key = target_path
                    .as_ref()
                    .map(|path| display_path(&self.root, path))
                    .unwrap_or_else(|| raw_target.to_string());
                let next_id = format!("u{:06}", ghost_ids.len() + 1);
                ghost_ids.entry(key.clone()).or_insert(next_id).clone()
            });
        if target_id == source_id {
            return;
        }
        if unresolved && !nodes.contains_key(&target_id) {
            nodes.insert(
                target_id.clone(),
                GraphNode {
                    id: target_id.clone(),
                    title: raw_target.to_string(),
                    path: target_path
                        .as_ref()
                        .map(|path| display_path(&self.root, path)),
                    location: None,
                    unresolved: true,
                },
            );
        }
        edges.push(GraphEdge {
            id: format!("e{:06}", edges.len() + 1),
            source: source_id.to_string(),
            target: target_id,
            kind: kind.to_string(),
            target_fragment: fragment,
            location: SourceLocation::new(&self.root, source_path, range),
        });
    }

    fn title(&self, path: &Path) -> String {
        self.titles.get(path).cloned().unwrap_or_else(|| {
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or("Untitled")
                .to_string()
        })
    }

    pub(crate) fn retained_focus_selection(&self, document_id: &str, retained: RetainedFocusTask) -> Option<WebTaskSelection> {
        let path = self.document_path(document_id)?;
        let document = self.documents.get(path)?;
        (document.source.as_ref() == retained.source).then(|| WebTaskSelection {
            key: format!("{document_id}:{}", retained.offset),
            revision: document.revision.to_string(),
            locator: WebTaskLocator::Offset { offset: retained.offset },
        })
    }

    /// A request owns this entry. Closed documents never cache a complete tree.
    fn document_entry(&self, path: &Path) -> Result<Option<DocumentEntry>, String> {
        let path = normalize(path);
        if let Some(entry) = self.workspace.get(&path) {
            return Ok(Some(entry.clone()));
        }
        Ok(self.documents.get(&path).map(|document| {
            #[cfg(test)]
            document
                .materializations
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Workspace::materialize_document(&path, document.revision, &document.source)
        }))
    }

    fn operation_workspace(&self, path: &Path) -> Result<Workspace, String> {
        let entry = self
            .document_entry(path)?
            .ok_or_else(|| format!("document is no longer indexed: {}", path.display()))?;
        Ok(self.operation_workspace_with_entry(entry))
    }

    fn operation_workspace_with_entry(&self, entry: DocumentEntry) -> Workspace {
        let mut workspace = self.workspace.clone();
        workspace.overlay_document_entry(entry);
        workspace
    }

    fn resource_index(&self) -> Result<&ResourceIndex, String> {
        self.resource_index
            .get_or_init(|| self.build_resource_index())
            .as_ref()
            .map_err(Clone::clone)
    }

    fn build_resource_index(&self) -> Result<ResourceIndex, String> {
        let mut index = ResourceIndex::default();
        for path in self.document_ids.keys() {
            index.replace_source(&self.root, path, self.resource_paths_for_document(&self.workspace, path)?);
        }
        Ok(index)
    }

    fn resource_paths_for_document(&self, workspace: &Workspace, path: &Path) -> Result<im::OrdSet<PathBuf>, String> {
        #[cfg(test)]
        RESOURCE_CONTRIBUTIONS_READ.with(|reads| reads.set(reads.get() + 1));
        let mut paths = im::OrdSet::new();
        let canonical_root = self.root.canonicalize().unwrap_or_else(|_| self.root.clone());
        let mut record = |target: PathBuf| {
            if let Ok(canonical) = target.canonicalize() {
                if canonical.starts_with(&canonical_root) && canonical.is_file() {
                    paths.insert(canonical);
                }
            }
        };
        for link in workspace.document_links(path).map_err(|error| error.to_string())?.value {
            if let ResolvedTarget::File { path } = workspace.resolve_link(path, &link).map_err(|error| error.to_string())?.value {
                record(path);
            }
        }
        for embed in workspace.document_embeds(path).map_err(|error| error.to_string())?.value {
            if let ResolvedTarget::File { path } = workspace.resolve_embed(path, &embed) {
                record(path);
            }
        }
        Ok(paths)
    }
}

#[cfg(test)]
thread_local! {
    static RESOURCE_CONTRIBUTIONS_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl ResourceIndex {
    fn replace_source(&mut self, root: &Path, source: &Path, next: im::OrdSet<PathBuf>) {
        let old = self.source_paths.get(source).cloned().unwrap_or_default();
        if old == next {
            return;
        }
        for path in old.iter().filter(|path| !next.contains(*path)) {
            if let Some(count) = self.references.get_mut(path) {
                *count -= 1;
                if *count == 0 {
                    self.references.remove(path);
                    if let Some(record) = self.resources.remove(path) {
                        self.resources_by_id.remove(&record.id);
                    }
                }
            }
        }
        for path in next.iter().filter(|path| !old.contains(*path)) {
            let count = self.references.entry(path.clone()).or_insert(0);
            *count += 1;
            if *count == 1 {
                let id = opaque_id("r", &display_path(root, path));
                let name = path.file_name().and_then(|name| name.to_str()).unwrap_or("resource").to_string();
                self.resources_by_id.insert(id.clone(), path.clone());
                self.resources.insert(path.clone(), ResourceRecord { id, name, path: path.clone() });
            }
        }
        if next.is_empty() {
            self.source_paths.remove(source);
        } else {
            self.source_paths.insert(source.to_path_buf(), next);
        }
    }
}

fn file_revision(path: &Path) -> Option<i64> {
    let metadata = path.metadata().ok()?;
    let modified = metadata.modified().ok()?;
    let duration = modified.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(duration.as_nanos().min(i64::MAX as u128) as i64)
}

fn web_semantic_cache_path(root: &Path) -> PathBuf {
    let base = std::env::var_os("PLUMB_CACHE_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from))
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
        .unwrap_or_else(|| std::env::temp_dir().join("plumb-cache"));
    web_semantic_cache_path_in(&base, env!("CARGO_PKG_VERSION"), root)
}

fn web_semantic_cache_path_in(base: &Path, version: &str, root: &Path) -> PathBuf {
    base.join("plumb").join("site").join(version).join(format!(
        "{}.sqlite3",
        opaque_id("w", &root.to_string_lossy())
    ))
}

fn assign_candidate_parents(tasks: &mut [WebTaskCandidate]) {
    let mut ancestors = Vec::<(usize, String)>::new();
    let mut previous_path = None;
    for task in tasks {
        if previous_path.as_ref() != Some(&task.path) {
            ancestors.clear();
            previous_path = Some(task.path.clone());
        }
        while ancestors
            .last()
            .is_some_and(|(depth, _)| *depth >= task.depth)
        {
            ancestors.pop();
        }
        task.parent_key = ancestors.last().map(|(_, key)| key.clone());
        ancestors.push((task.depth, task.key.clone()));
    }
}

fn display_task_ref(root: &Path, target: &TaskRef) -> String {
    target.display(root)
}

fn apply_guarded_edit(
    source: String,
    path: &Path,
    revision: i64,
    edit: plumb_workspace::WorkspaceEdit,
    kind: &str,
) -> Result<String, String> {
    apply_document_edit(source, path, revision, edit).map_err(|error| match error {
        ApplyDocumentEditError::DocumentNotEdited => {
            format!("{kind} operation produced no document edit")
        }
        ApplyDocumentEditError::RevisionMismatch => {
            format!("{kind} operation used a stale document revision")
        }
        ApplyDocumentEditError::InvalidEdits => {
            format!("{kind} edits overlap or fall outside the document")
        }
    })
}

fn validate_generated_source(
    path: &Path,
    revision: i64,
    source: &str,
    kind: &str,
) -> Result<(), String> {
    let mut verification = Workspace::new();
    verification.insert(path, revision, source);
    if verification
        .get(path)
        .is_some_and(|entry| entry.current.is_some())
    {
        Ok(())
    } else {
        Err(format!("{kind} edit produced invalid plumb source"))
    }
}

fn event_input(input: &WebEventInput) -> EventInput {
    EventInput {
        title: input.title.clone(),
        at: input.at.clone().filter(|at| !at.is_empty()),
        start: input.start.clone().filter(|start| !start.is_empty()),
        end: input.end.clone().filter(|end| !end.is_empty()),
        tasks: input.tasks.clone(),
    }
}

fn relative_web_path(from: &Path, target: &Path) -> Option<String> {
    let from = from.parent().unwrap_or_else(|| Path::new(""));
    let from = from.components().collect::<Vec<_>>();
    let target = target.components().collect::<Vec<_>>();
    let common = from
        .iter()
        .zip(&target)
        .take_while(|(left, right)| left == right)
        .count();
    let mut relative = PathBuf::new();
    for _ in common..from.len() {
        relative.push("..");
    }
    for component in &target[common..] {
        relative.push(component.as_os_str());
    }
    relative.to_str().map(str::to_string)
}

fn web_task_identity(document_id: &str, task: &TaskRecord) -> (String, WebTaskLocator) {
    if task.owner == plumb_semantics::TaskOwner::Document {
        (format!("{document_id}/document-task"), WebTaskLocator::Document)
    } else if let Some(id) = &task.id {
        (format!("{document_id}:{}", id.value), WebTaskLocator::Id { id: id.value.clone() })
    } else {
        (format!("{document_id}:{}", task.source_key()), WebTaskLocator::Offset { offset: task.source_key() })
    }
}

fn task_range_in(
    workspace: &Workspace,
    path: &Path,
    locator: &WebTaskLocator,
) -> Result<std::ops::Range<usize>, String> {
    let output = workspace
        .get(path)
        .and_then(|entry| entry.current.as_ref())
        .map(|current| &current.output)
        .ok_or_else(|| "task document is invalid".to_string())?;
    output
        .tasks()
        .tasks
        .iter()
        .find(|task| match locator {
            WebTaskLocator::Document => task.owner == plumb_semantics::TaskOwner::Document,
            WebTaskLocator::Id { id } => task.id.as_ref().is_some_and(|field| field.value == *id),
            WebTaskLocator::Offset { offset } => task.owner == plumb_semantics::TaskOwner::Item && task.range.start == *offset,
        })
        .map(|task| task.range.clone())
        .ok_or_else(|| "task is no longer available".to_string())
}

fn task_authoring_error(error: WorkspaceOperationError<TaskAuthoringError>) -> String {
    let error = match error {
        WorkspaceOperationError::Operation(error) => error,
        WorkspaceOperationError::Query(error) => return error.to_string(),
    };
    match error {
        TaskAuthoringError::StaleOrInvalidDocument => "task document is stale or invalid",
        TaskAuthoringError::TaskNotFound => "task is no longer available",
        TaskAuthoringError::InvalidPlacement => "task parent or position is invalid",
        TaskAuthoringError::InvalidDatetime => "created, due, and wait must be RFC 3339 timestamps",
        TaskAuthoringError::InvalidRecurrence => "recur must be PnD, PnW, PnM, or PnY",
        TaskAuthoringError::InvalidReference => "task references must use #id or path#id",
        TaskAuthoringError::UnresolvedReference => {
            "task reference does not resolve to an indexed task"
        }
        TaskAuthoringError::DependencyCycle => "task dependencies would create a cycle",
        TaskAuthoringError::GeneratedInvalid => "task edit produced invalid plumb source",
    }
    .to_string()
}

fn event_edit_error(error: EventEditError) -> String {
    match error {
        EventEditError::StaleOrInvalidDocument => "event document is stale or invalid",
        EventEditError::EventNotFound => "event is no longer available",
        EventEditError::InvalidDatetime => "event at, start, and end must be RFC 3339 timestamps",
        EventEditError::InvalidTimeShape => {
            "point events require only at; intervals require start and optional end"
        }
        EventEditError::InvalidInterval => "event end must be later than start",
        EventEditError::GeneratedInvalid => "event edit produced invalid plumb source",
    }
    .to_string()
}

fn opaque_id(prefix: &str, value: &str) -> String {
    let digest = Sha256::digest(value.as_bytes());
    let mut id = String::with_capacity(prefix.len() + 24);
    id.push_str(prefix);
    for byte in &digest[..12] {
        use std::fmt::Write as _;
        write!(id, "{byte:02x}").expect("writing to String cannot fail");
    }
    id
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    #[test]
    fn task_paths_refresh_from_index_without_materializing_documents() {
        use std::sync::atomic::Ordering;
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("jobs.plumb");
        let source = "`= title 找工作\n\n`- 字节\n `- 约面试情况确认\n  `+ task\n  `@ interview\n";
        std::fs::write(&path, source).unwrap();
        for n in 0..30 {
            std::fs::write(root.join(format!("other-{n}.plumb")), "Unrelated.").unwrap();
        }
        let mut workspace = WebWorkspace::load_with_revision(&root, 1).unwrap();
        let query = WebQuery { view: WebView::Tasks, query: "interview".into(), ..Default::default() };
        for _ in 0..2 {
            let page = workspace.query_tasks(&query).unwrap();
            assert_eq!(page.tasks.len(), 1);
            assert_eq!(page.tasks[0].ancestry, ["找工作", "字节"]);
            assert_eq!(page.tasks[0].context[0].title, "字节");
            assert_eq!(page.tasks[0].context[0].start, source.find("`- 字节").unwrap());
            assert!(!page.tasks[0].context[0].facet);
        }
        let old = workspace.clone();
        let unrelated = root.join("other-0.plumb");
        std::fs::write(&unrelated, "Changed unrelated.").unwrap();
        workspace.refresh_document(&unrelated, 2).unwrap();
        assert_eq!(workspace.query_tasks(&query).unwrap().tasks[0].ancestry, ["找工作", "字节"]);
        std::fs::write(&path, source.replace("字节", "新公司")).unwrap();
        workspace.refresh_document(&path, 3).unwrap();
        assert_eq!(workspace.query_tasks(&query).unwrap().tasks[0].ancestry, ["找工作", "新公司"]);
        assert_eq!(old.query_tasks(&query).unwrap().tasks[0].ancestry, ["找工作", "字节"]);
        let cold = WebWorkspace::load_with_revision(&root, 3).unwrap();
        assert_eq!(cold.query_tasks(&query).unwrap().tasks[0].ancestry, workspace.query_tasks(&query).unwrap().tasks[0].ancestry);
        assert!(workspace.documents.values().all(|doc| doc.materializations.load(Ordering::Relaxed) == 0));
        std::fs::write(&path, "No tasks.\n").unwrap();
        workspace.refresh_document(&path, 4).unwrap();
        assert!(workspace.query_tasks(&query).unwrap().tasks.is_empty());
        std::fs::write(&path, source).unwrap();
        workspace.refresh_document(&path, 5).unwrap();
        assert_eq!(workspace.query_tasks(&query).unwrap().tasks[0].ancestry, ["找工作", "字节"]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn context_projection_keeps_complete_filtered_documents_before_paging() {
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        let source = "`= title Jobs\n\n`- Byte\n `- Match one\n  `+ task\n  `@ one\n `- Match two\n  `+ task\n  `@ two\n`- Other\n `- Excluded\n  `+ task\n  `@ excluded\n";
        std::fs::write(root.join("a.plumb"), source).unwrap();
        std::fs::write(root.join("b.plumb"), source).unwrap();
        let workspace = WebWorkspace::load_with_revision(&root, 1).unwrap();
        let query = WebQuery { view: WebView::Tasks, query: "Match".into(), limit: Some(1), ..Default::default() };
        let first = workspace.query_tasks(&query).unwrap();
        assert_eq!(first.tasks.len(), 2);
        assert!(first.tasks.iter().all(|t| t.path == "a.plumb" && t.matched && t.context.len() == 1 && t.context[0].title == "Byte"));
        let second = workspace.query_tasks(&WebQuery { cursor: first.next_cursor.clone(), ..query }).unwrap();
        assert_eq!(second.tasks.len(), 2);
        assert!(second.complete);
        assert!(second.tasks.iter().all(|t| t.path == "b.plumb"));
        assert!(workspace.documents.values().all(|doc| doc.materializations.load(std::sync::atomic::Ordering::Relaxed) == 0));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reports_a_written_head_when_snapshot_publication_fails() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("note.plumb");
        std::fs::write(&path, "`- Original\n").unwrap();
        let mut memory = Workspace::new();
        memory.insert(&path, 12, "`- Original\n");
        // A memory-only model cannot publish a refreshed disk snapshot.
        let mut web = WebWorkspace::from_workspace(root.path(), memory, 1).unwrap();
        let id = web.document_id(&path).unwrap().to_owned();
        assert!(matches!(web.save_item_source(&id, 12, 0, plumb_workspace::ItemSourcePart::Head, "`- Written"),
            Err(ItemMutationError::WrittenButNotPublished(_))));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "`- Written\n");
        assert_eq!(web.revision(), 1);
        assert_eq!(web.note(&id).unwrap().unwrap().revision, 12);
    }

    #[test]
    fn item_head_refresh_replaces_only_the_changed_resource_contribution() {
        use std::sync::atomic::Ordering;

        for unrelated in [1, 24] {
            let root = tempfile::tempdir().unwrap();
            let note = root.path().join("note.plumb");
            let other = root.path().join("other-0.plumb");
            let a = root.path().join("a.png");
            let b = root.path().join("b.png");
            std::fs::write(&a, "a").unwrap();
            std::fs::write(&b, "b").unwrap();
            for index in 0..unrelated {
                std::fs::write(root.path().join(format!("other-{index}.plumb")), "`->{a.png}\n").unwrap();
            }
            let original = "`# Archive\n   `- `->{a.png}\n    `- Child\n";
            std::fs::write(&note, original).unwrap();
            let mut workspace = WebWorkspace::load(root.path()).unwrap();
            let id = workspace.document_id(&note).unwrap().to_owned();
            let revision = workspace.documents[&note].revision;
            let start = original.find("`- `->").unwrap();
            let resource_names = |workspace: &WebWorkspace| workspace.resources().unwrap().map(|record| record.name.clone()).collect::<Vec<_>>();
            assert_eq!(resource_names(&workspace), ["a.png"]);
            let old = workspace.clone();
            RESOURCE_CONTRIBUTIONS_READ.with(|reads| reads.set(0));
            assert_eq!(resource_names(&workspace), ["a.png"]);
            for _ in 0..2 {
                assert_eq!(workspace.item_source(&id, revision, start, plumb_workspace::ItemSourcePart::Head).unwrap(), "`- `->{a.png}");
            }
            assert_eq!(workspace.documents[&note].materializations.load(Ordering::Relaxed), 2);
            assert_eq!(RESOURCE_CONTRIBUTIONS_READ.with(|reads| reads.get()), 0);

            std::fs::write(&other, "changed unrelated\n").unwrap();
            workspace.refresh_document(&other, 2).unwrap();
            assert_eq!(RESOURCE_CONTRIBUTIONS_READ.with(|reads| reads.get()), 1);
            let (revision, change) = workspace.save_item_source(&id, revision, start, plumb_workspace::ItemSourcePart::Head, "`- `->{b.png}").unwrap();
            assert_eq!(change.len(), 1);
            let expected: &[&str] = if unrelated == 1 { &["b.png"] } else { &["a.png", "b.png"] };
            assert_eq!(resource_names(&workspace), expected);
            assert_eq!(resource_names(&old), ["a.png"]);
            assert_eq!(workspace.item_source(&id, revision, start, plumb_workspace::ItemSourcePart::Head).unwrap(), "`- `->{b.png}");
            assert_eq!(RESOURCE_CONTRIBUTIONS_READ.with(|reads| reads.get()), 2);
            assert!(workspace.documents.iter().all(|(path, doc)| path == &note || doc.materializations.load(Ordering::Relaxed) == 0));
            let cold = WebWorkspace::load(root.path()).unwrap();
            assert_eq!(resource_names(&cold), expected);
        }
    }

    #[test]
    fn node_breadcrumbs_use_structural_sections_and_tasks_without_current_or_siblings() {
        use super::detail::DetailQuery;
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("hierarchy.plumb");
        let source = "`= title Notebook\n\n`# Earlier\n\n`# Top `!{section}\n `()\n  `# Nested\n   `- Parent\n    `+ task\n    `@ parent\n    `- Child\n     `+ task\n     `@ child\n";
        std::fs::write(&path, source).unwrap();
        let workspace = WebWorkspace::load_with_revision(&root, 1).unwrap();
        let id = workspace.document_id(&path).unwrap();
        let revision = workspace.documents[&path].revision.to_string();
        let detail = workspace.node_detail(id, &DetailQuery {
            task_id: Some("child".into()), revision: Some(revision.clone()), ..Default::default()
        }).unwrap();
        let crumbs = detail["breadcrumbs"].as_array().unwrap();
        assert_eq!(crumbs.iter().map(|c| c["title"].as_str().unwrap()).collect::<Vec<_>>(),
            ["Notebook", "Top section", "Nested", "Parent"]);
        for (index, crumb) in crumbs.iter().enumerate() {
            let ancestor = workspace.node_detail(id, &DetailQuery {
                start: crumb["start"].as_u64().map(|start| start as usize),
                revision: Some(revision.clone()), ..Default::default()
            }).unwrap();
            assert_eq!(ancestor["breadcrumbs"].as_array().unwrap().len(), index.max(1));
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn node_detail_is_scoped_rich_revision_guarded_and_document_local() {
        use super::detail::DetailQuery;
        use std::sync::atomic::Ordering;
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        let source = "`+ task\n`= title Project\n`= date 2026-11-13\n`= timezone +08:00\n\nDocument body.\n\n`- Rich `!{task}\n `+ task\n `@ target\n `= priority 3\n\n Own `*{body} with `->{other other.plumb} and `->{image image.svg `+{embed}}.\n `- Child\n  `+ task\n  `@ child\n\n`- 10:00--11:00 `!{Meeting}\n `+ event\n `@ meeting\n\n Event `*{details}.\n\n`- Anonymous\n `+ task\n\n Anonymous body.\n";
        let path = root.join("project.plumb");
        std::fs::write(&path, source).unwrap();
        std::fs::write(root.join("other.plumb"), "Other document.").unwrap();
        std::fs::write(
            root.join("image.svg"),
            "<svg xmlns=\"http://www.w3.org/2000/svg\"/>",
        )
        .unwrap();
        for n in 0..30 {
            std::fs::write(root.join(format!("unrelated-{n}.plumb")), "Unrelated.").unwrap();
        }
        let workspace = WebWorkspace::load_with_revision(&root, 1).unwrap();
        let id = workspace.document_id(&path).unwrap();
        let revision = workspace.documents[&path].revision.to_string();
        let query = DetailQuery {
            task_id: Some("target".into()),
            revision: Some(revision.clone()),
            ..Default::default()
        };
        for count in 1..=2 {
            let detail = workspace.node_detail(id, &query).unwrap();
            let html = detail["html"].as_str().unwrap();
            assert!(
                html.contains("<strong>task</strong>") && html.contains("<em>body</em>"),
                "{html}"
            );
            assert!(
                html.contains("data-plumb-document=") && html.contains("<img"),
                "{html}"
            );
            assert!(
                !html.contains("Document body")
                    && !html.contains("Meeting")
                    && !html.contains("Anonymous")
            );
            assert_eq!(detail["task"]["priority"], 3);
            assert_eq!(detail["children"][0]["title"], "Child");
            assert!(detail["event"].is_null());
            assert_eq!(
                workspace.documents[&path]
                    .materializations
                    .load(Ordering::Relaxed),
                count
            );
            assert!(workspace
                .documents
                .iter()
                .filter(|(p, _)| **p != path)
                .all(|(_, doc)| doc.materializations.load(Ordering::Relaxed) == 0));
        }
        let event = workspace
            .workspace
            .document_events(&path)
            .unwrap()
            .value
            .remove(0);
        let event = workspace
            .node_detail(
                id,
                &DetailQuery {
                    start: Some(event.range.start),
                    revision: Some(revision.clone()),
                    ..Default::default()
                },
            )
            .unwrap();
        let html = event["html"].as_str().unwrap();
        assert!(
            html.contains("<strong>Meeting</strong>") && html.contains("<em>details</em>"),
            "{html}"
        );
        assert!(!html.contains("10:00") && !html.contains("Document body"));
        assert!(event["task"].is_null());
        assert_eq!(event["event"]["start"], "2026-11-13T10:00:00+08:00");
        let anonymous = workspace
            .workspace
            .document_tasks(&path)
            .unwrap()
            .value
            .into_iter()
            .find(|task| task.title == "Anonymous")
            .unwrap();
        let anonymous = workspace
            .node_detail(
                id,
                &DetailQuery {
                    start: Some(anonymous.source_key()),
                    revision: Some(revision.clone()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(anonymous["html"]
            .as_str()
            .unwrap()
            .contains("Anonymous body"));
        let document = workspace.node_detail(id, &DetailQuery::default()).unwrap();
        assert_eq!(document["task"]["locator"]["kind"], "document");
        assert!(document["html"].as_str().unwrap().contains("Document body"));
        let ordinary = workspace
            .node_detail(
                workspace.document_id(root.join("other.plumb")).unwrap(),
                &DetailQuery::default(),
            )
            .unwrap();
        assert!(ordinary["task"].is_null() && ordinary["event"].is_null());
        assert!(workspace
            .node_detail(
                id,
                &DetailQuery {
                    start: Some(0),
                    ..Default::default()
                }
            )
            .is_err());
        assert!(workspace
            .node_detail(
                id,
                &DetailQuery {
                    revision: Some("stale".into()),
                    ..Default::default()
                }
            )
            .is_err());
        assert!(workspace
            .node_detail(
                id,
                &DetailQuery {
                    start: Some(usize::MAX),
                    revision: Some(revision),
                    ..Default::default()
                }
            )
            .is_err());
        // A newer source cannot alter an in-flight immutable snapshot.
        std::fs::write(&path, "Changed entirely.").unwrap();
        let newer = WebWorkspace::load_with_revision(&root, 2).unwrap();
        assert!(newer.node_detail(id, &query).is_err());
        assert!(workspace.node_detail(id, &query).unwrap()["html"]
            .as_str()
            .unwrap()
            .contains("<em>body</em>"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn watcher_reload_reuses_duration_graph_and_reads_only_new_generations() {
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("task.plumb"), "`+ task\n`= title Target\n").unwrap();
        let event = "`- 2026-10-01T10:00:00Z--11:00 Work\n `+ event\n `= tasks task.plumb\n";
        std::fs::write(root.join("day.plumb"), event).unwrap();
        let old = WebWorkspace::load(&root).unwrap();
        assert_eq!(
            old.query_tasks(&WebQuery::default()).unwrap().tasks[0].time_spent_seconds,
            Some(3600.0)
        );
        std::fs::write(root.join("day.plumb"), event.replace("--11:00", "--12:00")).unwrap();
        let mut next = WebWorkspace::load_with_revision(&root, 2).unwrap();
        next.inherit_derived_state(&old);
        assert_eq!(
            next.query_tasks(&WebQuery::default()).unwrap().tasks[0].time_spent_seconds,
            Some(7200.0)
        );
        assert_eq!(next.workspace.duration_work().documents_read, 1);
        assert_eq!(next.workspace.duration_work().events_recomputed, 1);
        assert_eq!(
            old.query_tasks(&WebQuery::default()).unwrap().tasks[0].time_spent_seconds,
            Some(3600.0)
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn task_duration_pages_share_incremental_state_without_materializing_documents() {
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.plumb"), "`+ task\n`= title Project\n`- Alpha\n `+ task\n `@ a\n `= focused 2026-09-01T00:00:00Z--\n`- No id\n `+ task\n").unwrap();
        std::fs::write(
            root.join("b.plumb"),
            "`- Beta\n `+ task\n `@ b\n`- Ordinary\n `@ c\n",
        )
        .unwrap();
        let event_path = root.join("day.plumb");
        let events = "`- 2026-10-01T10:00:00Z--11:00 `->{a.plumb#a} `->{a.plumb#a} `->{b.plumb#b} `->{b.plumb#c}\n `+ event\n`- 2026-10-01T12:00:00Z--12:30 `->{a.plumb}\n `+ event\n`- 2026-10-01T13:00:00Z-- `->{a.plumb#a}\n `+ event\n";
        std::fs::write(&event_path, events).unwrap();
        let mut workspace = WebWorkspace::load(&root).unwrap();
        assert_eq!(workspace.workspace.duration_work().events_recomputed, 0);
        let duration = |tasks: &[WebTask], title: &str| {
            tasks
                .iter()
                .find(|task| task.title == title)
                .unwrap()
                .time_spent_seconds
        };
        for tasks in [
            workspace.tasks().unwrap().tasks,
            workspace.query_tasks(&WebQuery::default()).unwrap().tasks,
        ] {
            assert_eq!(duration(&tasks, "Alpha"), Some(1200.0));
            assert_eq!(duration(&tasks, "Beta"), Some(1200.0));
            assert_eq!(duration(&tasks, "Project"), Some(1800.0));
            assert_eq!(duration(&tasks, "No id"), Some(0.0));
        }
        assert_eq!(workspace.workspace.duration_work().events_recomputed, 0);
        let filtered = workspace
            .query_tasks(&WebQuery {
                query: "Alpha".into(),
                limit: Some(1),
                ..WebQuery::default()
            })
            .unwrap();
        assert_eq!(duration(&filtered.tasks, "Alpha"), Some(1200.0));
        let first = workspace
            .query_tasks(&WebQuery {
                limit: Some(1),
                ..WebQuery::default()
            })
            .unwrap();
        let next = workspace
            .query_tasks(&WebQuery {
                limit: Some(1),
                cursor: Some(first.next_cursor.expect("second document page")),
                ..WebQuery::default()
            })
            .unwrap();
        assert_eq!(duration(&next.tasks, "Beta"), Some(1200.0));
        assert_eq!(workspace.workspace.duration_work().events_recomputed, 0);
        assert_eq!(workspace.workspace.documents().count(), 0);
        assert!(workspace
            .documents
            .values()
            .all(|doc| doc.materializations.load(Ordering::Relaxed) == 0));

        let old = workspace.clone();
        std::fs::write(&event_path, events.replace("--11:00", "--12:00")).unwrap();
        workspace.refresh_document(&event_path, 2).unwrap();

        assert_eq!(
            duration(
                &workspace.query_tasks(&WebQuery::default()).unwrap().tasks,
                "Alpha"
            ),
            Some(2400.0)
        );
        assert_eq!(workspace.workspace.duration_work().events_recomputed, 1);
        assert_eq!(workspace.workspace.duration_work().documents_read, 1);
        assert_eq!(
            duration(
                &old.query_tasks(&WebQuery::default()).unwrap().tasks,
                "Alpha"
            ),
            Some(1200.0)
        );

        std::fs::write(&event_path, events.replace("b.plumb#b", "b.plumb#missing")).unwrap();
        workspace.refresh_document(&event_path, 3).unwrap();
        let excluded = workspace.query_tasks(&WebQuery::default()).unwrap();
        assert_eq!(duration(&excluded.tasks, "Alpha"), Some(0.0));
        assert_eq!(duration(&excluded.tasks, "Beta"), Some(0.0));
        assert_eq!(duration(&excluded.tasks, "Project"), Some(1800.0));
        assert!(excluded
            .tasks
            .iter()
            .all(|task| task.time_spent_seconds.is_some()));
        let json = serde_json::to_value(&excluded).unwrap();
        assert!(json["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|task| task["timeSpentSeconds"].is_number()));

        std::fs::write(&event_path, events).unwrap();
        workspace.refresh_document(&event_path, 4).unwrap();
        assert_eq!(
            duration(&workspace.tasks().unwrap().tasks, "Alpha"),
            Some(1200.0)
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn closed_document_queries_do_not_materialize_trees_and_operations_release_them() {
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("a.plumb");
        std::fs::write(&path, "`- Work\n `+ task\n `@ work\n `= depends b.plumb#other\n`- 2026-09-28T10:00:00Z Event\n `+ event\n`->{b.plumb#other}\n`->{image.png `+{embed}}\n").unwrap();
        std::fs::write(root.join("b.plumb"), "`- Other\n `+ task\n `@ other\n").unwrap();
        std::fs::write(root.join("image.png"), b"fixture").unwrap();
        let workspace = WebWorkspace::load(&root).unwrap();
        let id = workspace.document_id(&path).unwrap();
        let mut memory = Workspace::new();
        for name in ["a.plumb", "b.plumb"] {
            let source_path = root.join(name);
            memory.open_document(
                &source_path,
                1,
                std::fs::read_to_string(&source_path).unwrap(),
            );
        }
        let memory = WebWorkspace::from_workspace(&root, memory, 1).unwrap();
        assert_eq!(
            serde_json::to_value(workspace.graph(&GraphQuery::default()).unwrap()).unwrap(),
            serde_json::to_value(memory.graph(&GraphQuery::default()).unwrap()).unwrap()
        );
        let graph = workspace
            .graph_excluding(&GraphQuery::default(), Some("path == 'b.plumb'"))
            .unwrap();
        assert_eq!(graph.nodes.len(), 1);
        assert_eq!(workspace.tasks().unwrap().tasks.len(), 2);
        assert_eq!(workspace.task_candidates("", None, 10).unwrap().len(), 2);
        assert_eq!(
            workspace
                .query_tasks(&WebQuery::default())
                .unwrap()
                .tasks
                .len(),
            2
        );
        let events = workspace.events().unwrap();
        assert_eq!(events.events.len(), 1);
        assert_eq!(
            workspace
                .event_page_for_selection(&events.events[0].key)
                .unwrap()
                .events
                .len(),
            1
        );
        assert!(workspace.note(id).unwrap().is_some());
        assert_eq!(workspace.resources().unwrap().count(), 1);
        assert!(workspace.workspace.documents().next().is_none());
        assert!(workspace
            .documents
            .values()
            .all(|d| d.materializations.load(Ordering::Relaxed) == 0));

        let entry = workspace.document_entry(&path).unwrap().unwrap();
        let weak = Arc::downgrade(&entry.parsed);
        let operation = workspace.operation_workspace_with_entry(entry.clone());
        assert!(Arc::ptr_eq(
            &entry.parsed,
            &operation.get(&path).unwrap().parsed
        ));
        drop(entry);
        drop(operation);
        assert!(weak.upgrade().is_none());
        assert!(workspace.workspace.documents().next().is_none());
        let task = workspace
            .tasks()
            .unwrap()
            .tasks
            .into_iter()
            .find(|t| t.document_id == id)
            .unwrap();
        let before = workspace.documents[&path]
            .materializations
            .load(Ordering::Relaxed);
        workspace
            .focus_task(id, &task.locator, &task.revision)
            .unwrap();
        assert_eq!(
            workspace.documents[&path]
                .materializations
                .load(Ordering::Relaxed),
            before + 1
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn web_cache_paths_are_namespaced_by_compiled_version() {
        let base = Path::new("/cache");
        let root = Path::new("/notes");
        let current = web_semantic_cache_path_in(base, "0.34.1", root);
        let next = web_semantic_cache_path_in(base, "0.34.2", root);

        assert_eq!(current.parent().unwrap().file_name().unwrap(), "0.34.1");
        assert_eq!(next.parent().unwrap().file_name().unwrap(), "0.34.2");
        assert_eq!(current.file_name(), next.file_name());
        assert_ne!(current, next);
    }

    #[test]
    fn builds_graph_with_links_tasks_ghosts_and_bounded_neighborhoods() {
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("a.plumb"),
            "`= title Alpha\n\n`- Old\n\n `+ task\n\n `@ old\n`- A\n\n `+ task\n\n `@ a\n\n `= prev b.plumb#b\n `= depends b.plumb#b\n`- Recurring instance\n\n `+ task\n\n `@ recur\n\n `= prev #old\n\nSee `->{B b.plumb#b}, `->\"b.plumb#b\", `->{b.plumb#b}, `->{self #a}, `->{self again #a}, and `->{missing missing.plumb}.\n",
        )
        .unwrap();
        std::fs::write(root.join("b.plumb"), "`- Beta\n\n `+ task\n\n `@ b\n").unwrap();
        std::fs::write(root.join("broken.plumb"), "`broken{\n").unwrap();
        let workspace = WebWorkspace::load(&root).unwrap();
        let graph = workspace.graph(&GraphQuery::default()).unwrap();
        assert_eq!(
            graph.nodes.iter().filter(|node| !node.unresolved).count(),
            3
        );
        assert!(graph.nodes.iter().any(|node| node.unresolved));
        assert_eq!(
            graph
                .edges
                .iter()
                .filter(|edge| edge.kind == "link")
                .count(),
            4
        );
        assert!(graph.edges.iter().any(|edge| edge.kind == "task-prev"));
        assert!(graph.edges.iter().any(|edge| edge.kind == "task-depends"));
        let limited = workspace
            .graph(&GraphQuery {
                limit: Some(1),
                ..GraphQuery::default()
            })
            .unwrap();
        assert!(!limited.complete);
        assert_eq!(limited.nodes.len(), 1);

        let alpha = workspace
            .document_id(root.join("a.plumb"))
            .unwrap()
            .to_string();
        let local = workspace
            .graph(&GraphQuery {
                current: Some(alpha),
                depth: Some(0),
                ..GraphQuery::default()
            })
            .unwrap();
        assert_eq!(local.nodes.len(), 1);
        assert!(local.edges.is_empty());

        let filtered = workspace
            .graph_excluding(&GraphQuery::default(), Some("path == 'a.plumb'"))
            .unwrap();
        assert!(filtered
            .nodes
            .iter()
            .all(|node| node.path.as_deref() != Some("a.plumb")));
        assert!(filtered.edges.iter().all(|edge| {
            filtered.nodes.iter().any(|node| node.id == edge.source)
                && filtered.nodes.iter().any(|node| node.id == edge.target)
        }));
        let error = workspace
            .graph_excluding(&GraphQuery::default(), Some("path"))
            .unwrap_err();
        assert!(error.contains("must return bool"), "{error}");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn existing_workspace_snapshots_preserve_open_buffer_precedence() {
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("note.plumb");
        std::fs::write(&path, "disk\n").unwrap();
        let mut source_workspace = Workspace::new();
        source_workspace.insert(&path, 9, "`= title Open buffer title\n");
        let web = WebWorkspace::from_workspace(&root, source_workspace, 4).unwrap();
        let graph = web.graph(&GraphQuery::default()).unwrap();
        assert_eq!(graph.revision, 4);
        assert_eq!(graph.nodes[0].title, "Open buffer title");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn closed_document_queries_use_snapshot_bytes_without_materialization() {
        let root = temp_dir();
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("tasks.plumb");
        let first_source = "`- First\n\n `+ task\n\n `@ first\n";
        std::fs::write(&path, first_source).unwrap();
        let first = WebWorkspace::load(&root).unwrap();
        let document_id = first.document_id(&path).unwrap().to_string();
        assert!(first.workspace.get(&path).is_none());
        let warm = WebWorkspace::load_with_revision(&root, 2).unwrap();
        assert!(warm.documents[&path].generation_reused);
        assert!(warm.workspace.get(&path).is_none());
        assert_eq!(
            warm.query_tasks(&WebQuery::default())
                .unwrap()
                .tasks
                .get(0)
                .unwrap()
                .title,
            "First"
        );
        assert!(warm.workspace.get(&path).is_none());

        std::fs::write(&path, "`- Second\n\n `+ task\n\n `@ second\n").unwrap();
        let second = WebWorkspace::load_with_revision(&root, 3).unwrap();
        assert_eq!(
            first.note(&document_id).unwrap().unwrap().source,
            first_source
        );
        assert!(first.workspace.get(&path).is_none());
        assert_eq!(first.tasks().unwrap().tasks.get(0).unwrap().title, "First");
        assert_eq!(
            second.tasks().unwrap().tasks.get(0).unwrap().title,
            "Second"
        );

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cached_task_rows_project_the_live_document_revision_for_mutations() {
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("tasks.plumb");
        let source = "`- Current\n\n `+ task\n\n `@ current\n";
        std::fs::write(&path, source).unwrap();

        let store = SqliteSemanticStore::open_in_memory().unwrap();
        let mut source_workspace = Workspace::with_sqlite_store(store);
        source_workspace.insert_disk(&path, 1, source).unwrap();
        source_workspace.open_document(&path, 9, source);
        let workspace = WebWorkspace::from_workspace(&root, source_workspace, 1).unwrap();

        let snapshot = workspace.tasks().unwrap();
        assert_eq!(snapshot.documents[0].revision, "9");
        assert_eq!(snapshot.tasks.get(0).unwrap().revision, "9");
        assert_eq!(
            workspace.task_candidates("", None, 10).unwrap()[0].revision,
            "9"
        );
        workspace
            .set_task_status(
                &snapshot.tasks.get(0).unwrap().document_id,
                &snapshot.tasks.get(0).unwrap().locator,
                &snapshot.tasks.get(0).unwrap().revision,
                TaskStatus::Canceled,
            )
            .unwrap();

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn paged_task_rows_project_the_live_document_revision() {
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        let path = normalize(&root.join("tasks.plumb"));
        let source = "`- Current\n\n `+ task\n\n `@ current\n";
        std::fs::write(&path, source).unwrap();

        // Keep the persistent task fact at an old revision while exposing a
        // newer live document snapshot through the Web workspace.
        let store = SqliteSemanticStore::open_in_memory().unwrap();
        let mut index = Workspace::with_sqlite_store(store.clone());
        index.insert_disk(&path, 1, source).unwrap();
        let documents = [(
            path.clone(),
            Arc::new(SourceDocument {
                revision: 9,
                source: Arc::from(source),
                generation_reused: false,
                materializations: Default::default(),
            }),
        )]
        .into_iter()
        .collect();
        let workspace = WebWorkspace::from_snapshot(
            &root,
            Workspace::with_sqlite_store(store.readonly_snapshot().unwrap()),
            None,
            documents,
            1,
        )
        .unwrap();

        let page = workspace.query_tasks(&WebQuery::default()).unwrap();
        assert_eq!(page.tasks.len(), 1);
        assert_eq!(page.tasks[0].revision, "9");

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn task_snapshots_expose_workspace_facts_and_status_edits() {
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("tasks.plumb");
        std::fs::write(
            &path,
            "`- Ship release\n\n `+ task\n\n `@ ship\n\n `= priority 8\n `= created 2026-07-25T10:00:00+08:00\n `= due 2099-02-01T10:00:00+08:00\n\n `- Child stays with ship\n\n  `+ task\n\n  `@ child\n\n  `= priority 2\n  `= due 2099-01-01T10:00:00+08:00\n\n `- Urgent child\n\n  `+ task\n\n  `@ urgent-child\n\n  `= priority 9\n\n`- Later\n\n `+ task\n\n `@ later\n\n `= priority 3\n `= wait 2099-01-10T00:00:00+08:00\n `= due 2099-01-15T00:00:00+08:00\n`- Broken\n\n `+ task\n\n `@ broken\n\n `= done 2026-07-25T11:00:00+08:00\n `= canceled 2026-07-25T12:00:00+08:00\n",
        )
        .unwrap();
        let workspace = WebWorkspace::load(&root).unwrap();
        let snapshot = workspace.tasks().unwrap();
        assert_eq!(snapshot.tasks.len(), 5);
        assert_eq!(
            snapshot
                .tasks
                .iter()
                .map(|task| task.id.as_deref().unwrap())
                .collect::<Vec<_>>(),
            ["ship", "urgent-child", "child", "later", "broken"]
        );
        let task = snapshot
            .tasks
            .iter()
            .find(|task| task.id.as_deref() == Some("ship"))
            .unwrap();
        assert_eq!(task.id.as_deref(), Some("ship"));
        assert_eq!(task.state, "ready");
        assert!(task.actionable);
        let later = snapshot
            .tasks
            .iter()
            .find(|task| task.id.as_deref() == Some("later"))
            .unwrap();
        assert_eq!(later.state, "waiting");
        assert_eq!(later.wait_reasons, ["time"]);
        let broken = snapshot
            .tasks
            .iter()
            .find(|task| task.id.as_deref() == Some("broken"))
            .unwrap();
        assert_eq!(broken.state, "conflicted");
        workspace
            .set_task_status(
                &task.document_id,
                &task.locator,
                &task.revision,
                TaskStatus::Done,
            )
            .unwrap();
        let updated = std::fs::read_to_string(&path).unwrap();
        assert!(
            updated.lines().any(|line| {
                let mut fields = line.split_whitespace();
                fields.next() == Some("`=")
                    && fields.next() == Some("done")
                    && fields
                        .next()
                        .is_some_and(|value| value.starts_with("2026-"))
            }),
            "{updated}"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn event_snapshots_and_guarded_mutations_use_source_keys() {
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("agenda.plumb");
        std::fs::write(&path, "`# Agenda\n").unwrap();
        let workspace = WebWorkspace::load(&root).unwrap();
        let document = workspace.events().unwrap().documents[0].clone();
        workspace
            .create_event(
                &document.id,
                &document.revision,
                &WebEventInput {
                    title: "Review".to_string(),
                    at: None,
                    start: Some("2026-07-30T06:00:00Z".to_string()),
                    end: Some("2026-07-30T07:00:00Z".to_string()),
                    tasks: vec!["#write".to_string()],
                },
            )
            .unwrap();
        let workspace = WebWorkspace::load(&root).unwrap();
        let event = workspace.events().unwrap().events[0].clone();
        assert!(event.id.is_none());
        workspace
            .update_event(
                &event.document_id,
                &event.locator,
                &event.revision,
                &WebEventInput {
                    title: "Updated".to_string(),
                    at: Some("2026-07-30T08:00:00Z".to_string()),
                    start: None,
                    end: None,
                    tasks: Vec::new(),
                },
            )
            .unwrap();
        let workspace = WebWorkspace::load(&root).unwrap();
        let updated = workspace.events().unwrap().events[0].clone();
        assert!(updated.id.is_none());
        assert_eq!(updated.title, "Updated");
        assert_eq!(updated.at.as_deref(), Some("2026-07-30T08:00:00+00:00"));
        assert_eq!(updated.end, None);
        assert_eq!(
            workspace.update_event(
                &updated.document_id,
                &updated.locator,
                "stale",
                &WebEventInput {
                    title: "Conflict".to_string(),
                    at: Some("2026-07-30T08:00:00Z".to_string()),
                    start: None,
                    end: None,
                    tasks: Vec::new(),
                },
            ),
            Err("event document changed; refresh before retrying".to_string())
        );
        workspace
            .delete_event(&updated.document_id, &updated.locator, &updated.revision)
            .unwrap();
        assert!(WebWorkspace::load(&root)
            .unwrap()
            .events()
            .unwrap()
            .events
            .is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn agenda_page_projects_open_schedule_as_running() {
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("day.plumb"), "`= date 2026-09-26\n`= timezone +08:00\n\n`- 08:00-- Working\n `+ event\n").unwrap();
        let workspace = WebWorkspace::load(&root).unwrap();
        let page = workspace.event_page(None, None).unwrap();
        assert_eq!(page.events.len(), 1);
        let event = &page.events[0];
        assert_eq!(event.start.as_deref(), Some("2026-09-26T08:00:00+08:00"));
        assert!(event.at.is_none());
        assert!(event.end.is_none());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn event_snapshots_sort_rfc3339_values_by_instant() {
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("agenda.plumb"),
            "`= date 2026-07-30\n`= timezone +00:00\n\n`- 10:30 Early\n\n `+ event\n\n `= timezone +05:00\n`- 06:00 Later\n\n `+ event\n",
        )
        .unwrap();
        let workspace = WebWorkspace::load(&root).unwrap();
        assert_eq!(
            workspace
                .events()
                .unwrap()
                .events
                .iter()
                .map(|event| event.title.as_str())
                .collect::<Vec<_>>(),
            ["Early", "Later"]
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn event_pages_are_bounded_and_reach_invalid_times() {
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        let mut source = String::new();
        for day in 1..=250 {
            source.push_str(&format!(
                "`- Future {day}\n\n `+ event\n\n `= at 2027-01-01T00:00:00+00:00\n"
            ));
        }
        source.push_str("`- Invalid\n\n `+ event\n");
        std::fs::write(root.join("agenda.plumb"), source).unwrap();
        let workspace = WebWorkspace::load(&root).unwrap();
        let first = workspace.event_page(None, None).unwrap();
        assert_eq!(first.events.len(), 120);
        assert!(first.earlier_cursor.is_none());
        let second = workspace
            .event_page(first.later_cursor.as_deref(), Some("later"))
            .unwrap();
        assert_eq!(second.events.len(), 131);
        assert!(second.events.last().unwrap().at.is_none());
        assert!(second.events.last().unwrap().start.is_none());
        assert!(second.later_cursor.is_none());
        assert_ne!(first.events.last().unwrap().key, second.events[0].key);
        let selected = second.events.last().unwrap().key.clone();
        let anchored = workspace.event_page_for_selection(&selected).unwrap();
        assert!(anchored.events.iter().any(|event| event.key == selected));
        assert!(anchored.events.len() <= 240);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn idless_tasks_use_exact_indexed_offsets_for_status_edits() {
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("tasks.plumb");
        let source =
            "`- 完成任务后查看修改后任务的内容\n\n `+ task\n\n `= created 2026-07-25T10:00:00+08:00\n";
        std::fs::write(&path, source).unwrap();
        let workspace = WebWorkspace::load(&root).unwrap();
        let task = workspace.tasks().unwrap().tasks.into_iter().next().unwrap();
        let WebTaskLocator::Offset { offset } = task.locator else {
            panic!("idless task must use an offset locator");
        };

        let error = workspace
            .set_task_status(
                &task.document_id,
                &WebTaskLocator::Offset { offset: offset + 1 },
                &task.revision,
                TaskStatus::Done,
            )
            .unwrap_err();
        assert!(error.contains("position changed"), "{error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), source);

        workspace
            .set_task_status(
                &task.document_id,
                &WebTaskLocator::Offset { offset },
                &task.revision,
                TaskStatus::Done,
            )
            .unwrap();
        let updated = std::fs::read_to_string(&path).unwrap();
        assert!(
            updated.lines().any(|line| {
                let mut fields = line.split_whitespace();
                fields.next() == Some("`=")
                    && fields.next() == Some("done")
                    && fields
                        .next()
                        .is_some_and(|value| value.starts_with("2026-"))
            }),
            "{updated}"
        );
        let refreshed = WebWorkspace::load_with_revision(&root, 2).unwrap();
        let completed = refreshed.tasks().unwrap().tasks.into_iter().next().unwrap();
        assert_eq!(completed.key, task.key);
        assert_eq!(completed.state, "done");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn structured_task_authoring_is_guarded_and_supports_reparenting() {
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("tasks.plumb");
        std::fs::write(
            &path,
            "`- Parent\n\n `+ task\n\n `@ parent\n\n `= custom keep\n",
        )
        .unwrap();
        let workspace = WebWorkspace::load(&root).unwrap();
        let snapshot = workspace.tasks().unwrap();
        let document = &snapshot.documents[0];
        let parent = &snapshot.tasks.get(0).unwrap();
        workspace
            .create_task(
                &document.id,
                &document.revision,
                &WebTaskInput {
                    title: "Created child".to_string(),
                    created: None,
                    due: Some("2026-08-01T10:00:00Z".to_string()),
                    wait: None,
                    recur: None,
                    prev: None,
                    depends: Vec::new(),
                    priority: Some(4),
                },
                &WebTaskPlacement {
                    parent: Some(parent.locator.clone()),
                    after: None,
                },
            )
            .unwrap();
        let refreshed = WebWorkspace::load_with_revision(&root, 2).unwrap();
        let snapshot = refreshed.tasks().unwrap();
        let child = snapshot
            .tasks
            .iter()
            .find(|task| task.title == "Created child")
            .unwrap();
        assert_eq!(child.depth, 1);
        assert!(child.id.is_some());
        let parent = snapshot
            .tasks
            .iter()
            .find(|task| task.id.as_deref() == Some("parent"))
            .unwrap();
        refreshed
            .update_task_fields(
                &child.document_id,
                &child.locator,
                &child.revision,
                &WebTaskInput {
                    title: "Updated child".to_string(),
                    created: child.created.clone(),
                    due: None,
                    wait: None,
                    recur: None,
                    prev: None,
                    depends: Vec::new(),
                    priority: Some(-1),
                },
                Some(&WebTaskPlacement {
                    parent: None,
                    after: Some(parent.locator.clone()),
                }),
            )
            .unwrap();
        let final_workspace = WebWorkspace::load_with_revision(&root, 3).unwrap();
        let updated = final_workspace
            .tasks()
            .unwrap()
            .tasks
            .into_iter()
            .find(|task| task.title == "Updated child")
            .unwrap();
        assert_eq!(updated.depth, 0);
        assert_eq!(updated.priority, Some(-1));
        assert!(updated.due.is_none());
        assert!(updated.recur.is_none());
        let source = std::fs::read_to_string(&path).unwrap();
        assert!(source.contains("`= custom keep"), "{source}");
        assert!(refreshed
            .create_task(
                &document.id,
                &document.revision,
                &WebTaskInput {
                    title: "Stale".to_string(),
                    created: None,
                    due: None,
                    wait: None,
                    recur: None,
                    prev: None,
                    depends: Vec::new(),
                    priority: None,
                },
                &WebTaskPlacement::default(),
            )
            .unwrap_err()
            .contains("changed"));

        let externally_changed = WebWorkspace::load_with_revision(&root, 4).unwrap();
        let snapshot = externally_changed.tasks().unwrap();
        let document = &snapshot.documents[0];
        let external = format!(
            "{}\n`note External edit\n",
            std::fs::read_to_string(&path).unwrap()
        );
        std::fs::write(&path, &external).unwrap();
        let error = externally_changed
            .create_task(
                &document.id,
                &document.revision,
                &WebTaskInput {
                    title: "Must not overwrite".to_string(),
                    created: None,
                    due: None,
                    wait: None,
                    recur: None,
                    prev: None,
                    depends: Vec::new(),
                    priority: None,
                },
                &WebTaskPlacement::default(),
            )
            .unwrap_err();
        assert!(error.contains("changed on disk"), "{error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), external);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn updates_and_reparents_idless_tasks_without_an_intermediate_parse() {
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("tasks.plumb");
        std::fs::write(
            &path,
            "`- Parent\n\n `+ task\n\n `@ parent\n\n `- Idless child\n\n  `+ task\n\n  `= custom keep\n",
        )
        .unwrap();
        let workspace = WebWorkspace::load(&root).unwrap();
        let snapshot = workspace.tasks().unwrap();
        let parent = snapshot
            .tasks
            .iter()
            .find(|task| task.id.as_deref() == Some("parent"))
            .unwrap();
        let child = snapshot
            .tasks
            .iter()
            .find(|task| task.title == "Idless child")
            .unwrap();
        assert!(child.id.is_none());
        workspace
            .update_task_fields(
                &child.document_id,
                &child.locator,
                &child.revision,
                &WebTaskInput {
                    title: "Renamed idless child".to_string(),
                    created: child.created.clone(),
                    due: None,
                    wait: None,
                    recur: None,
                    prev: None,
                    depends: Vec::new(),
                    priority: Some(-2),
                },
                Some(&WebTaskPlacement {
                    parent: None,
                    after: Some(parent.locator.clone()),
                }),
            )
            .unwrap();
        let updated = std::fs::read_to_string(&path).unwrap();
        assert!(
            updated.contains("`- Renamed idless child\n\n `+ task\n"),
            "{updated}"
        );
        assert!(
            updated
                .lines()
                .any(|line| line.split_whitespace().eq(["`=", "custom", "keep"])),
            "{updated}"
        );
        let refreshed = WebWorkspace::load_with_revision(&root, 2).unwrap();
        let task = refreshed
            .tasks()
            .unwrap()
            .tasks
            .into_iter()
            .find(|task| task.title == "Renamed idless child")
            .unwrap();
        assert_eq!(task.depth, 0);
        assert_eq!(task.priority, Some(-2));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn structured_task_authoring_resolves_indexed_dependencies_and_rejects_bad_fields() {
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        let a_path = root.join("a.plumb");
        let b_path = root.join("b.plumb");
        std::fs::write(&a_path, "`- A\n\n `+ task\n\n `@ a\n").unwrap();
        std::fs::write(&b_path, "`- B\n\n `+ task\n\n `@ b\n").unwrap();
        let workspace = WebWorkspace::load(&root).unwrap();
        let snapshot = workspace.tasks().unwrap();
        let a = snapshot
            .tasks
            .iter()
            .find(|task| task.id.as_deref() == Some("a"))
            .unwrap();
        let b = snapshot
            .tasks
            .iter()
            .find(|task| task.id.as_deref() == Some("b"))
            .unwrap();
        let a_document = snapshot
            .documents
            .iter()
            .find(|document| document.id == a.document_id)
            .unwrap();
        let dependency = WebTaskReferenceInput {
            document_id: b.document_id.clone(),
            locator: b.locator.clone(),
        };
        workspace
            .update_task_fields(
                &a.document_id,
                &a.locator,
                &a.revision,
                &WebTaskInput {
                    title: a.title.clone(),
                    created: a.created.clone(),
                    due: None,
                    wait: None,
                    recur: None,
                    prev: Some(dependency.clone()),
                    depends: vec![dependency],
                    priority: None,
                },
                None,
            )
            .unwrap();
        let source = std::fs::read_to_string(&a_path).unwrap();
        assert!(
            source
                .lines()
                .any(|line| line.split_whitespace().eq(["`=", "prev", "b.plumb#b"])),
            "{source}"
        );
        assert!(
            source
                .lines()
                .any(|line| line.split_whitespace().eq(["`=", "depends", "b.plumb#b"])),
            "{source}"
        );

        let refreshed = WebWorkspace::load_with_revision(&root, 2).unwrap();
        let snapshot = refreshed.tasks().unwrap();
        let b = snapshot
            .tasks
            .iter()
            .find(|task| task.id.as_deref() == Some("b"))
            .unwrap();
        let a = snapshot
            .tasks
            .iter()
            .find(|task| task.id.as_deref() == Some("a"))
            .unwrap();
        assert_eq!(a.prev_on.as_deref(), Some("b.plumb#b"));
        let original_b = std::fs::read_to_string(&b_path).unwrap();
        let cycle = refreshed
            .update_task_fields(
                &b.document_id,
                &b.locator,
                &b.revision,
                &WebTaskInput {
                    title: b.title.clone(),
                    created: b.created.clone(),
                    due: None,
                    wait: None,
                    recur: None,
                    prev: None,
                    depends: vec![WebTaskReferenceInput {
                        document_id: a.document_id.clone(),
                        locator: a.locator.clone(),
                    }],
                    priority: None,
                },
                None,
            )
            .unwrap_err();
        assert!(cycle.contains("cycle"), "{cycle}");
        assert_eq!(std::fs::read_to_string(&b_path).unwrap(), original_b);

        let bad_datetime = refreshed
            .create_task(
                &a_document.id,
                &refreshed
                    .tasks()
                    .unwrap()
                    .documents
                    .iter()
                    .find(|document| document.id == a_document.id)
                    .unwrap()
                    .revision,
                &WebTaskInput {
                    title: "Bad date".to_string(),
                    created: None,
                    due: Some("tomorrow".to_string()),
                    wait: None,
                    recur: None,
                    prev: None,
                    depends: Vec::new(),
                    priority: None,
                },
                &WebTaskPlacement::default(),
            )
            .unwrap_err();
        assert!(bad_datetime.contains("RFC 3339"), "{bad_datetime}");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn web_cel_tags_use_current_direct_owner_facts_and_preserve_snapshots() {
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("a.plumb");
        let source = concat!(
            "`= title Project\n`+ task\n`= tags project/xxx\n",
            "`- Parent\n `+ task\n `@ parent\n",
            " `- Child\n  `+ task\n  `@ child\n  `= tags selected\n",
            "See `->{missing.plumb}.\n",
        );
        std::fs::write(&path, source).unwrap();
        std::fs::write(
            root.join("b.plumb"),
            "`= title Other\n`- Block\n `= tags project/xxx\n",
        )
        .unwrap();
        let mut workspace = WebWorkspace::load(&root).unwrap();
        let graph_query = WebQuery {
            filters: vec!["tags.contains('project/xxx')".into()],
            ..WebQuery::default()
        };
        let graph = workspace.query_graph(&graph_query, None).unwrap();
        assert_eq!(
            graph
                .nodes
                .iter()
                .map(|n| n.title.as_str())
                .collect::<Vec<_>>(),
            ["Project"]
        );
        let empty = workspace
            .query_graph(
                &WebQuery {
                    filters: vec!["tags == []".into()],
                    ..WebQuery::default()
                },
                None,
            )
            .unwrap();
        assert!(empty.nodes.iter().any(|n| n.title == "Other"));
        assert!(empty.nodes.iter().any(|n| n.unresolved));
        assert!(empty.nodes.iter().all(|n| n.title != "Project"));
        let excluded = workspace
            .query_graph(&WebQuery::default(), Some("'project/xxx' in tags"))
            .unwrap();
        assert!(excluded.nodes.iter().all(|n| n.title != "Project"));
        let tasks = workspace
            .query_tasks(&WebQuery {
                filters: vec!["tags.contains('selected')".into()],
                presets: vec!["ready".into()],
                ..WebQuery::default()
            })
            .unwrap();
        assert_eq!(
            tasks
                .tasks
                .iter()
                .filter(|t| t.matched)
                .map(|t| t.title.as_str())
                .collect::<Vec<_>>(),
            ["Child"]
        );
        assert!(tasks
            .tasks
            .iter()
            .any(|t| t.title == "Parent" && !t.matched));
        assert!(tasks
            .tasks
            .iter()
            .any(|t| t.title == "Project" && !t.matched));
        let document = workspace.query_tasks(&graph_query).unwrap();
        assert_eq!(
            document
                .tasks
                .iter()
                .map(|t| t.title.as_str())
                .collect::<Vec<_>>(),
            ["Project"]
        );
        // Warm filters must not rescan tags or materialize source documents.
        workspace.query_graph(&graph_query, None).unwrap();
        assert_eq!(
            workspace.workspace.tag_query_work(),
            plumb_workspace::TagQueryWork::default()
        );
        assert!(workspace
            .documents
            .values()
            .all(|doc| doc.materializations.load(Ordering::Relaxed) == 0));
        let old = workspace.clone();
        std::fs::write(&path, source.replace("project/xxx", "project/new")).unwrap();
        workspace.refresh_document(&path, 2).unwrap();
        assert!(workspace
            .query_graph(&graph_query, None)
            .unwrap()
            .nodes
            .is_empty());
        assert_eq!(old.query_graph(&graph_query, None).unwrap().nodes.len(), 1);
        assert!(workspace
            .query_tasks(&graph_query)
            .unwrap()
            .tasks
            .is_empty());
        assert_eq!(old.query_tasks(&graph_query).unwrap().tasks.len(), 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn web_queries_compose_filters_and_preserve_task_subtrees() {
        let legacy: WebQuery = serde_json::from_str(r#"{"sort":"priority"}"#).unwrap();
        assert_eq!(legacy.sort, [QuerySort::Priority]);
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("a.plumb"),
            "`- Parent\n\n `+ task\n\n `@ parent\n\n `= priority 3\n `= due 2099-02-01T00:00:00Z\n\n `- Needle child\n\n  `+ task\n\n  `@ matching\n\n  `= priority 20\n  `= due 2099-01-01T00:00:00Z\n\n `- Quiet child\n\n  `+ task\n\n  `@ quiet\n\n  `= priority 30\n\n`- Needle first\n\n `+ task\n\n `@ first\n\n `= priority 8\n `= due 2099-01-15T00:00:00Z\n`- Needle done\n\n `+ task\n\n `@ done\n\n `= done 2026-07-27T00:00:00Z\n",
        )
        .unwrap();
        let workspace = WebWorkspace::load(&root).unwrap();

        let source = workspace
            .query_tasks(&WebQuery {
                view: WebView::Tasks,
                query: "needle".to_string(),
                ..WebQuery::default()
            })
            .unwrap();
        assert!(source.all_tasks.is_empty());
        let candidates = workspace.task_candidates("", None, 50).unwrap();
        assert_eq!(candidates.len(), 5);
        assert_eq!(
            workspace.task_candidates("Needle", None, 2).unwrap().len(),
            2
        );
        let document_id = candidates[0].document_id.as_str();
        assert!(workspace
            .task_candidates("", Some(document_id), 3)
            .unwrap()
            .iter()
            .all(|candidate| candidate.document_id == document_id));
        let matching = candidates
            .iter()
            .find(|task| task.id.as_deref() == Some("matching"))
            .unwrap();
        assert_eq!(
            candidates
                .iter()
                .find(|task| Some(task.key.as_str()) == matching.parent_key.as_deref())
                .and_then(|task| task.id.as_deref()),
            Some("parent")
        );
        assert_eq!(
            source
                .tasks
                .iter()
                .map(|task| task.id.as_deref().unwrap())
                .collect::<Vec<_>>(),
            ["parent", "matching", "first", "done"]
        );
        assert!(!source.tasks[0].matched);
        assert_eq!(source.tasks.iter().filter(|task| task.matched).count(), 3);
        let due = workspace
            .query_tasks(&WebQuery {
                view: WebView::Tasks,
                query: "needle".to_string(),
                sort: vec![QuerySort::Due],
                ..WebQuery::default()
            })
            .unwrap();
        assert_eq!(
            due.tasks
                .iter()
                .map(|task| task.id.as_deref().unwrap())
                .collect::<Vec<_>>(),
            ["parent", "matching", "first", "done"]
        );
        let priority = workspace
            .query_tasks(&WebQuery {
                view: WebView::Tasks,
                query: "needle".to_string(),
                sort: vec![QuerySort::Priority],
                ..WebQuery::default()
            })
            .unwrap();
        assert_eq!(
            priority
                .tasks
                .iter()
                .map(|task| task.id.as_deref().unwrap())
                .collect::<Vec<_>>(),
            ["parent", "matching", "first", "done"]
        );
        let all_by_priority = workspace
            .query_tasks(&WebQuery {
                view: WebView::Tasks,
                sort: vec![QuerySort::Priority],
                ..WebQuery::default()
            })
            .unwrap();
        assert_eq!(
            all_by_priority
                .tasks
                .iter()
                .map(|task| task.id.as_deref().unwrap())
                .collect::<Vec<_>>(),
            ["parent", "quiet", "matching", "first", "done"]
        );
        let priority_filter = workspace
            .query_tasks(&WebQuery {
                view: WebView::Tasks,
                filters: vec!["priority != null && priority >= 8".to_string()],
                ..WebQuery::default()
            })
            .unwrap();
        assert_eq!(priority_filter.tasks.len(), 4);
        assert_eq!(priority_filter.tasks.iter().filter(|task| task.matched).count(), 3);
        let ready = workspace
            .query_tasks(&WebQuery {
                view: WebView::Tasks,
                presets: vec!["ready".to_string()],
                filter: "title.contains('Needle')".to_string(),
                ..WebQuery::default()
            })
            .unwrap();
        assert_eq!(ready.tasks.len(), 3);
        assert_eq!(ready.tasks.iter().filter(|task| task.matched).count(), 2);
        let ready_or_done = workspace
            .query_tasks(&WebQuery {
                view: WebView::Tasks,
                presets: vec!["ready".to_string(), "done".to_string()],
                ..WebQuery::default()
            })
            .unwrap();
        assert_eq!(ready_or_done.tasks.len(), 5);
        let multiple_custom = workspace
            .query_tasks(&WebQuery {
                view: WebView::Tasks,
                filters: vec![
                    "title.contains('Needle')".to_string(),
                    "state == 'ready'".to_string(),
                ],
                ..WebQuery::default()
            })
            .unwrap();
        assert_eq!(multiple_custom.tasks.len(), 3);
        assert_eq!(multiple_custom.tasks.iter().filter(|task| task.matched).count(), 2);
        let numbered_error = workspace
            .query_tasks(&WebQuery {
                view: WebView::Tasks,
                filters: vec!["actionable".to_string(), "title".to_string()],
                ..WebQuery::default()
            })
            .unwrap_err();
        assert_eq!(numbered_error.source, "custom:2");
        let error = workspace
            .query_tasks(&WebQuery {
                view: WebView::Tasks,
                filter: "title".to_string(),
                ..WebQuery::default()
            })
            .unwrap_err();
        assert_eq!(error.source, "custom");
        assert!(
            error.message.contains("must return bool"),
            "{}",
            error.message
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn task_sorts_aggregate_documents_and_never_split_their_trees() {
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("a.plumb"),
            "`- A late\n\n `+ task\n\n `@ a-late\n\n `= priority -5\n `= due 2099-03-01T00:00:00Z\n`- A promoted\n\n `+ task\n\n `@ a-promoted\n\n `= priority -10\n\n `- A urgent\n\n  `+ task\n\n  `@ a-urgent\n\n  `= priority 30\n\n`- A early\n\n `+ task\n\n `@ a-early\n\n `= due 2099-01-01T00:15:00-01:00\n",
        )
        .unwrap();
        std::fs::write(
            root.join("b.plumb"),
            "`- B high\n\n `+ task\n\n `@ b-high\n\n `= priority 20\n `= due 2099-01-01T01:00:00+02:00\n`- B other\n\n `+ task\n\n `@ b-other\n\n `= priority 15\n",
        )
        .unwrap();
        std::fs::write(
            root.join("c.plumb"),
            "`- C negative\n\n `+ task\n\n `@ c-negative\n\n `= priority -1\n",
        )
        .unwrap();
        std::fs::write(
            root.join("d.plumb"),
            "`- D default\n\n `+ task\n\n `@ d-default\n",
        )
        .unwrap();
        let workspace = WebWorkspace::load(&root).unwrap();

        let priority = workspace
            .query_tasks(&WebQuery {
                view: WebView::Tasks,
                sort: vec![QuerySort::Priority],
                ..WebQuery::default()
            })
            .unwrap();
        assert_eq!(
            priority
                .tasks
                .iter()
                .map(|task| task.id.as_deref().unwrap())
                .collect::<Vec<_>>(),
            [
                "a-promoted",
                "a-urgent",
                "a-early",
                "a-late",
                "b-high",
                "b-other",
                "c-negative",
                "d-default",
            ]
        );

        let due = workspace
            .query_tasks(&WebQuery {
                view: WebView::Tasks,
                sort: vec![QuerySort::Due],
                ..WebQuery::default()
            })
            .unwrap();
        assert_eq!(
            due.tasks
                .iter()
                .map(|task| task.id.as_deref().unwrap())
                .collect::<Vec<_>>(),
            [
                "b-high",
                "b-other",
                "a-early",
                "a-late",
                "a-promoted",
                "a-urgent",
                "c-negative",
                "d-default",
            ]
        );
        for tasks in [&priority.tasks, &due.tasks] {
            let paths = tasks
                .iter()
                .map(|task| task.path.as_str())
                .collect::<Vec<_>>();
            for path in ["a.plumb", "b.plumb", "c.plumb", "d.plumb"] {
                let positions = paths
                    .iter()
                    .enumerate()
                    .filter_map(|(index, candidate)| (*candidate == path).then_some(index))
                    .collect::<Vec<_>>();
                assert!(positions.windows(2).all(|pair| pair[1] == pair[0] + 1));
            }
        }
        let first_page_query = WebQuery {
            view: WebView::Tasks,
            sort: vec![QuerySort::Priority],
            limit: Some(1),
            ..WebQuery::default()
        };
        let limited = workspace.query_tasks(&first_page_query).unwrap();
        assert!(!limited.complete);
        assert_eq!(limited.tasks.len(), 4);
        assert!(limited.tasks.iter().all(|task| task.path == "a.plumb"));
        let second_page = workspace
            .query_tasks(&WebQuery {
                cursor: limited.next_cursor.clone(),
                ..first_page_query.clone()
            })
            .unwrap();
        assert!(second_page.tasks.iter().all(|task| task.path != "a.plumb"));
        assert!(
            workspace
                .query_tasks(&WebQuery {
                    query: "changed".to_string(),
                    cursor: limited.next_cursor,
                    ..first_page_query
                })
                .unwrap_err()
                .source
                == "cursor"
        );

        let retained = workspace.query_tasks(&WebQuery {
            view: WebView::Tasks,
            sort: vec![QuerySort::Due],
            limit: Some(1),
            retained_documents: vec![workspace.document_id(root.join("a.plumb")).unwrap().to_string()],
            ..WebQuery::default()
        }).unwrap();
        assert!(retained.tasks.iter().any(|task| task.path == "a.plumb"));
        assert!(retained.tasks.iter().any(|task| task.path == "b.plumb"));
        assert!(retained.tasks.iter().all(|task| task.path == "a.plumb" || task.path == "b.plumb"));

        let due_then_priority = workspace
            .query_tasks(&WebQuery {
                view: WebView::Tasks,
                sort: vec![QuerySort::Due, QuerySort::Priority, QuerySort::Due],
                ..WebQuery::default()
            })
            .unwrap();
        assert_eq!(
            due_then_priority
                .tasks
                .iter()
                .map(|task| task.id.as_deref().unwrap())
                .collect::<Vec<_>>(),
            [
                "b-high",
                "b-other",
                "a-early",
                "a-late",
                "a-promoted",
                "a-urgent",
                "c-negative",
                "d-default",
            ]
        );
        let empty_source = workspace
            .query_tasks(&WebQuery {
                view: WebView::Tasks,
                sort: Vec::new(),
                ..WebQuery::default()
            })
            .unwrap();
        assert_eq!(
            empty_source
                .tasks
                .iter()
                .map(|task| task.id.as_deref().unwrap())
                .collect::<Vec<_>>(),
            [
                "a-late",
                "a-promoted",
                "a-urgent",
                "a-early",
                "b-high",
                "b-other",
                "c-negative",
                "d-default",
            ]
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn priority_sort_promotes_open_dependencies() {
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("tasks.plumb"),
            "`- Medium\n\n `+ task\n\n `@ medium\n\n `= priority 20\n`- Blocker\n\n `+ task\n\n `@ blocker\n\n `= priority -5\n`- Urgent\n\n `+ task\n\n `@ urgent\n\n `= priority 50\n `= depends #blocker\n",
        )
        .unwrap();
        let workspace = WebWorkspace::load(&root).unwrap();

        let snapshot = workspace
            .query_tasks(&WebQuery {
                view: WebView::Tasks,
                sort: vec![QuerySort::Priority],
                ..WebQuery::default()
            })
            .unwrap();
        assert_eq!(
            snapshot
                .tasks
                .iter()
                .map(|task| (task.id.as_deref().unwrap(), task.effective_priority))
                .collect::<Vec<_>>(),
            [("blocker", 50), ("urgent", 50), ("medium", 20)]
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn filtered_tasks_do_not_contribute_to_effective_priority() {
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("a.plumb"),
            "`- Closed\n\n `+ task\n\n `@ closed\n\n `= priority 100\n `= done 2026-07-31T10:00:00Z\n`- Low active\n\n `+ task\n\n `@ low\n\n `= priority 1\n",
        )
        .unwrap();
        std::fs::write(
            root.join("b.plumb"),
            "`- Important active\n\n `+ task\n\n `@ important\n\n `= priority 10\n",
        )
        .unwrap();
        let workspace = WebWorkspace::load(&root).unwrap();

        let ready = workspace
            .query_tasks(&WebQuery {
                view: WebView::Tasks,
                presets: vec!["ready".to_string()],
                sort: vec![QuerySort::Priority],
                ..WebQuery::default()
            })
            .unwrap();
        assert_eq!(
            ready
                .tasks
                .iter()
                .map(|task| task.id.as_deref().unwrap())
                .collect::<Vec<_>>(),
            ["important", "low"]
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn graph_queries_filter_after_traversal_and_remove_hidden_endpoints() {
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.plumb"), "`->{B b.plumb}\n").unwrap();
        std::fs::write(
            root.join("b.plumb"),
            "`->{C c.plumb}\n\n`- Work\n\n `+ task\n",
        )
        .unwrap();
        std::fs::write(root.join("c.plumb"), "C\n").unwrap();
        std::fs::write(root.join("orphan.plumb"), "Orphan\n").unwrap();
        let workspace = WebWorkspace::load(&root).unwrap();
        let a = workspace
            .document_id(root.join("a.plumb"))
            .unwrap()
            .to_string();
        let graph = workspace
            .query_graph(
                &WebQuery {
                    presets: vec!["has-tasks".to_string()],
                    traversal: GraphQuery {
                        current: Some(a),
                        depth: Some(2),
                        direction: GraphDirection::Outgoing,
                        ..GraphQuery::default()
                    },
                    ..WebQuery::default()
                },
                None,
            )
            .unwrap();
        assert_eq!(graph.nodes.len(), 1);
        assert_eq!(graph.nodes[0].path.as_deref(), Some("b.plumb"));
        assert!(graph.edges.is_empty());

        let orphans = workspace
            .query_graph(
                &WebQuery {
                    presets: vec!["orphans".to_string()],
                    ..WebQuery::default()
                },
                None,
            )
            .unwrap();
        assert_eq!(orphans.nodes.len(), 1);
        assert_eq!(orphans.nodes[0].path.as_deref(), Some("orphan.plumb"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn graph_search_projects_visibility_over_a_revision_bound_basis() {
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.plumb"), "`= title Alpha\n\n`->{b.plumb}\n").unwrap();
        std::fs::write(root.join("b.plumb"), "`= title Beta\n\n`->{c.plumb}\n").unwrap();
        std::fs::write(root.join("c.plumb"), "`= title Gamma\n").unwrap();
        let mut workspace = WebWorkspace::load(&root).unwrap();
        let query = WebQuery {
            query: "Beta".into(),
            ..WebQuery::default()
        };
        let first = workspace.query_graph_presentation(&query, None).unwrap();
        let basis = first.graph.as_ref().unwrap();
        assert_eq!(
            basis.nodes.len(),
            3,
            "initial fuzzy search installs the full basis"
        );
        assert_eq!(basis.edges.len(), 2, "hidden endpoints remain in the basis");
        assert_eq!(
            first.visible_nodes,
            [workspace.document_id(root.join("b.plumb")).unwrap()]
        );
        assert!(first.complete);

        for text in ["Alpha", "", "zzzznonexistent"] {
            let projection = workspace
                .query_graph_presentation(
                    &WebQuery {
                        query: text.into(),
                        graph_revision: Some(first.revision),
                        ..WebQuery::default()
                    },
                    None,
                )
                .unwrap();
            assert!(
                projection.graph.is_none(),
                "same revision only transfers identities"
            );
            assert_eq!(projection.revision, first.revision);
            assert_eq!(
                projection.visible_nodes.len(),
                if text.is_empty() {
                    3
                } else if text == "Alpha" {
                    1
                } else {
                    0
                }
            );
            assert!(projection.complete);
        }
        let stale = workspace
            .query_graph_presentation(
                &WebQuery {
                    graph_revision: Some(first.revision.wrapping_add(1)),
                    ..WebQuery::default()
                },
                None,
            )
            .unwrap();
        assert_eq!(
            stale.graph.as_ref(),
            Some(basis),
            "stale revision receives the current basis"
        );

        let limited = workspace
            .query_graph_presentation(
                &WebQuery {
                    limit: Some(1),
                    ..WebQuery::default()
                },
                None,
            )
            .unwrap();
        assert_eq!(
            limited.graph.as_ref(),
            Some(basis),
            "result limit does not change the basis"
        );
        assert_eq!(limited.visible_nodes.len(), 1);
        assert!(!limited.complete);

        let truncated = workspace
            .query_graph_presentation(
                &WebQuery {
                    query: "Beta".into(),
                    traversal: GraphQuery {
                        limit: Some(1),
                        ..GraphQuery::default()
                    },
                    ..WebQuery::default()
                },
                None,
            )
            .unwrap();
        assert_eq!(truncated.graph.as_ref().unwrap().nodes.len(), 1);
        assert!(
            truncated.visible_nodes.is_empty(),
            "search only filters the installed basis"
        );
        assert!(!truncated.complete);
        std::fs::write(root.join("b.plumb"), "`= title Changed\n\n`->{c.plumb}\n").unwrap();
        workspace
            .refresh_document(root.join("b.plumb"), first.revision + 1)
            .unwrap();
        let updated = workspace
            .query_graph_presentation(
                &WebQuery {
                    query: "Changed".into(),
                    graph_revision: Some(first.revision),
                    ..WebQuery::default()
                },
                None,
            )
            .unwrap();
        assert_eq!(updated.revision, first.revision + 1);
        assert_eq!(updated.visible_nodes.len(), 1);
        let updated_basis = updated.graph.unwrap();
        assert_eq!(updated_basis.revision, updated.revision);
        assert!(updated_basis
            .nodes
            .iter()
            .any(|node| node.title == "Changed"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn web_workspace_uses_workspace_ignore_files() {
        let root = temp_dir();
        std::fs::create_dir_all(root.join("private")).unwrap();
        std::fs::write(root.join(".ignore"), "private/\n").unwrap();
        std::fs::write(root.join("public.plumb"), "Public\n").unwrap();
        std::fs::write(root.join("private/note.plumb"), "Private\n").unwrap();

        let first = WebWorkspace::load(&root).unwrap();
        assert_eq!(first.graph(&GraphQuery::default()).unwrap().nodes.len(), 1);
        std::fs::write(root.join("private/note.plumb"), "Changed private\n").unwrap();
        let second = WebWorkspace::load_with_revision(&root, 2).unwrap();
        assert!(first.has_same_documents(&second));

        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn indexes_resources_when_workspace_root_contains_a_symlink() {
        use std::os::unix::fs::symlink;

        let target = temp_dir();
        let parent = temp_dir();
        let root = parent.join("workspace");
        std::fs::create_dir_all(target.join("static")).unwrap();
        std::fs::create_dir_all(&parent).unwrap();
        std::fs::write(target.join("static/image.jpg"), b"image").unwrap();
        std::fs::write(
            target.join("note.plumb"),
            "`->{{} `\"static/image.jpg\" `+{embed}}\n",
        )
        .unwrap();
        symlink(&target, &root).unwrap();

        let workspace = WebWorkspace::load(&root).unwrap();
        let resource = workspace
            .resources()
            .unwrap()
            .next()
            .expect("indexed image");
        assert_eq!(resource.path, target.join("static/image.jpg"));

        std::fs::remove_dir_all(parent).unwrap();
        std::fs::remove_dir_all(target).unwrap();
    }

    #[test]
    fn web_task_snapshots_cover_dependencies_recurrence_staleness_and_removal() {
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("tasks.plumb");
        std::fs::write(
            &path,
            "`- Blocker\n\n `+ task\n\n `@ blocker\n`- Dependent\n\n `+ task\n\n `@ dependent\n\n `= depends #blocker\n`- Recurring\n\n `+ task\n\n `@ recurring\n\n `= due 2026-07-20T09:00:00+08:00\n `= recur P1D\n`- Conflicted\n\n `+ task\n\n `@ conflicted\n\n `= done 2026-07-20T10:00:00+08:00\n `= canceled 2026-07-20T11:00:00+08:00\n",
        )
        .unwrap();
        let workspace = WebWorkspace::load(&root).unwrap();
        let snapshot = workspace.tasks().unwrap();
        let dependent = snapshot
            .tasks
            .iter()
            .find(|task| task.id.as_deref() == Some("dependent"))
            .unwrap();
        assert_eq!(dependent.state, "blocked");
        assert_eq!(dependent.wait_reasons, ["dependency"]);
        assert_eq!(
            snapshot
                .tasks
                .iter()
                .find(|task| task.id.as_deref() == Some("conflicted"))
                .unwrap()
                .state,
            "conflicted"
        );
        let recurring = snapshot
            .tasks
            .iter()
            .find(|task| task.id.as_deref() == Some("recurring"))
            .unwrap();
        let stale = workspace
            .set_task_status(
                &recurring.document_id,
                &recurring.locator,
                "stale-revision",
                TaskStatus::Done,
            )
            .unwrap_err();
        assert!(stale.contains("changed"), "{stale}");
        workspace
            .set_task_status(
                &recurring.document_id,
                &recurring.locator,
                &recurring.revision,
                TaskStatus::Done,
            )
            .unwrap();
        let refreshed = WebWorkspace::load_with_revision(&root, 2).unwrap();
        assert!(refreshed
            .tasks()
            .unwrap()
            .tasks
            .iter()
            .any(|task| { task.prev.as_deref() == Some("#recurring") && task.state == "ready" }));

        std::fs::remove_file(&path).unwrap();
        assert!(WebWorkspace::load_with_revision(&root, 3)
            .unwrap()
            .tasks()
            .unwrap()
            .tasks
            .is_empty());
        std::fs::write(&path, "`- Ignored\n\n `+ task\n").unwrap();
        std::fs::write(root.join(".ignore"), "tasks.plumb\n").unwrap();
        assert!(WebWorkspace::load_with_revision(&root, 4)
            .unwrap()
            .tasks()
            .unwrap()
            .tasks
            .is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    fn temp_dir() -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        std::env::temp_dir().join(format!(
            "plumb-web-model-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ))
    }

    #[test]
    fn task_snapshot_exposes_focus_facts_and_history() {
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("focus.plumb"),
            "`- Focused now\n\n `+ task\n\n `@ focused-task\n\n `= focused 2026-09-20T09:00:00+08:00--\n`- Finished history\n\n `+ task\n\n `@ history-task\n\n `= focused\n  `- 2026-09-19T09:00:00+08:00--2026-09-19T11:00:00+08:00\n",
        )
        .unwrap();
        let workspace = WebWorkspace::load(&root).unwrap();
        let snapshot = workspace
            .query_tasks(&WebQuery {
                view: WebView::Tasks,
                ..WebQuery::default()
            })
            .unwrap();

        let by_id = |id: &str| {
            snapshot
                .tasks
                .iter()
                .find(|task| task.id.as_deref() == Some(id))
                .unwrap_or_else(|| panic!("missing task {id}"))
        };

        let focused = by_id("focused-task");
        assert!(focused.focused);
        assert_eq!(
            focused.focused_since.as_deref(),
            Some("2026-09-20T09:00:00+08:00")
        );
        assert_eq!(focused.focus_intervals.len(), 1);
        assert!(focused.focus_intervals[0].end.is_none());
        // Focus is orthogonal to workflow state.
        assert_eq!(focused.state, "ready");

        let history = by_id("history-task");
        assert!(!history.focused);
        assert_eq!(history.focused_since, None);
        assert_eq!(history.focus_intervals.len(), 1);
        assert_eq!(
            history.focus_intervals[0].end.as_deref(),
            Some("2026-09-19T11:00:00+08:00")
        );
    }

    #[test]
    fn document_task_remains_parent_when_root_declarations_follow_children() {
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("late.plumb"), "`- Child\n `+ task\n `@ child\n\nBody.\n\n`+ task\n`= title Parent\n").unwrap();
        let workspace = WebWorkspace::load(&root).unwrap();
        for tasks in [workspace.tasks().unwrap().tasks, workspace.query_tasks(&WebQuery::default()).unwrap().tasks] {
            assert_eq!(tasks.len(), 2);
            assert_eq!(tasks[0].locator, WebTaskLocator::Document);
            assert_eq!(tasks[1].parent_key.as_deref(), Some(tasks[0].key.as_str()));
        }
    }

    #[test]
    fn document_task_facet_mutations_preserve_children_and_reject_stale_revisions() {
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("project.plumb");
        let source = "`= title Project\n\nBody.\n\n`- Child\n `+ task\n `@ child\n";
        std::fs::write(&path, source).unwrap();
        let workspace = WebWorkspace::load(&root).unwrap();
        let child = workspace.tasks().unwrap().tasks.remove(0);
        assert!(workspace.set_document_task_facet(&child.document_id, "stale", true).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
        workspace.set_document_task_facet(&child.document_id, &child.revision, true).unwrap();
        let refreshed = WebWorkspace::load_with_revision(&root, 2).unwrap();
        let document = refreshed.tasks().unwrap().tasks.into_iter().find(|task| task.locator == WebTaskLocator::Document).unwrap();
        assert!(document.created.is_some());
        refreshed.set_document_task_facet(&document.document_id, &document.revision, false).unwrap();
        let updated = std::fs::read_to_string(&path).unwrap();
        assert!(updated.contains("`= created "));
        assert!(updated.ends_with("Body.\n\n`- Child\n `+ task\n `@ child\n"));
        let refreshed = WebWorkspace::load_with_revision(&root, 3).unwrap();
        assert_eq!(refreshed.tasks().unwrap().tasks.len(), 1);
    }

    #[test]
    fn document_task_locator_focuses_only_the_document_and_supports_path_references() {
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("document.plumb");
        let original = "`+ task\n`= title Document\n\n`- Child\n `+ task\n `@ child\n";
        std::fs::write(&path, original).unwrap();
        let workspace = WebWorkspace::load(&root).unwrap();
        let snapshot = workspace.tasks().unwrap();
        let task = snapshot.tasks.iter().find(|task| task.locator == WebTaskLocator::Document).unwrap();
        let child = snapshot.tasks.iter().find(|task| task.id.as_deref() == Some("child")).unwrap();
        assert_ne!(task.key, child.key);
        assert_eq!(child.parent_key.as_deref(), Some(task.key.as_str()));
        assert_eq!(serde_json::to_value(&task.locator).unwrap(), serde_json::json!({"kind": "document"}));
        let reference = workspace.task_reference_input(&path, &WebTaskReferenceInput {
            document_id: task.document_id.clone(), locator: WebTaskLocator::Document,
        }).unwrap();
        assert_eq!(reference, "document.plumb");
        workspace.focus_task(&task.document_id, &task.locator, &task.revision).unwrap();
        let refreshed = WebWorkspace::load_with_revision(&root, 2).unwrap();
        let snapshot = refreshed.tasks().unwrap();
        assert!(snapshot.tasks.iter().find(|task| task.locator == WebTaskLocator::Document).unwrap().focused);
        assert!(!snapshot.tasks.iter().find(|task| task.id.as_deref() == Some("child")).unwrap().focused);
        assert!(std::fs::read_to_string(&path).unwrap().contains("`- Child\n `+ task\n `@ child\n"));
    }

    #[test]
    fn focus_mutations_guard_the_revision_and_keep_history() {
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("mutate.plumb");
        let original = "`- Ready\n\n `+ task\n\n `@ ready\n";
        std::fs::write(&path, original).unwrap();
        let workspace = WebWorkspace::load(&root).unwrap();
        let task = workspace
            .tasks()
            .unwrap()
            .tasks
            .into_iter()
            .find(|task| task.id.as_deref() == Some("ready"))
            .unwrap();

        // A stale revision is rejected before anything is written.
        let stale = workspace
            .focus_task(&task.document_id, &task.locator, "stale")
            .unwrap_err();
        assert!(stale.contains("changed"), "{stale}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);

        workspace
            .focus_task(&task.document_id, &task.locator, &task.revision)
            .unwrap();
        let focused_source = std::fs::read_to_string(&path).unwrap();
        assert!(focused_source.contains("`= focused "), "{focused_source}");
        assert!(
            focused_source.trim_end().ends_with("--"),
            "{focused_source}"
        );

        let refreshed = WebWorkspace::load_with_revision(&root, 2).unwrap();
        let focused = refreshed
            .tasks()
            .unwrap()
            .tasks
            .into_iter()
            .find(|task| task.id.as_deref() == Some("ready"))
            .unwrap();
        assert!(focused.focused);

        // Focus is idempotent: it must not rewrite the document.
        let before = std::fs::read_to_string(&path).unwrap();
        refreshed
            .focus_task(&focused.document_id, &focused.locator, &focused.revision)
            .unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);

        // Unfocus closes the interval while preserving its history.
        refreshed
            .unfocus_task(&focused.document_id, &focused.locator, &focused.revision)
            .unwrap();
        let closed_source = std::fs::read_to_string(&path).unwrap();
        assert!(!closed_source.trim_end().ends_with("--"), "{closed_source}");
        let refreshed = WebWorkspace::load_with_revision(&root, 3).unwrap();
        let snapshot = refreshed.tasks().unwrap();
        assert_eq!(snapshot.tasks.len(), 1);
        let candidate = &snapshot.tasks[0];
        assert!(!candidate.focused);
        assert_eq!(candidate.focus_intervals.len(), 1);
        assert!(candidate.focus_intervals[0].end.is_some());
        // Unfocusing again is an idempotent no-op.
        refreshed
            .unfocus_task(
                &candidate.document_id,
                &candidate.locator,
                &candidate.revision,
            )
            .unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), closed_source);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn focus_mutation_rejects_closed_tasks_and_invalid_history() {
        let root = temp_dir();
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("closed.plumb");
        let source = concat!(
            "`- Closed\n\n `+ task\n\n `@ closed\n\n `= done 2026-09-20T09:00:00+08:00\n",
            "`- Invalid\n\n `+ task\n\n `@ invalid\n\n `= focused nonsense--\n",
        );
        std::fs::write(&path, source).unwrap();
        let workspace = WebWorkspace::load(&root).unwrap();
        let tasks = workspace.tasks().unwrap().tasks;
        let closed = tasks
            .iter()
            .find(|task| task.id.as_deref() == Some("closed"))
            .unwrap();
        let invalid = tasks
            .iter()
            .find(|task| task.id.as_deref() == Some("invalid"))
            .unwrap();

        for (task, message) in [(closed, "closed"), (invalid, "focus")] {
            let error = workspace
                .focus_task(&task.document_id, &task.locator, &task.revision)
                .unwrap_err();
            assert!(error.to_lowercase().contains(message), "{error}");
        }
        // A rejected focus never rewrites the document.
        assert_eq!(std::fs::read_to_string(&path).unwrap(), source);

        // Unfocus still closes an open interval on a closed task.
        let hand_edited = concat!(
            "`- Closed\n\n `+ task\n\n `@ closed\n\n `= done 2026-09-20T09:00:00+08:00\n `= focused 2020-01-01T09:00:00+08:00--\n",
        );
        std::fs::write(&path, hand_edited).unwrap();
        let workspace = WebWorkspace::load_with_revision(&root, 2).unwrap();
        let closed = workspace
            .tasks()
            .unwrap()
            .tasks
            .into_iter()
            .find(|task| task.id.as_deref() == Some("closed"))
            .unwrap();
        workspace
            .unfocus_task(&closed.document_id, &closed.locator, &closed.revision)
            .unwrap();
        let updated = std::fs::read_to_string(&path).unwrap();
        assert!(
            !updated.contains("2020-01-01T09:00:00+08:00--\n"),
            "{updated}"
        );
        assert!(updated.contains("`= done"), "{updated}");
        std::fs::remove_dir_all(root).unwrap();
    }
}
