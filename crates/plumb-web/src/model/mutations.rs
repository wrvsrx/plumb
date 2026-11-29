use super::*;
use plumb_workspace::{ItemSourceError, ItemSourcePart};
use std::io::Write;

#[derive(Debug)]
pub(crate) enum ItemMutationError {
    Unavailable,
    Conflict,
    InvalidSource(String),
    Io(String),
    WrittenButNotPublished(String),
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ItemSourceChange {
    start: usize,
    end: usize,
    byte_delta: isize,
}

impl From<ItemSourceError> for ItemMutationError {
    fn from(error: ItemSourceError) -> Self {
        match error {
            ItemSourceError::StaleRevision => Self::Conflict,
            ItemSourceError::Unavailable => Self::Unavailable,
            ItemSourceError::InvalidSource(error) => Self::InvalidSource(error),
        }
    }
}

impl WebWorkspace {
    fn item_entry(&self, id: &str, revision: i64) -> Result<DocumentEntry, ItemMutationError> {
        let path = self.document_path(id).ok_or(ItemMutationError::Unavailable)?;
        let source = self.documents.get(path).ok_or(ItemMutationError::Unavailable)?;
        if source.revision != revision || !self.document_source_matches_disk(path) {
            return Err(ItemMutationError::Conflict);
        }
        self.document_entry(path).map_err(ItemMutationError::Io)?.ok_or(ItemMutationError::Unavailable)
    }

    pub(crate) fn item_source(&self, id: &str, revision: i64, start: usize, part: ItemSourcePart) -> Result<String, ItemMutationError> {
        Ok(self.item_entry(id, revision)?.item_source(revision, start, part)?)
    }

