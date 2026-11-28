use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use chrono::{DateTime, FixedOffset};
use plumb_authoring::{
    edit_green_declarations, edit_owned_declarations, green_declaration_at,
    green_root_declaration, with_declarations, DeclarationEdit, DeclarationEditOptions,
    DeclarationOwner, Declarations, OwnedAttribute, OwnedDeclaration, OwnedDeclarationValue,
};
use plumb_edit::{
    own_deepest_green_marked_block, own_green_block_paths,
    replace_green_blocks, OwnedBlock,
};
use plumb_semantics::{
    analyze_green_document_task, analyze_green_tasks, next_task_datetime,
    parse_task_reference_target, valid_task_datetime, SemanticRecords, TaskOwner, TaskRecord,
    TaskReferenceTarget, TaskState, TaskStatus,
};

use super::{
    derive_task_workflow_state, normalize, prepare_recurring_task_clone, resolve_relative,
    single_document_edit, single_document_edits, unique_task_instance_id, DocumentEntry,
    QueryResult, RecurringTaskCloneContext, TaskAuthoringError, TaskAuthoringInput, TaskWaitReason,
    TaskWorkflowState, Workspace, WorkspaceEdit, WorkspaceOperationError, WorkspaceQueryError,
};
use crate::store::StoredTaskKey;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskEditError {
    StaleOrInvalidDocument,
    TaskNotFound,
    TaskAlreadyClosed,
    TaskBlocked,
    InvalidRecurrence,
    InvalidTimestamp,
    ItemNotFound,
    TaskAlreadyExists,
    CreatedAlreadyExists,
    GeneratedInvalid,
    InvalidFocusHistory,
    ClockRegression,
}

impl std::fmt::Display for TaskEditError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::StaleOrInvalidDocument => "task document is stale or invalid",
            Self::TaskNotFound => "task was not found",
            Self::TaskAlreadyClosed => "task is already closed",
            Self::TaskBlocked => "task is blocked by open dependencies",
            Self::InvalidRecurrence => "task recurrence is invalid",
            Self::InvalidTimestamp => "operation timestamp is invalid",
            Self::ItemNotFound => "task item was not found",
            Self::TaskAlreadyExists => "the item is already a task",
            Self::CreatedAlreadyExists => "the task already has a created timestamp",
            Self::GeneratedInvalid => "the generated task edit is invalid",
            Self::InvalidFocusHistory => "task focus history is invalid",
            Self::ClockRegression => {
                "the operation timestamp would violate focus interval ordering"
            }
        })
    }
}

impl std::error::Error for TaskEditError {}

impl From<TaskEditError> for WorkspaceOperationError<TaskEditError> {
    fn from(error: TaskEditError) -> Self {
        Self::Operation(error)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TaskRef {
    pub path: PathBuf,
    /// None identifies the document task, never an anonymous item.
    pub id: Option<String>,
}

impl TaskRef {
    pub fn display(&self, root: &Path) -> String {
        let path = crate::display_workspace_path(root, &self.path);
        self.id
            .as_ref()
            .map_or_else(|| path.clone(), |id| format!("{path}#{id}"))
    }

    pub(crate) fn from_task(path: &Path, task: &TaskRecord) -> Option<Self> {
        Self::from_parts(
            path,
            task.owner == TaskOwner::Document,
            task.id.as_ref().map(|id| id.value.clone()),
        )
    }

    pub(crate) fn from_parts(path: &Path, document_task: bool, id: Option<String>) -> Option<Self> {
        (document_task || id.is_some()).then(|| Self {
            path: normalize(path),
            id: if document_task { None } else { id },
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTaskDependency {
    pub source: String,
    pub target: TaskRef,
    pub task: TaskRecord,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum TaskTargetResolution {
    Task {
        target: TaskRef,
        task: Box<TaskRecord>,
    },
    Invalid,
    UnresolvedPath {
        path: PathBuf,
    },
    UnresolvedAnchor {
        path: PathBuf,
        id: String,
    },
    AmbiguousAnchor {
        path: PathBuf,
        id: String,
    },
    NotDocumentTask {
        path: PathBuf,
    },
    NotTask {
        path: PathBuf,
        id: String,
    },
}

impl Workspace {
    pub(super) fn update_document_task_fields(
        &self,
        entry: &DocumentEntry,
        path: PathBuf,
        patch: &super::TaskAuthoringPatch,
        input: &TaskAuthoringInput,
    ) -> Result<WorkspaceEdit, WorkspaceOperationError<TaskAuthoringError>> {
        if input.recur.is_some() {
            return Err(TaskAuthoringError::InvalidRecurrence.into());
        }
        let mut intents = Vec::new();
        let title = patch.title.as_ref().map(|title| {
            (!title.trim().is_empty()).then(|| title.clone())
        });
        let priority = patch.priority.map(|value| value.map(|value| value.to_string()));
        for (key, value) in [
            ("title", &title),
            ("created", &patch.created),
            ("due", &patch.due),
            ("wait", &patch.wait),
            ("prev", &patch.prev),
            ("priority", &priority),
            ("recur", &patch.recur),
        ] {
            if let Some(value) = value {
                intents.push(match value {
                    Some(value) => DeclarationEdit::SetProperty(OwnedDeclaration::scalar(key, value)),
                    None => DeclarationEdit::RemoveProperty(key.into()),
                });
            }
        }
        if let Some(depends) = &patch.depends {
            intents.push(match depends.as_slice() {
                [] => DeclarationEdit::RemoveProperty("depends".into()),
                [reference] => DeclarationEdit::SetProperty(OwnedDeclaration::scalar("depends", reference)),
                references => DeclarationEdit::SetProperty(OwnedDeclaration::sequence("depends", references.iter().cloned())),
            });
        }
        let edits = self.root_declaration_edits(entry, &intents, None)
            .map_err(|_| TaskAuthoringError::GeneratedInvalid)?;
        Ok(single_document_edits(entry, path, edits))
    }

    /// Mark the document itself as a task; adding the identity never wraps its body.
    pub fn mark_document_task(
        &self,
        path: impl AsRef<Path>,
        timestamp: &str,
    ) -> Result<WorkspaceEdit, TaskEditError> {
        self.mark_document_task_at(path, timestamp, None)
    }

    pub fn mark_document_task_at(
        &self,
        path: impl AsRef<Path>,
        timestamp: &str,
        cursor: Option<usize>,
    ) -> Result<WorkspaceEdit, TaskEditError> {
        if !valid_task_datetime(timestamp) {
            return Err(TaskEditError::InvalidTimestamp);
        }
        let path = normalize(path.as_ref());
        let entry = self
            .documents
            .get(&path)
            .filter(|entry| entry.parsed.is_valid() && entry.current.is_some())
            .ok_or(TaskEditError::StaleOrInvalidDocument)?;
        let green = entry.parsed.green();
        let mut created = None;
        for key in [
            "created", "due", "wait", "done", "canceled", "recur", "priority", "prev", "depends",
            "focused",
        ] {
            let declaration =
                green_root_declaration(green, key).map_err(|_| TaskEditError::GeneratedInvalid)?;
            if !matches!(key, "focused" | "depends")
                && declaration.as_ref().is_some_and(|declaration| {
                    !matches!(declaration.value, OwnedDeclarationValue::Scalar(_))
                })
            {
                return Err(TaskEditError::GeneratedInvalid);
            }
            if key == "created" {
                created = declaration;
            }
        }
        let mut intents = vec![DeclarationEdit::SetFacet {
            name: "task".into(),
            present: true,
        }];
        if created.is_none() {
            intents.push(DeclarationEdit::SetProperty(OwnedDeclaration::scalar(
                "created", timestamp,
            )));
        }
        let edits = self.root_declaration_edits(entry, &intents, cursor)
            .map_err(|_| TaskEditError::GeneratedInvalid)?;
        let revision;
        let valid = if edits.is_empty() {
            green.valid_syntax()
        } else {
            let proposed = plumb_edit::apply_text_edits(green.source().to_owned(), edits.clone())
                .map_err(|_| TaskEditError::GeneratedInvalid)?;
            revision = green.reparse(proposed);
            revision.document.valid_syntax()
        }
        .ok_or(TaskEditError::GeneratedInvalid)?;
        if !analyze_green_document_task(valid).diagnostics.is_empty() {
            return Err(TaskEditError::GeneratedInvalid);
        }
        Ok(single_document_edits(entry, path, edits))
    }

    /// Remove only the root task facet, including duplicate spellings of that facet.
    pub fn remove_document_task(
        &self,
        path: impl AsRef<Path>,
    ) -> Result<WorkspaceEdit, TaskEditError> {
        let path = normalize(path.as_ref());
        let entry = self
            .documents
            .get(&path)
            .filter(|entry| entry.parsed.is_valid() && entry.current.is_some())
            .ok_or(TaskEditError::StaleOrInvalidDocument)?;
        let edits = self
            .root_declaration_edits(entry, &[DeclarationEdit::remove_facet("task")], None)
        .map_err(|_| TaskEditError::GeneratedInvalid)?;
        Ok(single_document_edits(entry, path, edits))
    }

    pub fn document_task(&self, path: impl AsRef<Path>) -> Option<TaskRecord> {
        self.current_output(path.as_ref())?
            .tasks()
            .document_task()
            .map(|task| {
                let mut task = task.to_owned();
                super::apply_document_task_title(&mut task, path.as_ref());
                task
            })
    }

    pub fn focus_document_task(
        &self,
        path: impl AsRef<Path>,
        timestamp: &str,
    ) -> Result<WorkspaceEdit, WorkspaceOperationError<TaskEditError>> {
        self.focus_document_task_at(path, timestamp, None)
    }

    pub fn focus_document_task_at(
        &self,
        path: impl AsRef<Path>,
        timestamp: &str,
        cursor: Option<usize>,
    ) -> Result<WorkspaceEdit, WorkspaceOperationError<TaskEditError>> {
        if !valid_task_datetime(timestamp) {
            return Err(TaskEditError::InvalidTimestamp.into());
        }
        let (entry, task) = self.document_task_entry(path.as_ref())?;
        self.focus_edit(entry, &entry.path, &task, timestamp, cursor)
            .map_err(Into::into)
    }

    pub fn unfocus_document_task(
        &self,
        path: impl AsRef<Path>,
        timestamp: &str,
    ) -> Result<WorkspaceEdit, WorkspaceOperationError<TaskEditError>> {
        self.unfocus_document_task_at(path, timestamp, None)
    }

    pub fn unfocus_document_task_at(
        &self,
        path: impl AsRef<Path>,
        timestamp: &str,
        cursor: Option<usize>,
    ) -> Result<WorkspaceEdit, WorkspaceOperationError<TaskEditError>> {
        if !valid_task_datetime(timestamp) {
            return Err(TaskEditError::InvalidTimestamp.into());
        }
        let (entry, task) = self.document_task_entry(path.as_ref())?;
        self.unfocus_edit(entry, &entry.path, &task, timestamp, cursor)
            .map_err(Into::into)
    }

    pub fn set_document_task_status(
        &self,
        path: impl AsRef<Path>,
        status: TaskStatus,
        timestamp: &str,
    ) -> Result<WorkspaceEdit, WorkspaceOperationError<TaskEditError>> {
        self.set_document_task_status_at(path, status, timestamp, None)
    }

    pub fn set_document_task_status_at(
        &self,
        path: impl AsRef<Path>,
        status: TaskStatus,
        timestamp: &str,
        cursor: Option<usize>,
    ) -> Result<WorkspaceEdit, WorkspaceOperationError<TaskEditError>> {
        if !valid_task_datetime(timestamp) {
            return Err(TaskEditError::InvalidTimestamp.into());
        }
        let (entry, task) = self.document_task_entry(path.as_ref())?;
        self.task_status_edit(entry, &entry.path, &task, status, timestamp, cursor)
    }

    fn document_task_entry(
        &self,
        path: &Path,
    ) -> Result<(&DocumentEntry, TaskRecord), TaskEditError> {
        let entry = self
            .documents
            .get(&normalize(path))
            .filter(|entry| entry.parsed.is_valid() && entry.current.is_some())
            .ok_or(TaskEditError::StaleOrInvalidDocument)?;
        let task = entry
            .current
            .as_ref()
            .unwrap()
            .output
            .tasks()
            .document_task()
            .ok_or(TaskEditError::TaskNotFound)?
            .to_owned();
        Ok((entry, task))
    }

    pub fn task_at(&self, path: impl AsRef<Path>, offset: usize) -> Option<TaskRecord> {
        self.current_output(path.as_ref())?
            .tasks()
            .tasks
            .iter()
            .filter(|task| task.range.start <= offset && offset <= task.range.end)
            .max_by_key(|task| (task.depth, task.range.start))
    }

    pub fn open_task_dependencies(
        &self,
        path: impl AsRef<Path>,
        task: &TaskRecord,
    ) -> Result<QueryResult<Vec<ResolvedTaskDependency>>, WorkspaceQueryError> {
        let dependencies = self
            .task_dependencies_value(path.as_ref(), &task)?
            .into_iter()
            .filter(|dependency| dependency.task.state() == TaskState::Open)
            .collect();
        Ok(self.query_result(dependencies))
    }

    pub fn task_dependencies(
        &self,
        path: impl AsRef<Path>,
        task: &TaskRecord,
    ) -> Result<QueryResult<Vec<ResolvedTaskDependency>>, WorkspaceQueryError> {
        Ok(self.query_result(self.task_dependencies_value(path.as_ref(), &task)?))
    }

    pub(super) fn task_dependencies_value(
        &self,
        path: &Path,
        task: &TaskRecord,
    ) -> Result<Vec<ResolvedTaskDependency>, WorkspaceQueryError> {
        let path = normalize(path);
        let mut dependencies = task
            .depends
            .iter()
            .map(|dependency| {
                let TaskTargetResolution::Task {
                    target,
                    task: target_task,
                } = self.resolve_task_target(&path, &dependency.target)?
                else {
                    return Ok(None);
                };
                Ok(Some(ResolvedTaskDependency {
                    source: dependency.source.clone(),
                    target,
                    task: *target_task,
                }))
            })
            .collect::<Result<Vec<_>, WorkspaceQueryError>>()?
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
        dependencies.sort_by(|left, right| {
            left.target
                .path
                .cmp(&right.target.path)
                .then(left.target.id.cmp(&right.target.id))
        });
        Ok(dependencies)
    }

    pub fn task_previous(
        &self,
        path: impl AsRef<Path>,
        task: &TaskRecord,
    ) -> Result<QueryResult<Option<TaskRef>>, WorkspaceQueryError> {
        let path = normalize(path.as_ref());
        let Some(previous) = task.prev.as_ref() else {
            return Ok(self.query_result(None));
        };
        let target = parse_task_reference_target(&previous.value);
        let TaskTargetResolution::Task { target, .. } = self.resolve_task_target(&path, &target)?
        else {
            return Ok(self.query_result(None));
        };
        Ok(self.query_result(Some(target)))
    }

    pub fn directly_blocking_tasks(
        &self,
        target_path: impl AsRef<Path>,
        target_id: &str,
    ) -> Result<QueryResult<Vec<TaskRef>>, WorkspaceQueryError> {
        let target = TaskRef {
            path: normalize(target_path.as_ref()),
            id: Some(target_id.to_string()),
        };
        self.directly_blocking_task(&target)
    }

    pub fn directly_blocking_task(
        &self,
        target: &TaskRef,
    ) -> Result<QueryResult<Vec<TaskRef>>, WorkspaceQueryError> {
        let mut blocking = Vec::new();
        for (path, task) in self.all_tasks()? {
            let Some(task_ref) = TaskRef::from_task(&path, &task) else {
                continue;
            };
            if self
                .task_dependencies_value(&path, &task)?
                .iter()
                .any(|dependency| &dependency.target == target)
            {
                blocking.push(task_ref);
            }
        }
        blocking.sort_by(|left, right| left.path.cmp(&right.path).then(left.id.cmp(&right.id)));
        Ok(self.query_result(blocking))
    }

    pub fn is_task_blocked(
        &self,
        path: impl AsRef<Path>,
        task: &TaskRecord,
    ) -> Result<QueryResult<bool>, WorkspaceQueryError> {
        Ok(self.query_result(self.is_task_blocked_value(path.as_ref(), &task)?))
    }

    pub(super) fn is_task_blocked_value(
        &self,
        path: &Path,
        task: &TaskRecord,
    ) -> Result<bool, WorkspaceQueryError> {
        Ok(self
            .task_dependencies_value(path, &task)?
            .iter()
            .any(|dependency| dependency.task.state() == TaskState::Open))
    }

    pub fn task_workflow_state(
        &self,
        path: impl AsRef<Path>,
        task: &TaskRecord,
        now: DateTime<FixedOffset>,
    ) -> Result<QueryResult<(TaskWorkflowState, Vec<TaskWaitReason>)>, WorkspaceQueryError> {
        let value = derive_task_workflow_state(
            &task,
            self.is_task_blocked_value(path.as_ref(), &task)?,
            now,
        );
        Ok(self.query_result(value))
    }

    pub fn set_task_status(
        &self,
        path: impl AsRef<Path>,
        offset: usize,
        status: TaskStatus,
        timestamp: &str,
    ) -> Result<WorkspaceEdit, WorkspaceOperationError<TaskEditError>> {
        if !valid_task_datetime(timestamp) {
            return Err(TaskEditError::InvalidTimestamp.into());
        }
        let path = normalize(path.as_ref());
        let entry = self
            .documents
            .get(&path)
            .filter(|entry| entry.parsed.is_valid() && entry.current.is_some())
            .ok_or(TaskEditError::StaleOrInvalidDocument)?;
        let tasks = &entry
            .current
            .as_ref()
            .expect("current output checked")
            .output
            .tasks()
            .tasks;
        let task = focus_task_at(tasks, offset)?;
        self.task_status_edit(entry, &path, &task, status, timestamp, None)
    }

    pub fn convert_item_to_task(
        &self,
        path: impl AsRef<Path>,
        offset: usize,
        timestamp: &str,
    ) -> Result<WorkspaceEdit, TaskEditError> {
        if !valid_task_datetime(timestamp) {
            return Err(TaskEditError::InvalidTimestamp);
        }
        let path = normalize(path.as_ref());
        let entry = self
            .documents
            .get(&path)
            .filter(|entry| entry.parsed.is_valid())
            .ok_or(TaskEditError::StaleOrInvalidDocument)?;
        let item = own_deepest_green_marked_block(entry.parsed.green(), offset, &["-", ".", "#"])
            .ok_or(TaskEditError::ItemNotFound)?;
        if item
            .block
            .attributes()
            .iter()
            .any(|attribute| matches!(attribute, OwnedAttribute::Class(value) if value == "task"))
        {
            return Err(TaskEditError::TaskAlreadyExists);
        }
        let edit = self
            .owned_block_declaration_edit(
                entry,
                item.range,
                item.block,
                &[
                    DeclarationEdit::facet("task"),
                    DeclarationEdit::property("created", timestamp),
                ],
            )
            .map_err(|_| TaskEditError::GeneratedInvalid)?;
        Ok(single_document_edit(entry, path, edit))
    }

    pub fn add_task_created(
        &self,
        path: impl AsRef<Path>,
        offset: usize,
        timestamp: &str,
    ) -> Result<WorkspaceEdit, TaskEditError> {
        if !valid_task_datetime(timestamp) {
            return Err(TaskEditError::InvalidTimestamp);
        }
        let path = normalize(path.as_ref());
        let entry = self
            .documents
            .get(&path)
            .filter(|entry| entry.parsed.is_valid())
            .ok_or(TaskEditError::StaleOrInvalidDocument)?;
        let pending_tasks;
        let tasks = if let Some(current) = &entry.current {
            &current.output.tasks().tasks
        } else {
            pending_tasks = analyze_green_tasks(
                entry
                    .parsed
                    .green()
                    .valid_syntax()
                    .expect("valid green document checked"),
            );
            &pending_tasks.tasks
        };
        let task = tasks
            .iter()
            .filter(|task| task.range.start <= offset && offset <= task.range.end)
            .max_by_key(|task| (task.depth, task.range.start))
            .ok_or(TaskEditError::TaskNotFound)?;
        if task.created.is_some() {
            return Err(TaskEditError::CreatedAlreadyExists);
        }
        let edits = self
            .task_rewrite_edits(entry, &task, &[DeclarationEdit::property("created", timestamp)], None)
            .map_err(|_| TaskEditError::GeneratedInvalid)?;
        Ok(single_document_edits(entry, path, edits))
    }

    fn task_status_edit(
        &self,
        entry: &DocumentEntry,
        path: &Path,
        task: &TaskRecord,
        status: TaskStatus,
        timestamp: &str,
        cursor: Option<usize>,
    ) -> Result<WorkspaceEdit, WorkspaceOperationError<TaskEditError>> {
        if task.state() != TaskState::Open {
            return Err(TaskEditError::TaskAlreadyClosed.into());
        }
        if task.owner == TaskOwner::Document && task.recur.is_some() {
            return Err(TaskEditError::InvalidRecurrence.into());
        }
        if task.recur.is_some() && task.due.is_some() {
            if status == TaskStatus::Done
                && self
                    .is_task_blocked_value(path, &task)
                    .map_err(WorkspaceOperationError::Query)?
            {
                return Err(TaskEditError::TaskBlocked.into());
            }
            return self
                .recurring_task_status_edit(entry, task, status, timestamp)
                .map_err(Into::into);
        }
        if status == TaskStatus::Done
            && self
                .is_task_blocked_value(path, &task)
                .map_err(WorkspaceOperationError::Query)?
        {
            return Err(TaskEditError::TaskBlocked.into());
        }
        // The closure field and the focus interval end share one transaction, so
        // the produced proposal carries both in a single revision.
        let mut intents = vec![DeclarationEdit::property(status.attribute(), timestamp)];
        if let Some(closed) = closed_focus_intent(entry.parsed.green(), task, timestamp)? {
            intents.push(closed);
        }
        let edits = self
            .task_rewrite_edits(entry, task, &intents, cursor)
            .map_err(|_| TaskEditError::GeneratedInvalid)?;
        Ok(single_document_edits(entry, path.to_path_buf(), edits))
    }

    /// Edit the direct declarations of a document's root.
    pub(super) fn root_declaration_edits(
        &self,
        entry: &DocumentEntry,
        intents: &[DeclarationEdit],
        cursor: Option<usize>,
    ) -> Result<Vec<plumb_edit::TextEdit>, plumb_edit::EditError> {
        edit_green_declarations(
            entry.parsed.green(),
            DeclarationOwner::Root { cursor },
            intents,
            self.declaration_options(&entry.path),
        )
    }

    /// Edit the direct declarations of one parsed block.
    pub(super) fn block_declaration_edits(
        &self,
        entry: &DocumentEntry,
        owner: std::ops::Range<usize>,
        intents: &[DeclarationEdit],
    ) -> Result<Vec<plumb_edit::TextEdit>, plumb_edit::EditError> {
        edit_green_declarations(
            entry.parsed.green(),
            DeclarationOwner::Block(owner),
            intents,
            self.declaration_options(&entry.path),
        )
    }

    /// Apply a declaration transaction to an owned block and replace that block
    /// with its formatted rendering in one edit.
    pub(super) fn owned_block_declaration_edit(
        &self,
        entry: &DocumentEntry,
        range: std::ops::Range<usize>,
        mut owned: OwnedBlock,
        intents: &[DeclarationEdit],
    ) -> Result<plumb_edit::TextEdit, plumb_edit::EditError> {
        edit_owned_declarations(&mut owned, intents, self.declaration_options(&entry.path))?;
        plumb_edit::replace_green_block(entry.parsed.green(), range, &owned)
    }

    /// Task lifecycle edits: the document root keeps its other bytes, while an
    /// item task is rewritten and formatted as one complete subtree.
    fn task_rewrite_edits(
        &self,
        entry: &DocumentEntry,
        task: &TaskRecord,
        intents: &[DeclarationEdit],
        cursor: Option<usize>,
    ) -> Result<Vec<plumb_edit::TextEdit>, plumb_edit::EditError> {
        match task.owner {
            TaskOwner::Document => self.root_declaration_edits(entry, intents, cursor),
            TaskOwner::Item => {
                let owned = plumb_edit::own_green_block(entry.parsed.green(), task.range.clone())?;
                self.owned_block_declaration_edit(entry, task.range.clone(), owned, intents)
                    .map(|edit| vec![edit])
            }
        }
    }

    /// Edit the declarations of a task's owner: the document root or its item.
    fn task_declaration_edits(
        &self,
        entry: &DocumentEntry,
        task: &TaskRecord,
        intents: &[DeclarationEdit],
        cursor: Option<usize>,
    ) -> Result<Vec<plumb_edit::TextEdit>, plumb_edit::EditError> {
        match task.owner {
            TaskOwner::Document => self.root_declaration_edits(entry, intents, cursor),
            TaskOwner::Item => self.block_declaration_edits(entry, task.range.clone(), intents),
        }
    }

    pub fn set_task_status_by_id(
        &self,
        path: impl AsRef<Path>,
        id: &str,
        status: TaskStatus,
        timestamp: &str,
    ) -> Result<WorkspaceEdit, WorkspaceOperationError<TaskEditError>> {
        if !valid_task_datetime(timestamp) {
            return Err(TaskEditError::InvalidTimestamp.into());
        }
        let path = normalize(path.as_ref());
        let entry = self
            .documents
            .get(&path)
            .filter(|entry| entry.parsed.is_valid() && entry.current.is_some())
            .ok_or(TaskEditError::StaleOrInvalidDocument)?;
        let task = entry
            .current
            .as_ref()
            .expect("current output checked")
            .output
            .tasks()
            .tasks
            .iter()
            .find(|task| task.id.as_ref().is_some_and(|task_id| task_id.value == id))
            .ok_or(TaskEditError::TaskNotFound)?;
        self.task_status_edit(entry, &path, &task, status, timestamp, None)
    }

    /// Focus the deepest open task covering `offset` by appending one open focus
    /// interval that starts at `timestamp`.
    ///
    /// Idempotent when the task already has an open interval, and rejected for a
    /// closed task. A timestamp that would violate interval ordering fails with
    /// [`TaskEditError::ClockRegression`] and writes nothing.
    pub fn focus_task(
        &self,
        path: impl AsRef<Path>,
        offset: usize,
        timestamp: &str,
    ) -> Result<WorkspaceEdit, WorkspaceOperationError<TaskEditError>> {
        if !valid_task_datetime(timestamp) {
            return Err(TaskEditError::InvalidTimestamp.into());
        }
        let path = normalize(path.as_ref());
        let entry = self
            .documents
            .get(&path)
            .filter(|entry| entry.parsed.is_valid() && entry.current.is_some())
            .ok_or(TaskEditError::StaleOrInvalidDocument)?;
        let tasks = &entry
            .current
            .as_ref()
            .expect("current output checked")
            .output
            .tasks()
            .tasks;
        let task = focus_task_at(tasks, offset)?;
        self.focus_edit(entry, &path, &task, timestamp, None)
            .map_err(WorkspaceOperationError::from)
    }

    /// Focus an explicitly identified task by appending one open focus interval.
    pub fn focus_task_by_id(
        &self,
        path: impl AsRef<Path>,
        id: &str,
        timestamp: &str,
    ) -> Result<WorkspaceEdit, WorkspaceOperationError<TaskEditError>> {
        if !valid_task_datetime(timestamp) {
            return Err(TaskEditError::InvalidTimestamp.into());
        }
        let path = normalize(path.as_ref());
        let entry = self
            .documents
            .get(&path)
            .filter(|entry| entry.parsed.is_valid() && entry.current.is_some())
            .ok_or(TaskEditError::StaleOrInvalidDocument)?;
        let task = entry
            .current
            .as_ref()
            .expect("current output checked")
            .output
            .tasks()
            .tasks
            .iter()
            .find(|task| task.id.as_ref().is_some_and(|task_id| task_id.value == id))
            .ok_or(TaskEditError::TaskNotFound)?;
        self.focus_edit(entry, &path, &task, timestamp, None)
            .map_err(WorkspaceOperationError::from)
    }

    /// Close the open focus interval of the deepest task covering `offset` with
    /// `timestamp`, in any closure state.
    ///
    /// Idempotent when no open interval exists. Invalid history and a timestamp
    /// that precedes the open interval's start fail without producing an edit.
    pub fn unfocus_task(
        &self,
        path: impl AsRef<Path>,
        offset: usize,
        timestamp: &str,
    ) -> Result<WorkspaceEdit, WorkspaceOperationError<TaskEditError>> {
        if !valid_task_datetime(timestamp) {
            return Err(TaskEditError::InvalidTimestamp.into());
        }
        let path = normalize(path.as_ref());
        let entry = self
            .documents
            .get(&path)
            .filter(|entry| entry.parsed.is_valid() && entry.current.is_some())
            .ok_or(TaskEditError::StaleOrInvalidDocument)?;
        let tasks = &entry
            .current
            .as_ref()
            .expect("current output checked")
            .output
            .tasks()
            .tasks;
        let task = any_task_at(tasks, offset)?;
        self.unfocus_edit(entry, &path, &task, timestamp, None)
            .map_err(WorkspaceOperationError::from)
    }

    /// Close the open focus interval of an explicitly identified task.
    pub fn unfocus_task_by_id(
        &self,
        path: impl AsRef<Path>,
        id: &str,
        timestamp: &str,
    ) -> Result<WorkspaceEdit, WorkspaceOperationError<TaskEditError>> {
        if !valid_task_datetime(timestamp) {
            return Err(TaskEditError::InvalidTimestamp.into());
        }
        let path = normalize(path.as_ref());
        let entry = self
            .documents
            .get(&path)
            .filter(|entry| entry.parsed.is_valid() && entry.current.is_some())
            .ok_or(TaskEditError::StaleOrInvalidDocument)?;
        let task = entry
            .current
            .as_ref()
            .expect("current output checked")
            .output
            .tasks()
            .tasks
            .iter()
            .find(|task| task.id.as_ref().is_some_and(|task_id| task_id.value == id))
            .ok_or(TaskEditError::TaskNotFound)?;
        self.unfocus_edit(entry, &path, &task, timestamp, None)
            .map_err(WorkspaceOperationError::from)
    }

    fn focus_edit(
        &self,
        entry: &DocumentEntry,
        path: &Path,
        task: &TaskRecord,
        timestamp: &str,
        cursor: Option<usize>,
    ) -> Result<WorkspaceEdit, TaskEditError> {
        if task.state() != TaskState::Open {
            return Err(TaskEditError::TaskAlreadyClosed);
        }
        if !task.focus_valid() {
            return Err(TaskEditError::InvalidFocusHistory);
        }
        if task.is_focused() {
            return Ok(retain_focus_task(no_focus_edit(entry, path), path, task));
        }
        let green = entry.parsed.green();
        let existing = task_declaration(green, task, "focused")
            .map_err(|_| TaskEditError::InvalidFocusHistory)?;
        if existing.is_some() != task.focused.present {
            return Err(TaskEditError::InvalidFocusHistory);
        }
        if let Some(last) = task.focused.intervals.last() {
            let end = last
                .end
                .as_deref()
                .ok_or(TaskEditError::InvalidFocusHistory)?;
            if focus_precedes(timestamp, end) {
                return Err(TaskEditError::ClockRegression);
            }
        }
        let interval = format!("{timestamp}--");
        let edits = self
            .task_declaration_edits(
                entry,
                task,
                &[DeclarationEdit::AppendPropertyItem {
                    key: "focused".into(),
                    item: interval,
                }],
                cursor,
            )
            .map_err(|_| TaskEditError::GeneratedInvalid)?;
        Ok(focus_result(entry, path, task, edits))
    }

    fn unfocus_edit(
        &self,
        entry: &DocumentEntry,
        path: &Path,
        task: &TaskRecord,
        timestamp: &str,
        cursor: Option<usize>,
    ) -> Result<WorkspaceEdit, TaskEditError> {
        if !task.focus_valid() {
            return Err(TaskEditError::InvalidFocusHistory);
        }
        if !task.has_open_focus_interval() {
            return Ok(retain_focus_task(no_focus_edit(entry, path), path, task));
        }
        let green = entry.parsed.green();
        let existing = task_declaration(green, task, "focused")
            .map_err(|_| TaskEditError::InvalidFocusHistory)?
            .ok_or(TaskEditError::InvalidFocusHistory)?;
        let declaration = closed_focus_declaration(existing, task, timestamp)?;
        let edits = self
            .task_declaration_edits(
                entry,
                task,
                &[DeclarationEdit::SetProperty(declaration)],
                cursor,
            )
            .map_err(|_| TaskEditError::GeneratedInvalid)?;
        Ok(focus_result(entry, path, task, edits))
    }

    fn recurring_task_status_edit(
        &self,
        entry: &DocumentEntry,
        task: &TaskRecord,
        status: TaskStatus,
        timestamp: &str,
    ) -> Result<WorkspaceEdit, TaskEditError> {
        let recur = task
            .recur
            .as_ref()
            .ok_or(TaskEditError::InvalidRecurrence)?;
        let due = task.due.as_ref().ok_or(TaskEditError::InvalidRecurrence)?;
        let next_due =
            next_task_datetime(&due.value, &recur.value).ok_or(TaskEditError::InvalidRecurrence)?;
        let next_wait = match &task.wait {
            Some(wait) => Some(
                next_task_datetime(&wait.value, &recur.value)
                    .ok_or(TaskEditError::InvalidRecurrence)?,
            ),
            None => None,
        };
        let current = entry
            .current
            .as_ref()
            .ok_or(TaskEditError::StaleOrInvalidDocument)?;
        let mut reserved = current
            .output
            .anchors()
            .iter()
            .map(|anchor| anchor.id.value.clone())
            .collect::<HashSet<_>>();
        let current_id = task
            .id
            .as_ref()
            .map(|id| id.value.clone())
            .unwrap_or_else(|| {
                let id = unique_task_instance_id(&task.title, &due.value, &reserved);
                reserved.insert(id.clone());
                id
            });
        let next_id = unique_task_instance_id(&task.title, &next_due, &reserved);

        let task_ranges = current
            .output
            .tasks()
            .tasks
            .iter()
            .filter(|candidate| {
                task.range.start <= candidate.range.start && candidate.range.end <= task.range.end
            })
            .map(|candidate| candidate.range.clone())
            .collect::<Vec<_>>();
        let owned = own_green_block_paths(entry.parsed.green(), task.range.clone(), &task_ranges)
            .map_err(|_| TaskEditError::TaskNotFound)?;
        let mut current = owned.block.clone();
        let mut next = owned.block;
        let clone_context = RecurringTaskCloneContext {
            next_id: &next_id,
            timestamp,
            next_due: &next_due,
            next_wait: next_wait.as_deref(),
            recur: &recur.value,
            current_id: &current_id,
        };
        let options = self.declaration_options(&entry.path);
        // The next instance starts without ids, closure fields or focus history.
        prepare_recurring_task_clone(&mut next, &owned.target_paths, &clone_context, options)
            .map_err(|_| TaskEditError::GeneratedInvalid)?;

        let mut intents = Vec::new();
        if task.id.is_none() {
            intents.push(DeclarationEdit::id(current_id));
        }
        intents.push(DeclarationEdit::property(status.attribute(), timestamp));
        if let Some(closed) = closed_focus_intent(entry.parsed.green(), task, timestamp)? {
            intents.push(closed);
        }
        edit_owned_declarations(&mut current, &intents, options)
            .map_err(|_| TaskEditError::GeneratedInvalid)?;
        let edit = replace_green_blocks(entry.parsed.green(), task.range.clone(), &[current, next])
            .map_err(|_| TaskEditError::GeneratedInvalid)?;
        let mut result = single_document_edit(entry, entry.path.clone(), edit);
        result.generated_task = Some(TaskRef { path: entry.path.clone(), id: Some(next_id) });
        Ok(result)
    }

    pub(super) fn resolve_task_target(
        &self,
        from: &Path,
        target: &TaskReferenceTarget,
    ) -> Result<TaskTargetResolution, WorkspaceQueryError> {
        let (path, id) = match target {
            TaskReferenceTarget::Internal { id } => (normalize(from), id.clone()),
            TaskReferenceTarget::External { path, id } => {
                (resolve_relative(from, path), id.clone())
            }
            TaskReferenceTarget::Document { path } => {
                let path = resolve_relative(from, path);
                if !self.contains_path(&path)? && !path.is_file() {
                    return Ok(TaskTargetResolution::UnresolvedPath { path });
                }
                let task = if self.documents.contains_key(&path) {
                    self.current_output(&path)
                        .and_then(|o| o.tasks().document_task().map(|t| t.to_owned()))
                } else if let Some(store) = &self.disk_store {
                    store.document_task_for_path(&path)?
                } else {
                    None
                };
                return Ok(match task {
                    Some(task) => TaskTargetResolution::Task {
                        target: TaskRef { path, id: None },
                        task: Box::new(task),
                    },
                    None => TaskTargetResolution::NotDocumentTask { path },
                });
            }
            TaskReferenceTarget::Invalid => return Ok(TaskTargetResolution::Invalid),
        };
        if !self.contains_path(&path)? && !path.is_file() {
            return Ok(TaskTargetResolution::UnresolvedPath { path });
        }
        let matching_anchors = self.anchors_named(&path, &id)?;
        if matching_anchors.is_empty() {
            return Ok(TaskTargetResolution::UnresolvedAnchor { path, id });
        }
        if matching_anchors.len() > 1 {
            return Ok(TaskTargetResolution::AmbiguousAnchor { path, id });
        }
        let start = matching_anchors[0].range.start;
        let task = if let Some(entry) = self.documents.get(&path) {
            entry.current.as_ref().and_then(|current| {
                current
                    .output
                    .tasks()
                    .list_task_at(start)
                    .filter(|task| task.id_value() == Some(id.as_str()))
                    .map(|task| task.to_owned())
            })
        } else if let Some(store) = &self.disk_store {
            store
                .tasks_by_keys(&[StoredTaskKey {
                    path: path.clone(),
                    start,
                }])?
                .into_iter()
                .map(|stored| stored.record)
                .find(|task| task.id.as_ref().is_some_and(|task_id| task_id.value == id))
        } else {
            None
        };
        let Some(task) = task else {
            return Ok(TaskTargetResolution::NotTask { path, id });
        };
        Ok(TaskTargetResolution::Task {
            target: TaskRef { path, id: Some(id) },
            task: Box::new(task),
        })
    }

    pub(super) fn task_dependency_graph(
        &self,
    ) -> Result<HashMap<TaskRef, Vec<TaskRef>>, WorkspaceQueryError> {
        let open_paths = self.open_paths();
        let mut task_by_key = HashMap::<StoredTaskKey, TaskRef>::new();
        let mut task_counts = HashMap::<TaskRef, usize>::new();
        let mut anchor_counts = HashMap::<TaskRef, usize>::new();
        let mut relations = Vec::<(StoredTaskKey, TaskRef)>::new();

        for entry in self.documents.values() {
            let Some(current) = &entry.current else {
                continue;
            };
            for anchor in current.output.anchors().views() {
                *anchor_counts
                    .entry(TaskRef {
                        path: entry.path.clone(),
                        id: Some(anchor.id_value().to_owned()),
                    })
                    .or_default() += 1;
            }
            for task in current.output.tasks().tasks.views() {
                let Some(task_ref) = TaskRef::from_parts(
                    &entry.path,
                    task.owner() == TaskOwner::Document,
                    task.id_value().map(str::to_owned),
                ) else {
                    continue;
                };
                let key = StoredTaskKey {
                    path: entry.path.clone(),
                    start: task.source_key(),
                };
                *task_counts.entry(task_ref.clone()).or_default() += 1;
                task_by_key.insert(key.clone(), task_ref);
                for dependency in task.dependency_targets() {
                    if let Some(target) = dependency_task_ref(&entry.path, dependency) {
                        relations.push((key.clone(), target));
                    }
                }
            }
        }
        if let Some(store) = &self.disk_store {
            for (path, id) in store.anchor_identities(&open_paths)? {
                *anchor_counts
                    .entry(TaskRef { path, id: Some(id) })
                    .or_default() += 1;
            }
            for fact in store.task_identities(&open_paths)? {
                let Some(task_ref) = TaskRef::from_parts(&fact.path, fact.document_task, fact.id)
                else {
                    continue;
                };
                *task_counts.entry(task_ref.clone()).or_default() += 1;
                task_by_key.insert(
                    StoredTaskKey {
                        path: fact.path,
                        start: fact.start,
                    },
                    task_ref,
                );
            }
            relations.extend(
                store
                    .task_dependency_relations(&open_paths)?
                    .into_iter()
                    .map(|relation| {
                        (
                            StoredTaskKey {
                                path: relation.source_path,
                                start: relation.source_start,
                            },
                            TaskRef {
                                path: relation.target_path,
                                id: relation.target_id,
                            },
                        )
                    }),
            );
        }

        let unique = |task_ref: &TaskRef| {
            task_counts.get(task_ref) == Some(&1)
                && (task_ref.id.is_none() || anchor_counts.get(task_ref) == Some(&1))
        };
        let mut graph = task_counts
            .keys()
            .filter(|task_ref| unique(task_ref))
            .cloned()
            .map(|task_ref| (task_ref, Vec::new()))
            .collect::<HashMap<_, _>>();
        for (source_key, target) in relations {
            let Some(source) = task_by_key.get(&source_key) else {
                continue;
            };
            if unique(source) && unique(&target) {
                graph.entry(source.clone()).or_default().push(target);
            }
        }
        for dependencies in graph.values_mut() {
            dependencies
                .sort_by(|left, right| left.path.cmp(&right.path).then(left.id.cmp(&right.id)));
            dependencies.dedup();
        }
        Ok(graph)
    }
}

pub(super) fn task_graph_inputs_equal(
    left: &plumb_semantics::DocumentOutput,
    right: &plumb_semantics::DocumentOutput,
) -> bool {
    (left.anchors() == right.anchors()
        || left
            .anchors()
            .views()
            .map(|anchor| anchor.id_value())
            .eq(right.anchors().views().map(|anchor| anchor.id_value())))
        && (left.tasks().tasks == right.tasks().tasks || {
            let mut left =
                left.tasks().tasks.views().filter(|task| {
                    task.owner() == TaskOwner::Document || task.id_value().is_some()
                });
            let mut right =
                right.tasks().tasks.views().filter(|task| {
                    task.owner() == TaskOwner::Document || task.id_value().is_some()
                });
            loop {
                match (left.next(), right.next()) {
                    (None, None) => break true,
                    (Some(left), Some(right))
                        if left.owner() == right.owner()
                            && left.id_value() == right.id_value()
                            && left.dependency_targets().eq(right.dependency_targets()) => {}
                    _ => break false,
                }
            }
        })
}

fn dependency_task_ref(source_path: &Path, target: &TaskReferenceTarget) -> Option<TaskRef> {
    match target {
        TaskReferenceTarget::Internal { id } => Some(TaskRef {
            path: normalize(source_path),
            id: Some(id.clone()),
        }),
        TaskReferenceTarget::External { path, id } => Some(TaskRef {
            path: resolve_relative(source_path, path),
            id: Some(id.clone()),
        }),
        TaskReferenceTarget::Document { path } => Some(TaskRef {
            path: resolve_relative(source_path, path),
            id: None,
        }),
        TaskReferenceTarget::Invalid => None,
    }
}

/// The deepest task covering `offset` in any closure state.
///
/// `unfocus` uses this so an explicitly requested interval end can still repair
/// a closed task whose hand-edited history kept an open interval. `focus` uses
/// the open-only locator below instead.
fn any_task_at(
    tasks: &SemanticRecords<TaskRecord>,
    offset: usize,
) -> Result<TaskRecord, TaskEditError> {
    tasks
        .iter()
        .filter(|task| task.range.start <= offset && offset <= task.range.end)
        .max_by_key(|task| (task.depth, task.range.start))
        .ok_or(TaskEditError::TaskNotFound)
}

/// Preserve list-ancestor fallback, but never promote a child-targeted action
/// to the document task just because no containing list task is open.
fn focus_task_at(
    tasks: &SemanticRecords<TaskRecord>,
    offset: usize,
) -> Result<TaskRecord, TaskEditError> {
    let deepest = any_task_at(tasks, offset)?;
    tasks
        .iter()
        .filter(|task| {
            task.state() == TaskState::Open
                && task.range.start <= offset
                && offset <= task.range.end
                && (task.owner != TaskOwner::Document || deepest.owner == TaskOwner::Document)
        })
        .max_by_key(|task| (task.depth, task.range.start))
        .ok_or(TaskEditError::TaskAlreadyClosed)
}

// These declaration edits preserve the selected owner marker. This proof belongs
// to the operation, not an adapter guessing identity from a refreshed offset.
fn retain_focus_task(mut edit: WorkspaceEdit, path: &Path, task: &TaskRecord) -> WorkspaceEdit {
    if task.owner == TaskOwner::Item && task.id.is_none() {
        edit.retained_task = Some(crate::TaskSourceRef { path: path.to_path_buf(), start: task.source_key() });
    }
    edit
}

/// A successful idempotent operation still reports the revision it inspected,
/// but proposes no text edit.
fn no_focus_edit(entry: &DocumentEntry, path: &Path) -> WorkspaceEdit {
    single_document_edits(entry, path.to_path_buf(), Vec::new())
}

/// Whether `timestamp` is strictly before `reference` on the actual instant
/// timeline. Unparseable values count as a regression rather than a guess.
fn focus_precedes(timestamp: &str, reference: &str) -> bool {
    match (
        DateTime::parse_from_rfc3339(timestamp),
        DateTime::parse_from_rfc3339(reference),
    ) {
        (Ok(timestamp), Ok(reference)) => timestamp < reference,
        _ => true,
    }
}

/// The intent ending the open focus interval of `task`, if it has one.
///
/// This is how Complete and Cancel stay atomic: the caller writes the closure
/// field and the interval end through the same declaration transaction. An
/// unrepresentable or invalid history and a timestamp that precedes the open
/// interval's start fail before any edit is produced.
fn closed_focus_intent(
    green: &plumb_syntax::GreenDocument,
    task: &TaskRecord,
    timestamp: &str,
) -> Result<Option<DeclarationEdit>, TaskEditError> {
    if !task.focus_valid() {
        return Err(TaskEditError::InvalidFocusHistory);
    }
    if !task.focused.present || !task.has_open_focus_interval() {
        return Ok(None);
    }
    let declaration = task_declaration(green, task, "focused")
        .map_err(|_| TaskEditError::InvalidFocusHistory)?
        .ok_or(TaskEditError::InvalidFocusHistory)?;
    Ok(Some(DeclarationEdit::SetProperty(closed_focus_declaration(
        declaration,
        task,
        timestamp,
    )?)))
}

/// Focus edits of an item task also report the retained owner.
fn focus_result(
    entry: &DocumentEntry,
    path: &Path,
    task: &TaskRecord,
    edits: Vec<plumb_edit::TextEdit>,
) -> WorkspaceEdit {
    let result = single_document_edits(entry, path.to_path_buf(), edits);
    match task.owner {
        TaskOwner::Document => result,
        TaskOwner::Item => retain_focus_task(result, path, task),
    }
}

fn task_declaration(
    green: &plumb_syntax::GreenDocument,
    task: &TaskRecord,
    key: &str,
) -> Result<Option<OwnedDeclaration>, plumb_edit::EditError> {
    match task.owner {
        TaskOwner::Document => green_root_declaration(green, key),
        TaskOwner::Item => green_declaration_at(green, task.range.clone(), key),
    }
}

fn closed_focus_declaration(
    mut declaration: OwnedDeclaration,
    task: &TaskRecord,
    timestamp: &str,
) -> Result<OwnedDeclaration, TaskEditError> {
    if !task.focus_valid() {
        return Err(TaskEditError::InvalidFocusHistory);
    }
    let mut items = declaration
        .items()
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if items.len() != task.focused.intervals.len() {
        return Err(TaskEditError::InvalidFocusHistory);
    }
    let last = task
        .focused
        .intervals
        .last()
        .ok_or(TaskEditError::InvalidFocusHistory)?;
    if focus_precedes(timestamp, &last.start) {
        return Err(TaskEditError::ClockRegression);
    }
    let item = items.last_mut().ok_or(TaskEditError::InvalidFocusHistory)?;
    let start = item.strip_suffix("--").unwrap_or(item.as_str()).to_owned();
    *item = format!("{start}--{timestamp}");
    declaration.value = match declaration.value {
        OwnedDeclarationValue::Scalar(_) => OwnedDeclarationValue::Scalar(items.remove(0)),
        OwnedDeclarationValue::List(_) => OwnedDeclarationValue::List(items),
        OwnedDeclarationValue::Sequence(_) => return Err(TaskEditError::InvalidFocusHistory),
    };
    Ok(declaration)
}

pub(super) fn owned_at_path_mut<'a>(
    owned: &'a mut OwnedBlock,
    path: &[usize],
) -> Option<&'a mut OwnedBlock> {
    let Some((index, remaining)) = path.split_first() else {
        return Some(owned);
    };
    let child = owned.children_mut()?.get_mut(*index)?;
    owned_at_path_mut(child, remaining)
}

pub(super) fn validate_task_authoring_input(
    input: &TaskAuthoringInput,
    timestamp: &str,
) -> Result<(), TaskAuthoringError> {
    for value in [
        Some(timestamp),
        input.created.as_deref(),
        input.due.as_deref(),
        input.wait.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        DateTime::parse_from_rfc3339(value).map_err(|_| TaskAuthoringError::InvalidDatetime)?;
    }
    if input.recur.as_deref().is_some_and(|value| {
        let Some(number) = value
            .strip_prefix('P')
            .and_then(|value| value.get(..value.len().saturating_sub(1)))
        else {
            return true;
        };
        !matches!(value.chars().last(), Some('D' | 'W' | 'M' | 'Y'))
            || number.parse::<u64>().ok().is_none_or(|number| number == 0)
    }) {
        return Err(TaskAuthoringError::InvalidRecurrence);
    }
    if input.recur.is_some() && input.due.is_none() {
        return Err(TaskAuthoringError::InvalidRecurrence);
    }
    for reference in input.prev.iter().chain(&input.depends) {
        if matches!(
            parse_task_reference_target(reference),
            TaskReferenceTarget::Invalid
        ) {
            return Err(TaskAuthoringError::InvalidReference);
        }
    }
    Ok(())
}

pub(super) fn owned_authored_task(
    input: &TaskAuthoringInput,
    id: &str,
    timestamp: &str,
    options: DeclarationEditOptions,
) -> OwnedBlock {
    let mut intents = vec![DeclarationEdit::facet("task"), DeclarationEdit::id(id)];
    intents.extend(authored_task_field_intents(input, timestamp));
    with_declarations(OwnedBlock::marked("-", &input.title), &intents, options)
        .expect("validated task fields have an owned declaration shape")
}

pub(super) fn update_owned_task(
    mut owned: OwnedBlock,
    task: &TaskRecord,
    input: &TaskAuthoringInput,
    timestamp: &str,
    options: DeclarationEditOptions,
) -> OwnedBlock {
    owned.set_head_text(&input.title);
    let intents = authored_task_field_intents(
        input,
        task.created
            .as_ref()
            .map_or(timestamp, |created| created.value.as_str()),
    );
    edit_owned_declarations(&mut owned, &intents, options)
        .expect("validated task fields have an owned declaration shape");
    owned
}

/// Every authored task field: present values are set in place, absent ones removed.
fn authored_task_field_intents(
    input: &TaskAuthoringInput,
    default_created: &str,
) -> Vec<DeclarationEdit> {
    let mut intents = vec![DeclarationEdit::property(
        "created",
        input.created.as_deref().unwrap_or(default_created),
    )];
    let priority = input.priority.map(|priority| priority.to_string());
    for (key, value) in [
        ("due", input.due.as_deref()),
        ("wait", input.wait.as_deref()),
        ("recur", input.recur.as_deref()),
        ("prev", input.prev.as_deref()),
        ("priority", priority.as_deref()),
    ] {
        intents.push(match value.filter(|value| !value.is_empty()) {
            Some(value) => DeclarationEdit::property(key, value),
            None => DeclarationEdit::remove_property(key),
        });
    }
    intents.push(DeclarationEdit::references("depends", &input.depends));
    intents
}