    pub(crate) fn save_item_source(
        &mut self,
        id: &str,
        revision: i64,
        start: usize,
        part: ItemSourcePart,
        source: &str,
    ) -> Result<(i64, Vec<ItemSourceChange>), ItemMutationError> {
        let entry = self.item_entry(id, revision)?;
        let Some(edit) = entry.replace_item_source(revision, start, part, source)? else {
            return Ok((revision, Vec::new()));
        };
        let geometry = edit.document_changes.iter().flat_map(|change| &change.edits).map(|edit| ItemSourceChange {
            start: edit.range.start,
            end: edit.range.end,
            byte_delta: edit.new_text.len() as isize - edit.range.len() as isize,
        }).collect();
        let path = &entry.path;
        let updated = apply_guarded_edit(entry.parsed.source().to_owned(), path, revision, edit, "item")
            .map_err(ItemMutationError::Io)?;
        let io = |error: std::io::Error| ItemMutationError::Io(format!("cannot write {}: {error}", path.display()));
        let canonical = path.canonicalize().map_err(io)?;
        if canonical != *path && !canonical.starts_with(self.root.canonicalize().map_err(io)?) {
            return Err(ItemMutationError::Conflict);
        }
        let mut staged = tempfile::NamedTempFile::new_in(canonical.parent().ok_or(ItemMutationError::Unavailable)?).map_err(io)?;
        staged.as_file().set_permissions(canonical.metadata().map_err(io)?.permissions()).map_err(io)?;
        staged.write_all(updated.as_bytes()).map_err(io)?;
        staged.as_file().sync_all().map_err(io)?;
        if path.canonicalize().ok().as_ref() != Some(&canonical) || !self.document_source_matches_disk(path) {
            return Err(ItemMutationError::Conflict);
        }
        staged.persist(&canonical).map_err(|error| io(error.error))?;
        self.refresh_document(path, self.revision() + 1)
            .map_err(ItemMutationError::WrittenButNotPublished)?;
        let current = &self.documents[path];
        if current.source.as_ref() != updated {
            return Err(ItemMutationError::WrittenButNotPublished(
                "the document changed again before the saved revision was published".into(),
            ));
        }
        Ok((current.revision, geometry))
    }
}

impl WebWorkspace {
    pub fn set_document_task_facet(
        &self,
        document_id: &str,
        revision: &str,
        present: bool,
    ) -> Result<(), String> {
        let path = self.guarded_document(document_id, revision, "task")?;
        let source = std::fs::read_to_string(path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        let workspace = self.operation_workspace(path)?;
        let edit = if present {
            let timestamp = Local::now().fixed_offset().to_rfc3339_opts(SecondsFormat::Secs, false);
            workspace.mark_document_task(path, &timestamp)
        } else {
            workspace.remove_document_task(path)
        }.map_err(|error| error.to_string())?;
        if edit.document_changes.iter().all(|change| change.edits.is_empty()) {
            return Ok(());
        }
        self.write_workspace_edit(path, source, edit, "task")
    }

    pub fn set_task_status(
        &self,
        document_id: &str,
        locator: &WebTaskLocator,
        revision: &str,
        status: TaskStatus,
    ) -> Result<Option<String>, String> {
        let path = self
            .document_path(document_id)
            .ok_or_else(|| "unknown task document".to_string())?;
        let entry = self
            .document_entry(path)?
            .filter(|entry| entry.current.is_some())
            .ok_or_else(|| "task document is invalid".to_string())?;
        if entry.revision.to_string() != revision {
            return Err("task document changed; refresh before retrying".to_string());
        }
        let disk_source = std::fs::read_to_string(path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        if disk_source != entry.parsed.source() {
            return Err("task document changed on disk; refresh before retrying".to_string());
        }
        let timestamp = Local::now()
            .fixed_offset()
            .to_rfc3339_opts(SecondsFormat::Secs, false);
        let operation_workspace = self.operation_workspace_with_entry(entry.clone());
        let edit = match locator {
            WebTaskLocator::Document => operation_workspace.set_document_task_status(path, status, &timestamp),
            WebTaskLocator::Id { id } => {
                operation_workspace.set_task_status_by_id(path, id, status, &timestamp)
            }
            WebTaskLocator::Offset { offset } => {
                let indexed = entry
                    .current
                    .as_ref()
                    .expect("current output checked")
                    .output
                    .tasks()
                    .tasks
                    .iter()
                    .any(|task| task.owner == plumb_semantics::TaskOwner::Item && task.range.start == *offset);
                if !indexed {
                    return Err("task position changed; refresh before retrying".to_string());
                }
                operation_workspace.set_task_status(path, *offset, status, &timestamp)
            }
        }
        .map_err(|error| error.to_string())?;
        let generated_key = edit.generated_task.as_ref().and_then(|task| task.id.as_ref())
            .map(|id| format!("{document_id}:{id}"));
        let updated = apply_guarded_edit(disk_source, path, entry.revision, edit, "task")?;
        validate_generated_source(path, entry.revision, &updated, "task")?;
        std::fs::write(path, updated)
            .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
        Ok(generated_key)
    }

    /// Focus a task by appending one open interval, or close its open interval.
    ///
    /// Both actions reuse the status-change guard: document identity, live
    /// revision, on-disk source equality, one operation instant, and a
    /// revision-bound locator. The protocol-neutral workspace operation owns the
    /// idempotence and rejection rules; this layer only projects them over the
    /// Web locator and writes the guarded result.
    pub fn focus_task(
        &self,
        document_id: &str,
        locator: &WebTaskLocator,
        revision: &str,
    ) -> Result<Option<RetainedFocusTask>, String> {
        self.mutate_task_focus(document_id, locator, revision, true)
    }

    pub fn unfocus_task(
        &self,
        document_id: &str,
        locator: &WebTaskLocator,
        revision: &str,
    ) -> Result<Option<RetainedFocusTask>, String> {
        self.mutate_task_focus(document_id, locator, revision, false)
    }

    fn mutate_task_focus(
        &self,
        document_id: &str,
        locator: &WebTaskLocator,
        revision: &str,
        focus: bool,
    ) -> Result<Option<RetainedFocusTask>, String> {
        let path = self
            .document_path(document_id)
            .ok_or_else(|| "unknown task document".to_string())?;
        let entry = self
            .document_entry(path)?
            .filter(|entry| entry.current.is_some())
            .ok_or_else(|| "task document is invalid".to_string())?;
        if entry.revision.to_string() != revision {
            return Err("task document changed; refresh before retrying".to_string());
        }
        let disk_source = std::fs::read_to_string(path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        if disk_source != entry.parsed.source() {
            return Err("task document changed on disk; refresh before retrying".to_string());
        }
        // One operation takes one instant, so a focus span never mixes two
        // clock reads, and a rejected operation writes nothing.
        let timestamp = Local::now()
            .fixed_offset()
            .to_rfc3339_opts(SecondsFormat::Secs, false);
        let operation_workspace = self.operation_workspace_with_entry(entry.clone());
        let edit = match locator {
            WebTaskLocator::Document => {
                if focus {
                    operation_workspace.focus_document_task(path, &timestamp)
                } else {
                    operation_workspace.unfocus_document_task(path, &timestamp)
                }
            }
            WebTaskLocator::Id { id } => {
                if focus {
                    operation_workspace.focus_task_by_id(path, id, &timestamp)
                } else {
                    operation_workspace.unfocus_task_by_id(path, id, &timestamp)
                }
            }
            WebTaskLocator::Offset { offset } => {
                let indexed = entry
                    .current
                    .as_ref()
                    .expect("current output checked")
                    .output
                    .tasks()
                    .tasks
                    .iter()
                    .any(|task| task.owner == plumb_semantics::TaskOwner::Item && task.range.start == *offset);
                if !indexed {
                    return Err("task position changed; refresh before retrying".to_string());
                }
                if focus {
                    operation_workspace.focus_task(path, *offset, &timestamp)
                } else {
                    operation_workspace.unfocus_task(path, *offset, &timestamp)
                }
            }
        }
        .map_err(|error| error.to_string())?;
        let retained = edit.retained_task.as_ref().map(|task| task.start);
        // Idempotent operations (already focused, or no open interval to close)
        // succeed without touching the file: the shared operation returns an
        // empty edit, and a no-op must not be reported as a failed mutation.
        if edit
            .document_changes
            .iter()
            .all(|change| change.edits.is_empty())
        {
            return Ok(retained.map(|offset| RetainedFocusTask { offset, source: disk_source }));
        }
        let updated = apply_guarded_edit(disk_source, path, entry.revision, edit, "task")?;
        validate_generated_source(path, entry.revision, &updated, "task")?;
        std::fs::write(path, &updated)
            .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
        Ok(retained.map(|offset| RetainedFocusTask { offset, source: updated }))
    }

    pub fn create_task(
        &self,
        document_id: &str,
        revision: &str,
        input: &WebTaskInput,
        placement: &WebTaskPlacement,
    ) -> Result<(), String> {
        let path = self.guarded_document(document_id, revision, "task")?;
        let source = std::fs::read_to_string(path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        let input = self.task_authoring_input(path, input)?;
        let operation_workspace = self.operation_workspace(path)?;
        let placement = self.task_placement(&operation_workspace, path, placement)?;
        let timestamp = Local::now()
            .fixed_offset()
            .to_rfc3339_opts(SecondsFormat::Secs, false);
        let edit = operation_workspace
            .create_task(path, &input, &placement, &timestamp)
            .map_err(task_authoring_error)?;
        self.write_workspace_edit(path, source, edit, "task")
    }

    pub fn update_task_fields(
        &self,
        document_id: &str,
        locator: &WebTaskLocator,
        revision: &str,
        input: &WebTaskInput,
        placement: Option<&WebTaskPlacement>,
    ) -> Result<(), String> {
        let path = self.guarded_document(document_id, revision, "task")?;
        let source = std::fs::read_to_string(path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        let timestamp = Local::now()
            .fixed_offset()
            .to_rfc3339_opts(SecondsFormat::Secs, false);
        let operation_workspace = self.operation_workspace(path)?;
        let original_range = task_range_in(&operation_workspace, path, locator)?;
        let placement = placement
            .map(|placement| self.task_placement(&operation_workspace, path, placement))
            .transpose()?;
        let input = self.task_authoring_input(path, input)?;
        let edit = operation_workspace
            .update_and_move_task(path, original_range, &input, placement.as_ref(), &timestamp)
            .map_err(task_authoring_error)?;
        self.write_workspace_edit(path, source, edit, "task")
    }

    fn task_placement(
        &self,
        workspace: &Workspace,
        path: &Path,
        placement: &WebTaskPlacement,
    ) -> Result<TaskPlacement, String> {
        Ok(TaskPlacement {
            parent: placement
                .parent
                .as_ref()
                .map(|locator| task_range_in(workspace, path, locator))
                .transpose()?,
            after: placement
                .after
                .as_ref()
                .map(|locator| task_range_in(workspace, path, locator))
                .transpose()?,
        })
    }

    fn task_authoring_input(
        &self,
        source_path: &Path,
        input: &WebTaskInput,
    ) -> Result<TaskAuthoringInput, String> {
        Ok(TaskAuthoringInput {
            title: input.title.clone(),
            created: input.created.clone().filter(|value| !value.is_empty()),
            due: input.due.clone().filter(|value| !value.is_empty()),
            wait: input.wait.clone().filter(|value| !value.is_empty()),
            recur: input.recur.clone().filter(|value| !value.is_empty()),
            prev: input
                .prev
                .as_ref()
                .map(|reference| self.task_reference_input(source_path, reference))
                .transpose()?,
            depends: input
                .depends
                .iter()
                .map(|reference| self.task_reference_input(source_path, reference))
                .collect::<Result<Vec<_>, _>>()?,
            priority: input.priority,
        })
    }

    pub(super) fn task_reference_input(
        &self,
        source_path: &Path,
        reference: &WebTaskReferenceInput,
    ) -> Result<String, String> {
        let target_path = self
            .document_path(&reference.document_id)
            .ok_or_else(|| "unknown task reference document".to_string())?;
        let task = self
            .workspace
            .document_tasks(target_path)
            .map_err(|e| e.to_string())?
            .value
            .into_iter()
            .find(|task| match &reference.locator {
                WebTaskLocator::Document => task.owner == plumb_semantics::TaskOwner::Document,
                WebTaskLocator::Id { id } => {
                    task.id.as_ref().is_some_and(|field| field.value == *id)
                }
                WebTaskLocator::Offset { offset } => {
                    task.owner == plumb_semantics::TaskOwner::Item
                        && task.range.start == *offset
                }
            })
            .ok_or_else(|| "task reference is no longer available".to_string())?;
        if task.owner == plumb_semantics::TaskOwner::Document {
            return relative_web_path(source_path, target_path)
                .ok_or_else(|| "task reference path is not valid UTF-8".to_string());
        }
        let id = task
            .id
            .as_ref()
            .ok_or_else(|| "task references require an explicit id".to_string())?;
        if target_path == source_path {
            Ok(format!("#{}", id.value))
        } else {
            let relative = relative_web_path(source_path, target_path)
                .ok_or_else(|| "task reference path is not valid UTF-8".to_string())?;
            Ok(format!("{relative}#{}", id.value))
        }
    }

    pub fn create_event(
        &self,
        document_id: &str,
        revision: &str,
        input: &WebEventInput,
    ) -> Result<(), String> {
        let input = event_input(input);
        self.mutate_event(document_id, revision, |workspace, path| {
            workspace.create_event(path, &input)
        })
    }

    pub fn update_event(
        &self,
        document_id: &str,
        locator: &WebEventLocator,
        revision: &str,
        input: &WebEventInput,
    ) -> Result<(), String> {
        let range = locator.start..locator.end;
        let input = event_input(input);
        self.mutate_event(document_id, revision, |workspace, path| {
            workspace.update_event(path, range, &input)
        })
    }

    pub fn delete_event(
        &self,
        document_id: &str,
        locator: &WebEventLocator,
        revision: &str,
    ) -> Result<(), String> {
        let range = locator.start..locator.end;
        self.mutate_event(document_id, revision, |workspace, path| {
            workspace.delete_event(path, range)
        })
    }

    fn mutate_event(
        &self,
        document_id: &str,
        revision: &str,
        mutation: impl FnOnce(
            &Workspace,
            &Path,
        ) -> Result<plumb_workspace::WorkspaceEdit, EventEditError>,
    ) -> Result<(), String> {
        let path = self.guarded_document(document_id, revision, "event")?;
        let source = std::fs::read_to_string(path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        let operation_workspace = self.operation_workspace(path)?;
        let edit = mutation(&operation_workspace, path).map_err(event_edit_error)?;
        self.write_workspace_edit(path, source, edit, "event")
    }

    fn guarded_document<'a>(
        &'a self,
        document_id: &str,
        revision: &str,
        kind: &str,
    ) -> Result<&'a Path, String> {
        let path = self
            .document_path(document_id)
            .ok_or_else(|| format!("unknown {kind} document"))?;
        let document = self
            .documents
            .get(path)
            .ok_or_else(|| format!("{kind} document is invalid"))?;
        if document.revision.to_string() != revision {
            return Err(format!("{kind} document changed; refresh before retrying"));
        }
        let disk_source = std::fs::read_to_string(path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        if disk_source != document.source.as_ref() {
            return Err(format!(
                "{kind} document changed on disk; refresh before retrying"
            ));
        }
        Ok(path)
    }

    fn write_workspace_edit(
        &self,
        path: &Path,
        source: String,
        edit: plumb_workspace::WorkspaceEdit,
        kind: &str,
    ) -> Result<(), String> {
        let revision = self
            .documents
            .get(path)
            .ok_or_else(|| format!("{kind} document is no longer indexed"))?
            .revision;
        let updated = apply_guarded_edit(source, path, revision, edit, kind)?;
        validate_generated_source(path, revision, &updated, kind)?;
        std::fs::write(path, updated)
            .map_err(|error| format!("cannot write {}: {error}", path.display()))
    }
}
