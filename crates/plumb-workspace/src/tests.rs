use std::sync::atomic::{AtomicU64, Ordering};

use super::*;

#[test]
fn document_task_patch_preserves_body_and_checks_document_dependency_cycles() {
    let source = "`+ task\n`= title Original\n`= focused 2026-09-21T09:00:00+08:00--\n\nBody unchanged.\n\n`- Child\n `+ task\n `@ child\n";
    let mut workspace = Workspace::new();
    workspace.insert("doc.plumb", 1, source);
    let task = workspace.document_task("doc.plumb").unwrap();
    let edit = workspace
        .update_task_patch(
            "doc.plumb",
            task.range.clone(),
            &TaskAuthoringPatch {
                title: Some("Updated".into()),
                due: Some(Some("2026-09-22T10:00:00+08:00".into())),
                ..Default::default()
            },
            "2026-09-21T10:00:00+08:00",
        )
        .unwrap();
    let updated = apply_text_edits(source.into(), edit.document_changes[0].edits.clone()).unwrap();
    // The new field starts the first root region; the replaced title leaves its unaligned run alone.
    assert!(updated.starts_with("`= due 2026-09-22T10:00:00+08:00\n\n`+ task\n"), "{updated}");
    assert!(updated.contains("`= title Updated\n`= focused 2026-09-21T09:00:00+08:00--\n"), "{updated}");
    assert!(updated.ends_with("Body unchanged.\n\n`- Child\n `+ task\n `@ child\n"));
    let cyclic = workspace.update_task_patch(
        "doc.plumb",
        task.range.clone(),
        &TaskAuthoringPatch {
            depends: Some(vec!["doc.plumb".into()]),
            ..Default::default()
        },
        "2026-09-21T10:00:00+08:00",
    );
    assert!(matches!(
        cyclic,
        Err(WorkspaceOperationError::Operation(
            TaskAuthoringError::DependencyCycle
        ))
    ));
    let recurring = workspace.update_task_patch(
        "doc.plumb",
        task.range,
        &TaskAuthoringPatch {
            recur: Some(Some("1d".into())),
            ..Default::default()
        },
        "2026-09-21T10:00:00+08:00",
    );
    assert!(matches!(
        recurring,
        Err(WorkspaceOperationError::Operation(
            TaskAuthoringError::InvalidRecurrence
        ))
    ));
}

#[test]
fn grouped_and_sequence_references_match_persistent_task_and_event_queries() {
    let source = "`+ task\n`= depends\n `+ Project Plan.plumb\n `+ Project Plan.plumb#review\n\n`- 2026-09-21T10:00 Work\n `+ event\n `= tasks {Project Plan.plumb} {Project Plan.plumb#review}\n";
    for disk in [false, true] {
        let mut workspace = if disk {
            Workspace::with_sqlite_store(SqliteSemanticStore::open_in_memory().unwrap())
        } else {
            Workspace::new()
        };
        for (path, text) in [
            (
                "Project Plan.plumb",
                "`+ task\n\n`- Review\n `+ task\n `@ review\n",
            ),
            ("source.plumb", source),
        ] {
            if disk {
                workspace.insert_disk(path, 0, text).unwrap();
            } else {
                workspace.insert(path, 0, text);
            }
        }
        let task = workspace
            .tasks_for_path(Path::new("source.plumb"))
            .unwrap()
            .remove(0);
        let dependencies = workspace
            .task_dependencies("source.plumb", &task)
            .unwrap()
            .value;
        assert_eq!(dependencies.len(), 2);
        assert!(dependencies
            .iter()
            .any(|reference| reference.target.id.is_none()));
        assert!(dependencies
            .iter()
            .any(|reference| reference.target.id.as_deref() == Some("review")));
        for dependency in dependencies {
            assert_eq!(
                workspace
                    .events_for_task(&dependency.target)
                    .unwrap()
                    .value
                    .len(),
                1
            );
        }
    }
}

#[test]
fn authoring_multiple_document_references_preserves_paths_and_replaces_sequences() {
    let mut workspace = Workspace::new();
    let source = "Body.\n";
    workspace.insert("source.plumb", 1, source);
    let paths = vec![
        "Project Plan.plumb".to_owned(),
        "archive.plumb notes.plumb".to_owned(),
    ];
    for path in &paths {
        workspace.insert(path, 1, "`+ task\n");
    }
    let input = TaskAuthoringInput {
        title: "Dependent".into(),
        depends: paths.clone(),
        ..TaskAuthoringInput::default()
    };
    let edit = workspace
        .create_task(
            "source.plumb",
            &input,
            &TaskPlacement::default(),
            "2026-09-21T12:00:00Z",
        )
        .unwrap();
    let updated = apply_single_edit(source, &edit);
    workspace.insert("source.plumb", 2, &updated);
    let task = workspace
        .tasks_for_path(Path::new("source.plumb"))
        .unwrap()
        .remove(0);
    assert_eq!(
        task.depends
            .iter()
            .map(|reference| reference.source.clone())
            .collect::<Vec<_>>(),
        paths
    );
    assert_eq!(
        workspace
            .task_dependencies("source.plumb", &task)
            .unwrap()
            .value
            .len(),
        2
    );
    let edit = workspace
        .update_task_patch(
            "source.plumb",
            task.range,
            &TaskAuthoringPatch {
                depends: Some(vec![paths[1].clone()]),
                ..TaskAuthoringPatch::default()
            },
            "2026-09-21T13:00:00Z",
        )
        .unwrap();
    let updated = apply_single_edit(&updated, &edit);
    workspace.insert("source.plumb", 3, &updated);
    let task = workspace
        .tasks_for_path(Path::new("source.plumb"))
        .unwrap()
        .remove(0);
    assert_eq!(task.depends.len(), 1);
    assert_eq!(task.depends[0].source, paths[1]);

    let input = EventInput {
        title: "Work".into(),
        at: Some("2026-09-21T14:00:00Z".into()),
        start: None,
        end: None,
        tasks: paths.clone(),
    };
    let edit = workspace.create_event("source.plumb", &input).unwrap();
    let updated = apply_single_edit(&updated, &edit);
    workspace.insert("source.plumb", 4, &updated);
    let event = workspace
        .current_output(Path::new("source.plumb"))
        .unwrap()
        .events()
        .events
        .get(0)
        .unwrap();
    assert!(event.tasks_override);
    assert_eq!(
        event
            .tasks
            .iter()
            .map(|reference| reference.source.clone())
            .collect::<Vec<_>>(),
        paths
    );
}

#[test]
fn document_task_path_references_match_memory_disk_and_target_overlays() {
    let target_source = "`- Anonymous child\n `+ task\n\n`+ task\n`= title Project\n";
    let source = "`+ task\n`= depends ../Project Plan.plumb\n`= prev ../Project Plan.plumb\n`= priority 9\n\n`- 2026-09-21T10:00 Explicit\n `+ event\n `= tasks ../Project Plan.plumb\n\n`- 2026-09-21T11:00 Linked `->{Project ../Project Plan.plumb}\n `+ event\n";
    for disk in [false, true] {
        let mut workspace = if disk {
            Workspace::with_sqlite_store(SqliteSemanticStore::open_in_memory().unwrap())
        } else {
            Workspace::new()
        };
        for (path, text) in [
            ("Project Plan.plumb", target_source),
            ("notes/source.plumb", source),
        ] {
            if disk {
                workspace.insert_disk(path, 0, text).unwrap();
            } else {
                workspace.insert(path, 0, text);
            }
        }
        let target = TaskRef {
            path: PathBuf::from("Project Plan.plumb"),
            id: None,
        };
        let owner = TaskRef {
            path: PathBuf::from("notes/source.plumb"),
            id: None,
        };
        let task = workspace
            .tasks_for_path(Path::new("notes/source.plumb"))
            .unwrap()
            .remove(0);
        assert_eq!(
            workspace
                .task_dependencies("notes/source.plumb", &task)
                .unwrap()
                .value[0]
                .target,
            target
        );
        assert_eq!(
            workspace
                .task_previous("notes/source.plumb", &task)
                .unwrap()
                .value,
            Some(target.clone())
        );
        assert!(
            workspace
                .is_task_blocked("notes/source.plumb", &task)
                .unwrap()
                .value
        );
        assert_eq!(
            workspace.task_dependency_graph().unwrap()[&owner],
            [target.clone()]
        );
        assert_eq!(workspace.events_for_task(&target).unwrap().value.len(), 2);
        assert_eq!(
            workspace.directly_blocking_task(&target).unwrap().value,
            [owner.clone()]
        );
        let now = DateTime::parse_from_rfc3339("2026-09-21T12:00:00Z").unwrap();
        let search = workspace
            .search_records("", Some(SearchRecordKind::Task), "", 20, now)
            .unwrap()
            .value;
        assert_eq!(
            search
                .items
                .iter()
                .find(|record| record.path == target.path
                    && record.task_owner == Some(plumb_semantics::TaskOwner::Document))
                .unwrap()
                .effective_priority,
            Some(9)
        );
        let references = workspace
            .reverse_references_for_document("Project Plan.plumb", &HashSet::new())
            .unwrap()
            .value;
        assert_eq!(references.document.len(), 4);
        assert!(references.anchors.is_empty());

        let closed = format!("{target_source}\n`= done 2026-09-21T12:00:00Z\n");
        workspace.open_document("Project Plan.plumb", 1, &closed);
        assert!(
            !workspace
                .is_task_blocked("notes/source.plumb", &task)
                .unwrap()
                .value
        );
        // The anonymous child remains open, but must not match a document reference.
        workspace.open_document("Project Plan.plumb", 2, "`- Anonymous child\n `+ task\n");
        assert!(workspace
            .task_dependencies("notes/source.plumb", &task)
            .unwrap()
            .value
            .is_empty());
        assert!(workspace.events_for_task(&target).unwrap().value.is_empty());
        assert!(matches!(
            workspace
                .resolve_task_target(
                    Path::new("notes/source.plumb"),
                    &TaskReferenceTarget::Document {
                        path: "../Project Plan.plumb".into()
                    }
                )
                .unwrap(),
            TaskTargetResolution::NotDocumentTask { .. }
        ));
    }
}

#[test]
fn document_task_dependency_cycles_include_path_only_nodes() {
    for disk in [false, true] {
        let mut workspace = if disk {
            Workspace::with_sqlite_store(SqliteSemanticStore::open_in_memory().unwrap())
        } else {
            Workspace::new()
        };
        for (path, text) in [
            ("a.plumb", "`+ task\n`= depends b.plumb\n"),
            ("b.plumb", "`+ task\n`= depends a.plumb\n"),
        ] {
            if disk {
                workspace.insert_disk(path, 0, text).unwrap();
            } else {
                workspace.insert(path, 0, text);
            }
        }
        let graph = workspace.task_dependency_graph().unwrap();
        assert_eq!(graph.len(), 2);
        assert_eq!(dependency_cycle_members(&graph).len(), 2);
    }
}

#[test]
fn document_task_reference_invalidation_tracks_owner_and_dependency_changes() {
    let mut workspace = Workspace::new();
    workspace.open_document("target.plumb", 1, "`+ task\n");
    workspace.open_document("source.plumb", 1, "`+ task\n`= depends target.plumb\n");
    workspace.open_document(
        "events.plumb",
        1,
        "`- 2026-09-21T10:00 Work `->{target.plumb}\n `+ event\n",
    );
    let pending = workspace
        .begin_document_revision("target.plumb", 2, "`+ task\n`= done 2026-09-21T12:00:00Z\n")
        .unwrap();
    let impact = workspace
        .install_document_analysis_with_impact(pending.analyze())
        .unwrap();
    assert!(!impact.task_graph_changed);
    let ids = impact.diagnostic_targets.unwrap();
    assert!(workspace.document_may_reference_targets("source.plumb", "target.plumb", &ids));
    assert!(workspace.document_may_reference_targets("events.plumb", "target.plumb", &ids));
    let pending = workspace
        .begin_document_revision("target.plumb", 3, "`+ task\n`= depends source.plumb\n")
        .unwrap();
    assert!(
        workspace
            .install_document_analysis_with_impact(pending.analyze())
            .unwrap()
            .task_graph_changed
    );
    let pending = workspace
        .begin_document_revision("target.plumb", 4, "Body.\n")
        .unwrap();
    assert!(
        workspace
            .install_document_analysis_with_impact(pending.analyze())
            .unwrap()
            .task_graph_changed
    );
}

#[test]
fn document_task_path_rename_updates_dependencies_previous_and_explicit_events() {
    let source = "`+ task\n`= depends target.plumb\n`= prev target.plumb\n\n`- 2026-09-21T10:00 Work\n `+ event\n `= tasks target.plumb\n";
    let mut workspace = Workspace::new();
    workspace.insert("source.plumb", 1, source);
    workspace.insert("target.plumb", 2, "`+ task\n");
    let target = workspace
        .path_rename_target_at("source.plumb", source.find("target.plumb").unwrap())
        .unwrap();
    let edit = workspace
        .rename_document(&target, "archive/Project Plan.plumb")
        .unwrap();
    let change = edit
        .document_changes
        .iter()
        .find(|change| change.path == Path::new("source.plumb"))
        .unwrap();
    assert_eq!(change.expected_revision, 1);
    assert_eq!(change.edits.len(), 3);
    let updated = apply_text_edits(source.into(), change.edits.clone()).unwrap();
    assert_eq!(
        updated,
        source.replace("target.plumb", "archive/Project Plan.plumb")
    );
    assert!(plumb_syntax::parse(&updated).is_valid());
}

#[test]
fn sqlite_document_dependency_join_does_not_match_anonymous_list_tasks() {
    let store = SqliteSemanticStore::open_in_memory().unwrap();
    let mut workspace = Workspace::with_sqlite_store(store.clone());
    workspace
        .insert_disk(
            "target.plumb",
            0,
            "`+ task\n`= done 2026-09-21T12:00:00Z\n\n`- Still open\n `+ task\n",
        )
        .unwrap();
    workspace
        .insert_disk("source.plumb", 0, "`+ task\n`= depends target.plumb\n")
        .unwrap();
    assert!(store.blocked_task_sources(&[]).unwrap().is_empty());
    let references = store.task_dependents(Path::new("target.plumb"), None, &[]).unwrap();
    assert_eq!(references.len(), 1);
    assert!(references[0].target_id.is_none());
    assert_eq!(references[0].source_path, Path::new("source.plumb"));
}

#[test]
fn recursive_owner_workspace_edits_use_current_properties() {
    let source = "`- Current task\n `+ task\n `@ current\n `= created 2026-09-02T09:00:00+08:00\n";
    let mut workspace = Workspace::new();
    workspace.insert("tasks.plumb", 7, source);
    let edit = workspace
        .set_task_status(
            "tasks.plumb",
            source.find("Current").unwrap(),
            TaskStatus::Done,
            "2026-09-02T10:00:00+08:00",
        )
        .unwrap();
    let changed = &edit.document_changes[0];
    let updated = apply_text_edits(source.to_string(), changed.edits.clone()).unwrap();
    assert!(updated.lines().any(|line| line.split_whitespace().eq([
        "`=",
        "done",
        "2026-09-02T10:00:00+08:00"
    ])));
    assert!(plumb_syntax::parse(&updated).is_valid());

    let mut metadata_workspace = Workspace::new();
    metadata_workspace.insert("empty.plumb", 1, "");
    let metadata = metadata_workspace
        .insert_metadata("empty.plumb", 0, "empty", "2026-09-02T10:00:00+08:00")
        .unwrap();
    assert_eq!(
        metadata.document_changes[0].edits[0].new_text,
        "`= title   empty\n`= created 2026-09-02T10:00:00+08:00\n"
    );
}

#[test]
fn sqlite_disk_documents_are_shadowed_by_complete_open_snapshots() {
    let store = SqliteSemanticStore::open_in_memory().unwrap();
    let mut workspace = Workspace::with_sqlite_store(store);
    let target = "`- Target\n\n `+ task\n\n `@ target\n";
    let disk_source = "See `->{target target.plumb#target}.\n";
    assert!(!workspace.insert_disk("target.plumb", 0, target).unwrap());
    assert!(!workspace
        .insert_disk("source.plumb", 0, disk_source)
        .unwrap());
    assert!(workspace.documents().next().is_none());
    assert_eq!(
        workspace
            .reverse_references_for_document("target.plumb", &HashSet::from(["target".to_string()]))
            .unwrap()
            .value
            .anchors["target"]
            .len(),
        1
    );

    workspace.open_document("source.plumb", 1, "No reference.\n");
    assert!(workspace
        .reverse_references_for_document("target.plumb", &HashSet::from(["target".to_string()]))
        .unwrap()
        .value
        .anchors
        .get("target")
        .is_none_or(Vec::is_empty));

    workspace.close_document("source.plumb");
    assert_eq!(
        workspace
            .reverse_references_for_document("target.plumb", &HashSet::from(["target".to_string()]))
            .unwrap()
            .value
            .anchors["target"]
            .len(),
        1
    );
}

#[test]
fn sqlite_warm_insert_skips_document_analysis() {
    let store = SqliteSemanticStore::open_in_memory().unwrap();
    let mut workspace = Workspace::with_sqlite_store(store);
    let source = "`- 2026-08-11T10:00 Cached\n\n `+ event\n";
    assert!(!workspace.insert_disk("event.plumb", 0, source).unwrap());
    assert!(workspace.insert_disk("event.plumb", 0, source).unwrap());
    let paths = workspace.document_paths().unwrap();
    assert_eq!(paths.provenance, QueryProvenance::Persistent);
    assert_eq!(paths.completeness, QueryCompleteness::Complete);
    assert_eq!(paths.value, [PathBuf::from("event.plumb")]);
}

#[test]
fn sqlite_query_failures_are_not_reported_as_empty_or_negative_results() {
    let database = temp_workspace().with_extension("sqlite");
    let store = SqliteSemanticStore::open(&database).unwrap();
    let mut workspace = Workspace::with_sqlite_store(store.clone());
    workspace
        .insert_disk(
            "tasks.plumb",
            0,
            "`- Persisted\n\n `+ task\n\n `@ persisted\n",
        )
        .unwrap();

    store
        .execute_batch_for_test("DROP TABLE documents;")
        .unwrap();

    assert!(matches!(
        workspace.document_paths(),
        Err(WorkspaceQueryError::Store(StoreError::Diesel(_)))
    ));
    assert!(matches!(
        workspace.contains("tasks.plumb"),
        Err(WorkspaceQueryError::Store(StoreError::Diesel(_)))
    ));

    drop(workspace);
    std::fs::remove_file(database).unwrap();
}

#[test]
fn sqlite_task_query_failures_do_not_fall_back_to_reanalysis() {
    let database = temp_workspace().with_extension("sqlite");
    let store = SqliteSemanticStore::open(&database).unwrap();
    let mut workspace = Workspace::with_sqlite_store(store.clone());
    workspace
        .insert_disk(
            "tasks.plumb",
            0,
            "`- Persisted\n\n `+ task\n\n `@ persisted\n",
        )
        .unwrap();

    store.execute_batch_for_test("DROP TABLE tasks;").unwrap();
    let now = DateTime::parse_from_rfc3339("2026-08-27T00:00:00Z").unwrap();

    assert!(matches!(
        workspace.active_task_keys(now),
        Err(WorkspaceQueryError::Store(StoreError::Diesel(_)))
    ));

    drop(workspace);
    std::fs::remove_file(database).unwrap();
}

#[test]
fn sqlite_queries_match_memory_with_and_without_an_open_overlay() {
    let target = "`- Target\n\n `+ task\n\n `@ target\n";
    let disk_source = concat!(
        "`- 2026-08-12T10:00 Later\n\n `+ event\n",
        "`- 2026-08-11T10:00 Earlier\n\n `+ event\n",
        "See `->{target target.plumb#target}.\n",
    );
    let open_source = concat!(
        "`- 2026-08-10T10:00 Open\n\n `+ event\n",
        "See `->{target target.plumb#target}.\n",
        "See `->{target target.plumb#target}.\n",
    );
    let ids = HashSet::from(["target".to_string()]);
    let start = DateTime::parse_from_rfc3339("2026-08-01T00:00:00+00:00").unwrap();
    let end = DateTime::parse_from_rfc3339("2026-09-01T00:00:00+00:00").unwrap();

    let mut memory = Workspace::new();
    memory.insert("target.plumb", 0, target);
    memory.insert("source.plumb", 0, disk_source);
    let store = SqliteSemanticStore::open_in_memory().unwrap();
    let mut sqlite = Workspace::with_sqlite_store(store);
    sqlite.insert_disk("target.plumb", 0, target).unwrap();
    sqlite.insert_disk("source.plumb", 0, disk_source).unwrap();

    let sqlite_references = sqlite
        .reverse_references_for_document("target.plumb", &ids)
        .unwrap();
    assert_eq!(sqlite_references.provenance, QueryProvenance::Persistent);
    assert_eq!(
        sqlite_references.value,
        memory
            .reverse_references_for_document("target.plumb", &ids)
            .unwrap()
            .value
    );
    assert_eq!(
        sqlite.events_overlapping(start, end).unwrap().value,
        memory.events_overlapping(start, end).unwrap().value
    );

    memory.insert("source.plumb", 1, open_source);
    sqlite.open_document("source.plumb", 1, open_source);
    let sqlite_references = sqlite
        .reverse_references_for_document("target.plumb", &ids)
        .unwrap();
    assert_eq!(
        sqlite_references.provenance,
        QueryProvenance::PersistentWithOverlay
    );
    assert_eq!(
        sqlite_references.value,
        memory
            .reverse_references_for_document("target.plumb", &ids)
            .unwrap()
            .value
    );
    assert_eq!(
        sqlite.events_overlapping(start, end).unwrap().value,
        memory.events_overlapping(start, end).unwrap().value
    );
}

#[test]
fn sqlite_event_task_relations_match_memory_and_obey_document_overlays() {
    let target_source = "`- Target\n\n `+ task\n\n `@ target\n";
    let event_source = "`- 2026-08-28T10:00 Linked `->{Target tasks.plumb#target}\n\n `+ event\n";
    let target = TaskRef {
        path: PathBuf::from("tasks.plumb"),
        id: Some("target".to_string()),
    };

    let mut memory = Workspace::new();
    memory.insert("tasks.plumb", 0, target_source);
    memory.insert("events.plumb", 0, event_source);
    let store = SqliteSemanticStore::open_in_memory().unwrap();
    let mut sqlite = Workspace::with_sqlite_store(store);
    sqlite.insert_disk("tasks.plumb", 0, target_source).unwrap();
    sqlite.insert_disk("events.plumb", 0, event_source).unwrap();

    assert_eq!(
        sqlite.events_for_task(&target).unwrap().value,
        memory.events_for_task(&target).unwrap().value
    );
    let event = sqlite
        .events_page_after(None, 1)
        .unwrap()
        .value
        .pop()
        .unwrap();
    assert_eq!(
        sqlite
            .event_task_references(&event.path, &event.event)
            .unwrap()
            .value
            .len(),
        1
    );
    for workspace in [&memory, &sqlite] {
        assert_eq!(
            workspace
                .references_to("tasks.plumb", "target")
                .unwrap()
                .value
                .len(),
            1
        );
        assert_eq!(
            workspace
                .references_to_document("tasks.plumb")
                .unwrap()
                .value
                .len(),
            1
        );
        let reverse = workspace
            .reverse_references_for_document("tasks.plumb", &HashSet::from(["target".to_string()]))
            .unwrap()
            .value;
        assert_eq!(reverse.document.len(), 1);
        assert_eq!(reverse.anchors["target"].len(), 1);
    }

    let rename_target = memory
        .anchor_rename_target_at("tasks.plumb", target_source.rfind("target").unwrap())
        .unwrap();
    let rename = memory.rename_anchor(&rename_target, "renamed").unwrap();
    assert_eq!(rename.document_changes.len(), 2);
    assert_eq!(
        rename
            .document_changes
            .iter()
            .find(|document| document.path == Path::new("events.plumb"))
            .unwrap()
            .edits
            .len(),
        1
    );

    sqlite.open_document("events.plumb", 1, event_source);
    let overlay_references = sqlite.references_to("tasks.plumb", "target").unwrap();
    assert_eq!(
        overlay_references.provenance,
        QueryProvenance::PersistentWithOverlay
    );
    assert_eq!(overlay_references.value.len(), 1);

    memory.insert("events.plumb", 1, "No events.\n");
    sqlite.open_document("events.plumb", 2, "No events.\n");
    assert_eq!(
        sqlite.events_for_task(&target).unwrap().value,
        memory.events_for_task(&target).unwrap().value
    );
    assert!(sqlite.events_for_task(&target).unwrap().value.is_empty());

    sqlite.close_document("events.plumb");
    sqlite.open_document(
        "tasks.plumb",
        1,
        "`- Replacement\n\n `+ task\n\n `@ replacement\n",
    );
    assert!(sqlite.events_for_task(&target).unwrap().value.is_empty());
}

#[test]
fn sqlite_active_task_keys_match_memory_and_replace_open_documents() {
    let now = DateTime::parse_from_rfc3339("2026-08-11T10:00:00+00:00").unwrap();
    let disk = concat!(
        "`- Ready\n\n `+ task\n\n `@ ready\n",
        "`- Waiting\n\n `+ task\n\n `@ waiting\n\n `= wait 2026-08-12T10:00:00Z\n",
        "`- Done\n\n `+ task\n\n `@ done\n\n `= done 2026-08-10T10:00:00Z\n",
    );
    let open = "`- Open replacement\n\n `+ task\n\n `@ replacement\n";

    let mut memory = Workspace::new();
    memory.insert("tasks.plumb", 0, disk);
    let store = SqliteSemanticStore::open_in_memory().unwrap();
    let mut sqlite = Workspace::with_sqlite_store(store);
    sqlite.insert_disk("tasks.plumb", 0, disk).unwrap();
    assert_eq!(
        sqlite.active_task_keys(now).unwrap().value,
        memory.active_task_keys(now).unwrap().value
    );

    memory.insert("tasks.plumb", 1, open);
    sqlite.open_document("tasks.plumb", 1, open);
    assert_eq!(
        sqlite.active_task_keys(now).unwrap().value,
        memory.active_task_keys(now).unwrap().value
    );
    assert_eq!(
        sqlite.active_task_keys(now).unwrap().value,
        [WorkspaceTaskKey {
            path: PathBuf::from("tasks.plumb"),
            start: 3,
        }]
    );
}

#[test]
fn sqlite_state_keys_recompute_disk_sources_against_open_targets() {
    let now = DateTime::parse_from_rfc3339("2026-08-11T10:00:00+00:00").unwrap();
    let source = "`- Source\n\n `+ task\n\n `@ source\n\n `= depends target.plumb#target\n";
    let closed_target = "`- Target\n\n `+ task\n\n `@ target\n\n `= done 2026-08-10T10:00:00Z\n";
    let open_target = "`- Target\n\n `+ task\n\n `@ target\n";
    let store = SqliteSemanticStore::open_in_memory().unwrap();
    let mut workspace = Workspace::with_sqlite_store(store);
    workspace.insert_disk("source.plumb", 0, source).unwrap();
    workspace
        .insert_disk("target.plumb", 0, closed_target)
        .unwrap();
    workspace.open_document("target.plumb", 1, open_target);

    let blocked = HashSet::from([TaskWorkflowState::Blocked]);
    assert_eq!(
        workspace.task_keys_for_states(&blocked, now).unwrap().value,
        [WorkspaceTaskKey {
            path: PathBuf::from("source.plumb"),
            start: 3,
        }]
    );
}

fn temp_workspace() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    std::env::temp_dir().join(format!(
        "plumb-workspace-scan-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ))
}

#[test]
fn applies_one_guarded_document_edit_with_revision_validation() {
    let edit = WorkspaceEdit {
        document_changes: vec![DocumentEdit {
            path: PathBuf::from("note.plumb"),
            expected_revision: 7,
            edits: vec![TextEdit {
                range: 0..4,
                new_text: "Task".to_string(),
            }],
        }],
        resource_operations: Vec::new(),
        generated_task: None,
        retained_task: None,
    };
    assert_eq!(
        apply_document_edit("Note\n".to_string(), "note.plumb", 7, edit.clone()),
        Ok("Task\n".to_string())
    );
    assert_eq!(
        apply_document_edit("Note\n".to_string(), "note.plumb", 8, edit.clone()),
        Err(ApplyDocumentEditError::RevisionMismatch)
    );
    assert_eq!(
        apply_document_edit("Note\n".to_string(), "other.plumb", 7, edit),
        Err(ApplyDocumentEditError::DocumentNotEdited)
    );
}

#[test]
fn discovers_the_nearest_plumb_workspace_marker() {
    let root = temp_workspace();
    let nested = root.join("notes/private/deep");
    std::fs::create_dir_all(root.join(".plumb")).unwrap();
    std::fs::create_dir_all(root.join("notes/private/.plumb")).unwrap();
    std::fs::create_dir_all(&nested).unwrap();

    assert_eq!(
        discover_workspace_root(&nested),
        normalize(&root.join("notes/private"))
    );

    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn resolves_relative_explicit_workspace_roots_from_the_current_directory() {
    let root = temp_workspace();
    std::fs::create_dir_all(&root).unwrap();

    assert_eq!(
        resolve_workspace_root_from(Some(Path::new(".")), &root),
        normalize(&root)
    );
    assert_eq!(
        resolve_workspace_root_from(Some(Path::new("notes")), &root),
        normalize(&root.join("notes"))
    );

    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn scans_dot_directories_and_applies_only_workspace_ignore_files() {
    let parent = temp_workspace();
    let root = parent.join("workspace");
    std::fs::create_dir_all(root.join(".plumb")).unwrap();
    std::fs::create_dir_all(root.join(".hidden")).unwrap();
    std::fs::create_dir_all(root.join("private")).unwrap();
    std::fs::write(parent.join(".ignore"), "workspace/\n").unwrap();
    std::fs::write(root.join(".ignore"), "private/\n").unwrap();
    std::fs::write(root.join("visible.plumb"), "Visible\n").unwrap();
    std::fs::write(root.join(".hidden/note.plumb"), "Hidden\n").unwrap();
    std::fs::write(root.join("private/note.plumb"), "Private\n").unwrap();

    let scan = scan_workspace_files(&root);
    assert!(scan.is_complete(), "{:?}", scan.errors);
    assert_eq!(
        scan.files,
        vec![
            normalize(&root.join(".hidden/note.plumb")),
            normalize(&root.join("visible.plumb")),
        ]
    );

    std::fs::remove_dir_all(parent).unwrap();
}

/// Apply the edits of a single-document proposal.
fn apply_single_edit(source: &str, operation: &WorkspaceEdit) -> String {
    assert_eq!(operation.document_changes.len(), 1);
    apply_text_edits(source.to_string(), operation.document_changes[0].edits.clone()).unwrap()
}

#[test]
fn resolves_same_and_cross_file_explicit_anchors() {
    let mut workspace = Workspace::new();
    workspace.insert("notes/a note.plumb", 1, "`# Local\n  `@ local\n");
    workspace.insert("notes/a%20note.plumb", 1, "`# Literal\n  `@ literal\n");
    workspace.insert(
        "notes/b.plumb",
        1,
        "See `->{local {a note.plumb#local}}. See `->{literal a%20note.plumb#literal}.\n",
    );
    let links = workspace
        .get("notes/b.plumb")
        .unwrap()
        .current
        .as_ref()
        .unwrap()
        .output
        .links();
    for (index, expected_path, expected_id) in [
        (0, "notes/a note.plumb", "local"),
        (1, "notes/a%20note.plumb", "literal"),
    ] {
        let link = links.get(index).unwrap();
        assert!(matches!(
            workspace.resolve_link("notes/b.plumb", &link).unwrap().value,
            ResolvedTarget::Anchor { ref path, ref id, .. }
                if path == Path::new(expected_path) && id == expected_id
        ));
    }
}

#[test]
fn headings_without_ids_do_not_resolve() {
    let mut workspace = Workspace::new();
    workspace.insert("a.plumb", 1, "`# No anchor\n\nSee `->{x #No-anchor}.\n");
    let entry = workspace.get("a.plumb").unwrap();
    let link = &entry
        .current
        .as_ref()
        .unwrap()
        .output
        .links()
        .get(0)
        .unwrap();
    assert!(matches!(
        workspace.resolve_link("a.plumb", link).unwrap().value,
        ResolvedTarget::UnresolvedAnchor { .. }
    ));
}

#[test]
fn invalid_revision_publishes_only_its_current_valid_regions() {
    let mut workspace = Workspace::new();
    workspace.insert("a.plumb", 1, "`# Valid\n  `@ ok\n");
    let valid = workspace.get("a.plumb").unwrap();
    assert!(Arc::ptr_eq(
        valid.current.as_ref().unwrap(),
        valid.last_valid.as_ref().unwrap()
    ));
    workspace.insert("a.plumb", 2, "`broken{\n");
    let entry = workspace.get("a.plumb").unwrap();
    assert!(entry.current.is_some());
    assert_eq!(entry.current.as_ref().unwrap().output.anchors().len(), 0);
    assert_eq!(entry.last_valid.as_ref().unwrap().revision, entry.revision);
    assert!(workspace.anchor_at("a.plumb", 0).is_none());
}

#[test]
fn installs_only_the_current_parsed_revision_analysis() {
    let mut workspace = Workspace::new();
    workspace.insert("a.plumb", 1, "`# Initial\n `@ initial\n");
    let stale = workspace
        .begin_document_revision("a.plumb", 2, "`# Stale\n `@ stale\n")
        .unwrap()
        .analyze();
    assert_eq!(
        workspace.document_paths().unwrap().completeness,
        QueryCompleteness::Partial
    );
    let current = workspace
        .begin_document_revision("a.plumb", 3, "`# Current\n `@ current\n")
        .unwrap()
        .analyze();
    assert!(!workspace.install_document_analysis(stale));
    assert!(workspace.install_document_analysis(current));
    assert_eq!(
        workspace.document_paths().unwrap().completeness,
        QueryCompleteness::Complete
    );
    assert_eq!(
        workspace
            .get("a.plumb")
            .unwrap()
            .current
            .as_ref()
            .unwrap()
            .revision,
        3
    );

    let same_version_old = workspace
        .begin_document_revision("a.plumb", 4, "`# Old bytes\n `@ old\n")
        .unwrap()
        .analyze();
    let same_version_new = workspace
        .begin_document_revision("a.plumb", 4, "`# New bytes\n `@ new\n")
        .unwrap()
        .analyze();
    assert!(!workspace.install_document_analysis(same_version_old));
    assert!(workspace.install_document_analysis(same_version_new));

    let closed = workspace
        .begin_document_revision("a.plumb", 5, "`# Closed\n `@ closed\n")
        .unwrap()
        .analyze();
    workspace.remove("a.plumb");
    assert!(!workspace.install_document_analysis(closed));
}

#[test]
fn semantic_install_classifies_local_exported_and_invalid_transitions() {
    let mut workspace = Workspace::new();
    workspace.insert("note.plumb", 1, "`# Alpha\n\nBody.\n");

    let local = workspace
        .begin_document_revision("note.plumb", 2, "`# Bravo\n\nChanged body.\n")
        .unwrap()
        .analyze();
    assert_eq!(
        workspace.install_document_analysis_with_change(local),
        Some(ExportedSemanticChange::Unchanged)
    );

    let _superseded = workspace
        .begin_document_revision("note.plumb", 3, "`# Gamma\n\nPending body.\n")
        .unwrap();
    let latest = workspace
        .begin_document_revision("note.plumb", 4, "`# Delta\n\nLatest body.\n")
        .unwrap()
        .analyze();
    assert_eq!(
        workspace.install_document_analysis_with_change(latest),
        Some(ExportedSemanticChange::Unchanged),
        "a newer valid pending revision compares with the still-authoritative exported summary"
    );

    let exported_source = "`# Bravo\n `@ exported\n\nChanged body.\n";
    let exported = workspace
        .begin_document_revision("note.plumb", 5, exported_source)
        .unwrap()
        .analyze();
    assert_eq!(
        workspace.install_document_analysis_with_change(exported),
        Some(ExportedSemanticChange::Changed)
    );

    let regional = workspace
        .begin_document_revision("note.plumb", 6, format!("{exported_source}`broken{{\n"))
        .unwrap()
        .analyze();
    assert_eq!(
        workspace.install_document_analysis_with_change(regional),
        Some(ExportedSemanticChange::Unchanged)
    );
    let recovered = workspace
        .begin_document_revision("note.plumb", 7, exported_source)
        .unwrap()
        .analyze();
    assert_eq!(
        workspace.install_document_analysis_with_change(recovered),
        Some(ExportedSemanticChange::Unchanged),
        "repairing unrelated syntax does not change valid exported facts"
    );
    assert!(
        workspace
            .get("note.plumb")
            .unwrap()
            .current
            .as_ref()
            .unwrap()
            .output
            .reused_semantic_node_count()
            > 0,
        "recovery should reuse the previous regional semantic baseline"
    );
}

#[test]
fn document_revisions_preserve_fresh_parse_results_across_structural_edits() {
    let old = "`note First\n\n`note Second\n\n`note Third\n";
    let changed = "`note First\n\n `note Second {open\n\n`note Third\n";
    let mut workspace = Workspace::new();
    workspace.begin_document_revision("note.plumb", 1, old);
    workspace.begin_document_revision("note.plumb", 2, changed);

    let current = workspace.get("note.plumb").unwrap();
    assert_eq!(
        current.parsed.green().materialize(),
        plumb_syntax::parse(changed)
    );
}

#[test]
fn document_revision_analysis_matches_fresh_semantics_after_local_edit() {
    let old = "`= date 2026-09-05\n`= timezone +08:00\n\n`- 09:00 First\n `+ event\n\n`- 10:00 Middle\n `+ event\n\n`- 11:00 Last\n `+ event\n";
    let changed = old.replace("Middle", "Changed middle");
    let mut workspace = Workspace::new();
    workspace.insert("events.plumb", 1, old);
    let pending = workspace
        .begin_document_revision("events.plumb", 2, changed.clone())
        .unwrap();
    assert!(workspace.install_document_analysis(pending.analyze()));

    let fresh = plumb_syntax::parse(&changed);
    let fresh = plumb_semantics::analyze_document(fresh.valid_syntax().unwrap());
    let current = workspace
        .get("events.plumb")
        .unwrap()
        .current
        .as_ref()
        .unwrap();
    assert_eq!(current.output.as_ref(), &fresh);
    assert_eq!(current.output.reused_semantic_node_count(), 4);

    let next = changed.replace("Last", "Changed last");
    let pending = workspace
        .begin_document_revision("events.plumb", 3, next.clone())
        .unwrap();
    assert!(workspace.install_document_analysis(pending.analyze()));
    let fresh = plumb_syntax::parse(next);
    let fresh = plumb_semantics::analyze_document(fresh.valid_syntax().unwrap());
    let current = workspace
        .get("events.plumb")
        .unwrap()
        .current
        .as_ref()
        .unwrap();
    assert_eq!(current.output.as_ref(), &fresh);
    assert_eq!(current.output.reused_semantic_node_count(), 4);
}

#[test]
fn green_revision_common_path_preserves_incremental_semantics() {
    let old = "`= timezone +08:00\n\n`- 2026-09-05T09:00:00+08:00 Event\n `+ event\n";
    let start = old.find("Event").unwrap();
    let mut changed = old.to_string();
    changed.insert_str(start, "Changed ");
    let mut workspace = Workspace::new();
    workspace.insert("events.plumb", 1, old);

    let pending = workspace
        .begin_document_revision_with_change(
            "events.plumb",
            2,
            changed.clone(),
            Some(plumb_syntax::SourceChange {
                old_range: start..start,
                new_range: start..start + "Changed ".len(),
            }),
        )
        .unwrap();
    let prepared = pending.analyze();
    assert!(workspace.install_document_analysis(prepared));
    let current = workspace.get("events.plumb").unwrap();
    assert_eq!(current.parsed.source(), changed);
    assert_eq!(
        current
            .current
            .as_ref()
            .unwrap()
            .output
            .events()
            .events
            .len(),
        1
    );
}

#[test]
fn invalid_green_revision_exposes_diagnostics() {
    let mut workspace = Workspace::new();
    assert!(workspace
        .begin_document_revision("invalid.plumb", 1, "`broken{\n")
        .is_some());
    let entry = workspace.get("invalid.plumb").unwrap();
    assert!(!entry.parsed.diagnostics().is_empty());
}

#[test]
fn green_revision_supports_structural_edits_without_an_absolute_tree() {
    let source = "`= date 2026-09-05\n`= timezone +08:00\n\n`- Task\n `+ task\n `@ task\n\n`- 09:00 Event\n `+ event\n\n`- Ordinary\n`- 10:00 Shorthand\n";
    let mut workspace = Workspace::new();
    let pending = workspace
        .begin_document_revision("work.plumb", 1, source)
        .unwrap();
    let prepared = pending.analyze();
    assert!(workspace.install_document_analysis(prepared));

    let entry = workspace.get("work.plumb").unwrap();
    let output = entry.current.as_ref().unwrap().output.clone();
    let task = output.tasks().tasks.get(0).unwrap().clone();
    let event = output.events().events.get(0).unwrap().clone();

    workspace
        .add_task_created("work.plumb", task.range.start, "2026-09-05T08:00:00+08:00")
        .unwrap();
    workspace
        .set_task_status(
            "work.plumb",
            task.range.start,
            TaskStatus::Done,
            "2026-09-05T09:00:00+08:00",
        )
        .unwrap();
    workspace
        .update_task_patch(
            "work.plumb",
            task.range.clone(),
            &TaskAuthoringPatch {
                title: Some("Updated task".to_string()),
                ..TaskAuthoringPatch::default()
            },
            "2026-09-05T09:00:00+08:00",
        )
        .unwrap();
    workspace
        .update_event(
            "work.plumb",
            event.range.clone(),
            &EventInput {
                title: "Updated event".to_string(),
                at: Some("2026-09-05T10:00:00+08:00".to_string()),
                start: None,
                end: None,
                tasks: Vec::new(),
            },
        )
        .unwrap();
    workspace.delete_event("work.plumb", event.range).unwrap();
    workspace
        .create_event(
            "work.plumb",
            &EventInput {
                title: "Created event".to_string(),
                at: Some("2026-09-05T11:00:00+08:00".to_string()),
                start: None,
                end: None,
                tasks: Vec::new(),
            },
        )
        .unwrap();
    workspace
        .create_task(
            "work.plumb",
            &TaskAuthoringInput {
                title: "Created task".to_string(),
                ..TaskAuthoringInput::default()
            },
            &TaskPlacement::default(),
            "2026-09-05T11:00:00+08:00",
        )
        .unwrap();
    workspace
        .align_block_arguments("work.plumb", source.find("date").unwrap())
        .unwrap();
    workspace
        .add_explicit_id("work.plumb", source.find("Event").unwrap())
        .unwrap();
    workspace
        .convert_item_to_task(
            "work.plumb",
            source.find("Ordinary").unwrap(),
            "2026-09-05T11:00:00+08:00",
        )
        .unwrap();
    workspace
        .create_task(
            "work.plumb",
            &TaskAuthoringInput {
                title: "Nested task".to_string(),
                ..TaskAuthoringInput::default()
            },
            &TaskPlacement {
                parent: Some(task.range.clone()),
                after: None,
            },
            "2026-09-05T11:00:00+08:00",
        )
        .unwrap();
    workspace
        .move_task("work.plumb", task.range.clone(), &TaskPlacement::default())
        .unwrap();
    let now = DateTime::parse_from_rfc3339("2026-09-05T08:00:00+08:00").unwrap();
    let shorthand = source.find("Shorthand").unwrap();
    workspace
        .convert_event_shorthand("work.plumb", shorthand, now)
        .unwrap();
    workspace
        .convert_event_shorthands("work.plumb", shorthand..source.len(), now)
        .unwrap();
    workspace
        .document_metadata_target_at("work.plumb", source.find("date").unwrap())
        .unwrap();

    assert_eq!(workspace.get("work.plumb").unwrap().parsed.source(), source);

    workspace.insert("metadata.plumb", 1, "Old body\n");
    let pending = workspace
        .begin_document_revision("metadata.plumb", 2, "Body\n")
        .unwrap();
    assert!(workspace.install_document_analysis(pending.analyze()));
    workspace
        .insert_metadata("metadata.plumb", 0, "Document", "2026-09-05T11:00:00+08:00")
        .unwrap();
    assert_eq!(
        workspace.get("metadata.plumb").unwrap().parsed.source(),
        "Body\n"
    );

    let old = "`- Old recurring\n `+ task\n `= due 2026-09-05T12:00:00+08:00\n `= recur P1D\n";
    let source = old.replace("Old recurring", "Recurring");
    workspace.insert("recurring.plumb", 1, old);
    let pending = workspace
        .begin_document_revision("recurring.plumb", 2, source.clone())
        .unwrap();
    assert!(workspace.install_document_analysis(pending.analyze()));
    workspace
        .set_task_status(
            "recurring.plumb",
            0,
            TaskStatus::Done,
            "2026-09-05T13:00:00+08:00",
        )
        .unwrap();
    assert_eq!(
        workspace.get("recurring.plumb").unwrap().parsed.source(),
        source
    );
}

#[test]
fn pending_and_invalid_open_revisions_do_not_fall_back_to_disk_semantics() {
    let store = SqliteSemanticStore::open_in_memory().unwrap();
    let mut workspace = Workspace::with_sqlite_store(store);
    workspace
        .insert_disk("a.plumb", 1, "`# Disk\n `@ disk\n")
        .unwrap();
    let pending = workspace
        .begin_document_revision("a.plumb", 2, "`# Pending\n `@ pending\n")
        .unwrap();
    assert!(workspace
        .anchors_named(Path::new("a.plumb"), "disk")
        .unwrap()
        .is_empty());
    assert!(workspace.install_document_analysis(pending.analyze()));
    assert_eq!(
        workspace
            .anchors_named(Path::new("a.plumb"), "pending")
            .unwrap()
            .len(),
        1
    );

    let regional = workspace
        .begin_document_revision("a.plumb", 3, "`broken{\n")
        .unwrap();
    assert_eq!(
        workspace.document_paths().unwrap().completeness,
        QueryCompleteness::Partial
    );
    assert!(workspace.install_document_analysis(regional.analyze()));
    assert_eq!(
        workspace.document_paths().unwrap().completeness,
        QueryCompleteness::Complete
    );
    assert!(workspace
        .anchors_named(Path::new("a.plumb"), "disk")
        .unwrap()
        .is_empty());
}

#[test]
fn completes_current_pending_analysis_for_valid_and_invalid_source() {
    let mut workspace = Workspace::new();
    workspace
        .begin_document_revision("pending.plumb", 2, "`# Current\n `@ current\n")
        .unwrap();
    workspace.begin_document_revision("invalid.plumb", 1, "`broken{\n");

    assert!(workspace.document_analysis_pending("pending.plumb"));
    assert!(workspace.document_analysis_pending("invalid.plumb"));
    assert!(workspace.complete_pending_document_analysis("invalid.plumb"));
    assert!(!workspace.document_analysis_pending("invalid.plumb"));
    assert!(workspace.complete_pending_document_analysis("pending.plumb"));
    assert!(!workspace.document_analysis_pending("pending.plumb"));
    assert!(!workspace.complete_pending_document_analysis("pending.plumb"));
    assert_eq!(
        workspace
            .anchors_named(Path::new("pending.plumb"), "current")
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn rebinds_identical_source_without_rebuilding_document_outputs() {
    let source = "`- 2026-08-11T09:00:00+08:00 Meeting\n\n `+ event\n";
    let mut workspace = Workspace::new();
    workspace.insert("event.plumb", 7, source);
    let entry = workspace.get("event.plumb").unwrap();
    let parsed = Arc::clone(&entry.parsed);
    let green = Arc::clone(entry.parsed.green());
    let output = Arc::clone(&entry.current.as_ref().unwrap().output);

    assert!(workspace.rebind_revision_if_source("event.plumb", 0, source));
    let entry = workspace.get("event.plumb").unwrap();
    assert_eq!(entry.revision, 0);
    assert_eq!(entry.current.as_ref().unwrap().revision, 0);
    assert_eq!(entry.last_valid.as_ref().unwrap().revision, 0);
    assert!(Arc::ptr_eq(&entry.parsed, &parsed));
    assert!(Arc::ptr_eq(
        &entry.current.as_ref().unwrap().output,
        &output
    ));
    assert!(Arc::ptr_eq(entry.parsed.green(), &green));
    assert!(!workspace.rebind_revision_if_source("event.plumb", 1, "changed\n"));
}

#[test]
fn cloned_workspaces_share_immutable_document_payloads() {
    let mut workspace = Workspace::new();
    workspace.insert("note.plumb", 1, "`# Note\n");
    let cloned = workspace.clone();
    let original = workspace.get("note.plumb").unwrap();
    let clone = cloned.get("note.plumb").unwrap();

    assert!(Arc::ptr_eq(&original.parsed, &clone.parsed));
    assert!(Arc::ptr_eq(
        &original.current.as_ref().unwrap().output,
        &clone.current.as_ref().unwrap().output
    ));

    workspace.insert("note.plumb", 2, "`# Changed\n");
    let changed = workspace.get("note.plumb").unwrap();
    assert!(!Arc::ptr_eq(&changed.parsed, &clone.parsed));
    assert!(!Arc::ptr_eq(
        &changed.current.as_ref().unwrap().output,
        &clone.current.as_ref().unwrap().output
    ));
}

#[test]
fn materializes_only_the_matching_persistent_generation() {
    let store = SqliteSemanticStore::open_in_memory().unwrap();
    let mut workspace = Workspace::with_sqlite_store(store);
    let source = "`# Stored\n";
    workspace.insert_disk("note.plumb", 7, source).unwrap();

    let entry = workspace
        .document_from_source("note.plumb", source)
        .unwrap()
        .unwrap();
    assert_eq!(entry.revision, 7);
    assert_eq!(entry.parsed.source(), source);
    assert!(entry.current.is_some());
    assert!(workspace
        .document_from_source("note.plumb", "`# Changed\n")
        .unwrap()
        .is_none());
}

#[test]
fn rebinding_invalid_source_preserves_current_regional_provenance() {
    let mut workspace = Workspace::new();
    workspace.insert("note.plumb", 1, "Valid\n");
    let invalid = "`broken{\n";
    workspace.insert("note.plumb", 2, invalid);

    assert!(workspace.rebind_revision_if_source("note.plumb", 0, invalid));
    let entry = workspace.get("note.plumb").unwrap();
    assert_eq!(entry.revision, 0);
    assert!(entry.current.is_some());
    assert_eq!(entry.current.as_ref().unwrap().output.anchors().len(), 0);
    assert_eq!(entry.last_valid.as_ref().unwrap().revision, entry.revision);
}

#[test]
fn returns_reverse_references() {
    let mut workspace = Workspace::new();
    workspace.insert("a.plumb", 1, "`# Target\n  `@ target\n");
    workspace.insert("b.plumb", 1, "`->{x a.plumb#target}\n");
    workspace.insert("missing.plumb", 1, "`->{x a.plumb#missing}\n");
    workspace.insert(
        "task.plumb",
        1,
        "`- Task\n\n `+ task\n\n `= depends a.plumb#missing\n",
    );
    workspace.insert("document.plumb", 1, "`->{a a.plumb}\n");
    workspace.insert(
        "a-local.plumb",
        1,
        "`# Local\n\n `@ local\n\n`->{x #local}\n",
    );
    assert_eq!(
        workspace
            .references_to("a.plumb", "target")
            .unwrap()
            .value
            .len(),
        1
    );
    let document_references = workspace.references_to_document("a.plumb").unwrap().value;
    assert_eq!(document_references.len(), 4);
    assert_eq!(
        document_references
            .iter()
            .map(|(path, _)| path.to_path_buf())
            .collect::<Vec<_>>(),
        vec![
            PathBuf::from("b.plumb"),
            PathBuf::from("document.plumb"),
            PathBuf::from("missing.plumb"),
            PathBuf::from("task.plumb"),
        ]
    );
    assert_eq!(
        workspace
            .references_to_document("a-local.plumb")
            .unwrap()
            .value
            .len(),
        1
    );
    let batched = workspace
        .reverse_references_for_document("a.plumb", &HashSet::from(["target".to_string()]))
        .unwrap()
        .value;
    assert_eq!(batched.document.len(), document_references.len());
    assert_eq!(batched.anchors["target"].len(), 1);
    assert_eq!(
        batched
            .document
            .iter()
            .map(|reference| reference.source_path.clone())
            .collect::<Vec<_>>(),
        document_references
            .iter()
            .map(|(path, _)| path.to_path_buf())
            .collect::<Vec<_>>()
    );
    assert_eq!(
        workspace
            .referenced_documents_from("missing.plumb")
            .unwrap()
            .value,
        vec![PathBuf::from("a.plumb")]
    );
    assert_eq!(
        workspace
            .referenced_documents_from("task.plumb")
            .unwrap()
            .value,
        vec![PathBuf::from("a.plumb")]
    );
}

#[test]
fn batches_document_and_multiple_anchor_reverse_references() {
    let mut workspace = Workspace::new();
    workspace.insert("target.plumb", 1, "`# One\n  `@ one\n\n`# Two\n  `@ two\n");
    workspace.insert(
        "source.plumb",
        1,
        "`->{one target.plumb#one} and `->{two target.plumb#two}\n",
    );

    let references = workspace
        .reverse_references_for_document(
            "target.plumb",
            &HashSet::from(["one".to_string(), "two".to_string()]),
        )
        .unwrap()
        .value;
    assert_eq!(references.document.len(), 2);
    assert_eq!(references.anchors["one"].len(), 1);
    assert_eq!(references.anchors["two"].len(), 1);
    assert!(references
        .document
        .iter()
        .all(|reference| reference.source_path == Path::new("source.plumb")));
}

#[test]
fn resolves_document_and_anchor_targets_from_declarations_and_reference_components() {
    let target_source = "`= title Target\n\n`# Section\n\n `@ section\n";
    let reference_source = "See `->{named target.plumb#section} and `->\"target.plumb#section\".\n\n`- Review\n\n `+ task\n\n `= prev target.plumb#section\n `= depends target.plumb#section\n";
    let mut workspace = Workspace::new();
    workspace.insert("target.plumb", 1, target_source);
    workspace.insert("reference.plumb", 1, reference_source);

    assert!(matches!(
        workspace.target_at("target.plumb", 0).unwrap().value,
        Some(ResolvedTarget::Document { path }) if path == Path::new("target.plumb")
    ));
    assert!(workspace
        .target_at("target.plumb", target_source.find("Target").unwrap())
        .unwrap()
        .value
        .is_none());
    assert!(matches!(
        workspace
            .target_at("target.plumb", target_source.find("section").unwrap())
            .unwrap()
            .value,
        Some(ResolvedTarget::Anchor { path, id, .. })
            if path == Path::new("target.plumb") && id == "section"
    ));

    for path_offset in reference_source
        .match_indices("target.plumb")
        .map(|(offset, _)| offset)
    {
        assert!(matches!(
            workspace.target_at("reference.plumb", path_offset).unwrap().value,
            Some(ResolvedTarget::Document { path })
                if path == Path::new("target.plumb")
        ));
    }
    for fragment_offset in reference_source
        .match_indices("#section")
        .map(|(offset, _)| offset + 1)
    {
        assert!(matches!(
            workspace
                .target_at("reference.plumb", fragment_offset)
                .unwrap()
                .value,
            Some(ResolvedTarget::Anchor { path, id, .. })
                if path == Path::new("target.plumb") && id == "section"
        ));
    }
    let separator_offset = reference_source.find("#section").unwrap();
    assert!(matches!(
        workspace
            .target_at("reference.plumb", separator_offset)
            .unwrap()
            .value,
        Some(ResolvedTarget::Anchor { id, .. }) if id == "section"
    ));
    assert!(matches!(
        workspace
            .target_at("reference.plumb", reference_source.find("named").unwrap())
            .unwrap()
            .value,
        Some(ResolvedTarget::Anchor { id, .. }) if id == "section"
    ));

    let lonely_source = "`= title\n\n Lonely\n";
    workspace.insert("lonely.plumb", 1, lonely_source);
    assert!(matches!(
        workspace.target_at("lonely.plumb", 0).unwrap().value,
        Some(ResolvedTarget::Document { path }) if path == Path::new("lonely.plumb")
    ));
    assert!(workspace
        .references_to_document("lonely.plumb")
        .unwrap()
        .value
        .is_empty());

    workspace.insert("target.plumb", 2, "`broken{\n");
    assert!(workspace
        .target_at("target.plumb", 1)
        .unwrap()
        .value
        .is_none());
}

#[test]
fn document_metadata_targets_only_top_level_entry_subtrees_and_offset_zero() {
    let source = "`= title Document\n\n`note Body\n\n `= nested ordinary property\n\n`= tags\n\n `- plumb\n `- notes\n";
    let mut workspace = Workspace::new();
    workspace.insert("metadata.plumb", 1, source);
    let parsed = plumb_syntax::parse(source);
    let first = parsed.syntax.blocks[0].range().clone();
    let second = parsed.syntax.blocks[2].range().clone();

    assert_eq!(
        workspace
            .document_metadata_target_at("metadata.plumb", 0)
            .unwrap()
            .range,
        first
    );
    assert_eq!(
        workspace
            .document_metadata_target_at("metadata.plumb", source.find("plumb").unwrap())
            .unwrap()
            .range,
        second
    );
    assert!(workspace
        .document_metadata_target_at("metadata.plumb", source.find("Body").unwrap())
        .is_none());
    assert!(workspace
        .document_metadata_target_at("metadata.plumb", source.find("nested").unwrap())
        .is_none());

    let body_first = "Body first.\n\n`= title Later\n";
    workspace.insert("body-first.plumb", 2, body_first);
    assert_eq!(
        workspace
            .document_metadata_target_at("body-first.plumb", 0)
            .unwrap()
            .range,
        0..0
    );
}

#[test]
fn task_fields_participate_in_navigation_references_and_anchor_rename() {
    let target_source = "`- Draft\n\n `+ task\n\n `@ draft\n\n`node Note\n  `@ note\n";
    let reference_source = "`- Review\n\n `+ task\n\n `@ review\n\n `= prev Project Plan.plumb#draft\n `= depends Project Plan.plumb#draft Project Plan.plumb#note Project%20Plan.plumb#literal\n\nSee `->{draft {Project Plan.plumb#draft}}.\n";
    let mut workspace = Workspace::new();
    workspace.insert("Project Plan.plumb", 4, target_source);
    workspace.insert("Project%20Plan.plumb", 4, "`node Literal\n  `@ literal\n");
    workspace.insert("review.plumb", 7, reference_source);

    let depends_attribute = reference_source.find("`= depends").unwrap();
    let depends = depends_attribute
        + reference_source[depends_attribute..]
            .find("#draft")
            .unwrap()
        + 1;
    let reference = workspace
        .anchor_reference_at("review.plumb", depends)
        .unwrap()
        .value
        .unwrap();
    assert_eq!(reference.target_path, PathBuf::from("Project Plan.plumb"));
    assert_eq!(reference.target_id, "draft");
    assert_eq!(
        workspace
            .references_to("Project Plan.plumb", "draft")
            .unwrap()
            .value
            .len(),
        3
    );

    let note = reference_source.find("#note").unwrap() + 1;
    assert_eq!(
        workspace
            .anchor_reference_at("review.plumb", note)
            .unwrap()
            .value
            .unwrap()
            .target_id,
        "note"
    );

    let literal = reference_source.find("#literal").unwrap() + 1;
    assert_eq!(
        workspace
            .anchor_reference_at("review.plumb", literal)
            .unwrap()
            .value
            .unwrap()
            .target_path,
        PathBuf::from("Project%20Plan.plumb")
    );

    let target = workspace
        .anchor_rename_target_at("review.plumb", depends)
        .unwrap();
    let edit = workspace.rename_anchor(&target, "first-draft").unwrap();
    assert_eq!(edit.document_changes.len(), 2);
    assert_eq!(
        edit.document_changes
            .iter()
            .flat_map(|document| &document.edits)
            .filter(|edit| edit.new_text == "first-draft")
            .count(),
        4
    );
}

#[test]
fn document_rename_rewrites_raw_task_reference_paths() {
    let target_source = "`- Draft\n\n `+ task\n\n `@ draft\n";
    let reference_source = "`- Review\n\n `+ task\n\n `= prev Project Plan.plumb#draft\n `= depends Project Plan.plumb#draft\n\nSee `->{draft {Project Plan.plumb#draft}}.\n";
    let mut workspace = Workspace::new();
    workspace.insert("Project Plan.plumb", 4, target_source);
    workspace.insert("review.plumb", 7, reference_source);

    let path_offset = reference_source.find("Project Plan.plumb").unwrap();
    let target = workspace
        .path_rename_target_at("review.plumb", path_offset)
        .unwrap();
    let edit = workspace
        .rename_document(&target, "Archived Plan.plumb")
        .unwrap();
    let reference_edits = &edit
        .document_changes
        .iter()
        .find(|document| document.path == Path::new("review.plumb"))
        .unwrap()
        .edits;
    assert_eq!(
        reference_edits
            .iter()
            .filter(|edit| edit.new_text == "Archived Plan.plumb")
            .count(),
        3
    );
    assert_eq!(
        edit.resource_operations,
        vec![ResourceOperation::Rename {
            old_path: PathBuf::from("Project Plan.plumb"),
            new_path: PathBuf::from("Archived Plan.plumb"),
        }]
    );
}

#[test]
fn document_start_targets_the_current_document_without_editing_title() {
    let source = "`= title Stable title\n";
    let mut workspace = Workspace::new();
    workspace.insert("current.plumb", 4, source);
    workspace.insert("incoming.plumb", 7, "`->{current current.plumb}\n");

    let target = workspace
        .document_rename_target_at("current.plumb", 0)
        .unwrap();
    assert_eq!(target.old_path, Path::new("current.plumb"));
    assert_eq!(target.range, 0..0);
    assert_eq!(&source[target.range.clone()], "");
    assert_eq!(target.input, PathRenameInput::FileStem);
    assert!(matches!(
        workspace.rename_document(&target, "archive/renamed"),
        Err(WorkspaceOperationError::Operation(RenameError::InvalidPath))
    ));
    assert!(matches!(
        workspace.rename_document(&target, "renamed.md"),
        Err(WorkspaceOperationError::Operation(RenameError::InvalidPath))
    ));

    let edit = workspace.rename_document(&target, "renamed").unwrap();
    assert!(edit
        .document_changes
        .iter()
        .all(|document| document.path != Path::new("current.plumb")));
    assert_eq!(edit.document_changes[0].edits[0].new_text, "renamed.plumb");
    assert_eq!(
        edit.resource_operations,
        vec![ResourceOperation::Rename {
            old_path: PathBuf::from("current.plumb"),
            new_path: PathBuf::from("renamed.plumb"),
        }]
    );
}

#[test]
fn document_rename_requires_the_document_declaration_opener() {
    let source = "`= title Stable\n\n`= tags one\n\nBody\n";
    let mut workspace = Workspace::new();
    workspace.insert("current.plumb", 1, source);

    let opener = source.find("`= title").unwrap();
    let title = source.find("Stable").unwrap();
    let second_entry = source.find("`= tags").unwrap();
    let target = workspace
        .document_rename_target_at("current.plumb", opener)
        .unwrap();
    assert_eq!(target.input, PathRenameInput::FileStem);
    assert_eq!(target.range, 0..0);
    assert!(workspace
        .document_rename_target_at("current.plumb", title)
        .is_err());
    assert!(workspace
        .document_rename_target_at("current.plumb", second_entry)
        .is_err());

    workspace.insert("plain.plumb", 2, "Body only\n");
    assert!(workspace
        .document_rename_target_at("plain.plumb", 0)
        .is_err());
}

#[test]
fn rename_updates_declaration_and_cross_file_fragments() {
    let mut workspace = Workspace::new();
    workspace.insert("a.plumb", 4, "`# Target\n  `@ target\n");
    workspace.insert("b.plumb", 7, "`->{x a.plumb#target}\n");
    let target = workspace
        .anchor_rename_target_at(
            "a.plumb",
            workspace
                .get("a.plumb")
                .unwrap()
                .parsed
                .source()
                .find("target")
                .unwrap(),
        )
        .unwrap();
    let edit = workspace.rename_anchor(&target, "renamed").unwrap();
    assert_eq!(edit.document_changes.len(), 2);
    assert_eq!(edit.document_changes[0].expected_revision, 4);
    assert_eq!(edit.document_changes[1].expected_revision, 7);
    assert!(edit
        .document_changes
        .iter()
        .flat_map(|document| &document.edits)
        .all(|edit| edit.new_text == "renamed"));
}

#[test]
fn identity_rename_uses_exact_block_and_inline_value_ranges() {
    let block_source = "`- Task\n\n `@ task\n\n `+ task\n\n `= created 2026-08-30T01:57:30+08:00\n";
    let mut workspace = Workspace::new();
    workspace.insert("task.plumb", 1, block_source);
    let value_start = block_source.find("task\n\n `+ task").unwrap();
    let target = workspace
        .anchor_rename_target_at("task.plumb", value_start)
        .unwrap();
    assert_eq!(target.range, value_start..value_start + 4);
    assert_eq!(
        workspace
            .get("task.plumb")
            .unwrap()
            .current
            .as_ref()
            .unwrap()
            .output
            .tasks()
            .tasks
            .get(0)
            .unwrap()
            .id
            .as_ref()
            .unwrap()
            .range,
        target.range
    );
    let edit = workspace.rename_anchor(&target, "renamed").unwrap();
    let updated = apply_document_edit(block_source.to_string(), "task.plumb", 1, edit).unwrap();
    assert_eq!(
        updated,
        "`- Task\n\n `@ renamed\n\n `+ task\n\n `= created 2026-08-30T01:57:30+08:00\n"
    );
    assert!(parse(&updated).is_valid());

    let inline_source = "Text `span{value `@{inline}} here.\n";
    workspace.insert("inline.plumb", 2, inline_source);
    let inline_start = inline_source.find("inline").unwrap();
    let target = workspace
        .anchor_rename_target_at("inline.plumb", inline_start)
        .unwrap();
    assert_eq!(target.range, inline_start..inline_start + "inline".len());
    let edit = workspace.rename_anchor(&target, "renamed").unwrap();
    let updated = apply_document_edit(inline_source.to_string(), "inline.plumb", 2, edit).unwrap();
    assert_eq!(updated, "Text `span{value `@{renamed}} here.\n");
    assert!(parse(&updated).is_valid());
}

#[test]
fn completes_event_titles_by_workspace_frequency_and_prefix() {
    let mut workspace = Workspace::new();
    workspace.insert(
            "one.plumb",
            1,
            "`= date 2026-08-13\n`= timezone +08:00\n\n`- 09:00 relax\n\n `+ event\n\n`- 10:00 relax\n\n `+ event\n\n`- 11:00 research\n\n `+ event\n",
        );
    workspace.insert(
            "two.plumb",
            1,
            "`= date 2026-08-13\n`= timezone +08:00\n\n`- 12:00 research\n\n `+ event\n\n`- 13:00 read\n\n `+ event\n",
        );
    let candidates = workspace
        .complete_event_title(&EventTitleCompletionContext {
            replace: 12..14,
            query: "re".to_string(),
        })
        .unwrap()
        .value;
    assert_eq!(
        candidates
            .iter()
            .map(|candidate| (candidate.label.as_str(), candidate.detail.as_str()))
            .collect::<Vec<_>>(),
        [
            ("relax", "event title, 2 uses"),
            ("research", "event title, 2 uses"),
            ("read", "event title, 1 uses"),
        ]
    );
    assert!(candidates
        .iter()
        .all(|candidate| candidate.replace == (12..14)));
}

#[test]
fn event_title_completion_uses_open_overlay_and_limits_results() {
    let store = SqliteSemanticStore::open_in_memory().unwrap();
    let mut workspace = Workspace::with_sqlite_store(store);
    workspace
        .insert_disk("agenda.plumb", 1, "`- 09:00 stale\n\n `+ event\n")
        .unwrap();
    workspace.open_document("agenda.plumb", 2, "`- 09:00 current\n\n `+ event\n");
    for index in 0..55 {
        workspace
            .insert_disk(
                format!("event-{index}.plumb"),
                1,
                format!("`- 09:00 title-{index:02}\n\n `+ event\n"),
            )
            .unwrap();
    }
    let candidates = workspace
        .complete_event_title(&EventTitleCompletionContext {
            replace: 0..0,
            query: String::new(),
        })
        .unwrap()
        .value;
    assert_eq!(candidates.len(), EVENT_TITLE_COMPLETION_LIMIT);
    assert!(candidates
        .iter()
        .any(|candidate| candidate.label == "current"));
    assert!(!candidates
        .iter()
        .any(|candidate| candidate.label == "stale"));
}

#[test]
fn rename_rejects_pair_style_or_invalid_ids() {
    let mut workspace = Workspace::new();
    workspace.insert("a.plumb", 1, "`# Not an anchor\n\n `= id pair\n");
    assert!(matches!(
        workspace.anchor_rename_target_at("a.plumb", 6),
        Err(WorkspaceOperationError::Operation(
            RenameError::NotRenameable
        ))
    ));
    workspace.insert("a.plumb", 2, "`# Anchor\n  `@ real\n");
    let target = workspace
        .anchor_rename_target_at(
            "a.plumb",
            workspace
                .get("a.plumb")
                .unwrap()
                .parsed
                .source()
                .find("real")
                .unwrap(),
        )
        .unwrap();
    assert!(matches!(
        workspace.rename_anchor(&target, "has space"),
        Err(WorkspaceOperationError::Operation(RenameError::InvalidId))
    ));
}

#[test]
fn link_completion_preserves_argument_binding_and_group_envelopes() {
    for persistent in [false, true] {
        let mut workspace = if persistent {
            Workspace::with_sqlite_store(SqliteSemanticStore::open_in_memory().unwrap())
        } else {
            Workspace::new()
        };
        let target = "Project 中文 {Guide}.plumb";
        if persistent {
            workspace
                .insert_disk(target, 1, "`# Guide\n `@ intro\n")
                .unwrap();
        } else {
            workspace.insert(target, 1, "`# Guide\n `@ intro\n");
        }
        for (input, expected) in [
            ("`->{|}", "`->{{Project 中文 `{Guide`}.plumb}}"),
            ("`->{Pro|}", "`->{{Project 中文 `{Guide`}.plumb}}"),
            (
                "`->{Pro|#intro}",
                "`->{{Project 中文 `{Guide`}.plumb#intro}}",
            ),
            ("`->{label |}", "`->{label Project 中文 `{Guide`}.plumb}"),
            (
                "`->{label Project 中|}",
                "`->{label Project 中文 `{Guide`}.plumb}",
            ),
            ("`->{{Project 中|}}", "`->{{Project 中文 `{Guide`}.plumb}}"),
            (
                "`->{{{Project 中|}}}",
                "`->{{{Project 中文 `{Guide`}.plumb}}}",
            ),
            (
                "`->{{label words} Pro|}",
                "`->{{label words} Project 中文 `{Guide`}.plumb}",
            ),
            (
                "`->{{Project 中文 `{Gu|}}",
                "`->{{Project 中文 `{Guide`}.plumb}}",
            ),
        ] {
            let cursor = input.find('|').unwrap();
            let source = input.replace('|', "");
            let green = plumb_syntax::GreenDocument::parse(&source);
            let context = plumb_semantics::green_link_completion_context(&green, cursor).unwrap();
            let candidates = workspace
                .complete_link("current.plumb", &context)
                .unwrap()
                .value;
            assert_eq!(candidates.len(), 1, "{input}, persistent={persistent}");
            let candidate = &candidates[0];
            let mut actual = source;
            actual.replace_range(candidate.replace.clone(), &candidate.new_text);
            assert_eq!(actual, expected, "{input}, persistent={persistent}");
            let parsed = plumb_syntax::parse(&actual);
            assert!(parsed.is_valid(), "{actual}: {:?}", parsed.diagnostics);
            workspace.insert("current.plumb", 2, &actual);
            let output = &workspace
                .get("current.plumb")
                .unwrap()
                .current
                .as_ref()
                .unwrap()
                .output;
            assert_eq!(
                output
                    .links()
                    .iter()
                    .next()
                    .unwrap()
                    .target
                    .value
                    .split('#')
                    .next()
                    .unwrap(),
                target
            );
        }
    }
}

#[test]
fn completes_paths_and_only_explicit_anchors() {
    let mut workspace = Workspace::new();
    let verbatim_link_path =
        |replace: std::ops::Range<usize>, query: &str| LinkCompletionContext::VerbatimPath {
            envelope: replace.clone(),
            replace,
            quote_count: 0,
            suffix: String::new(),
            query: query.to_string(),
        };
    workspace.insert("notes/current.plumb", 1, "Current\n");
    workspace.insert(
        "notes/design.plumb",
        1,
        "`= title Design Guide\n\n`# No id\n\n`## API\n\n `@ api\n",
    );
    workspace.insert(
        "notes/Project Plan.plumb",
        1,
        "`= title Project Plan\n\n`# Roadmap\n\n `@ roadmap\n",
    );
    workspace.insert("notes/中文笔记.plumb", 1, "`# 中文内容\n  `@ 内容\n");
    workspace.insert("notes/方案 (草稿).plumb", 1, "`# 草稿\n");
    workspace.insert("notes/方案]终稿.plumb", 1, "`# 终稿\n");
    workspace.insert("notes/brace{draft}].plumb", 1, "`# Braces\n");
    workspace.insert("notes/quote\"name.plumb", 1, "`# Quote\n");
    let paths = workspace
        .complete_link("notes/current.plumb", &verbatim_link_path(10..13, "guide"))
        .unwrap()
        .value;
    assert_eq!(paths[0].label, "design.plumb");
    assert_eq!(paths[0].detail, "Design Guide");
    assert_eq!(paths[0].new_text, "design.plumb");
    let spaced_path = workspace
        .complete_link(
            "notes/current.plumb",
            &LinkCompletionContext::Path {
                replace: 0..0,
                query: "project".to_string(),
                parsed: true,
            },
        )
        .unwrap()
        .value;
    assert_eq!(spaced_path[0].new_text, "Project Plan.plumb");
    let quote_path = workspace
        .complete_link(
            "notes/current.plumb",
            &LinkCompletionContext::Path {
                replace: 0..0,
                query: "quote".to_string(),
                parsed: true,
            },
        )
        .unwrap()
        .value;
    assert_eq!(quote_path[0].label, "quote\"name.plumb");
    assert_eq!(quote_path[0].new_text, "quote\"name.plumb");
    let spaced_verbatim_link = workspace
        .complete_link("notes/current.plumb", &verbatim_link_path(0..0, "project"))
        .unwrap()
        .value;
    assert_eq!(spaced_verbatim_link[0].label, "Project Plan.plumb");
    assert_eq!(spaced_verbatim_link[0].new_text, "Project Plan.plumb");
    let unicode = workspace
        .complete_link("notes/current.plumb", &verbatim_link_path(0..0, "中文"))
        .unwrap()
        .value;
    assert_eq!(unicode[0].label, "中文笔记.plumb");
    assert_eq!(unicode[0].new_text, "中文笔记.plumb");
    let parentheses = workspace
        .complete_link("notes/current.plumb", &verbatim_link_path(0..0, "草稿"))
        .unwrap()
        .value;
    assert_eq!(parentheses[0].label, "方案 (草稿).plumb");
    assert_eq!(parentheses[0].new_text, "方案 (草稿).plumb");
    let closing_bracket = workspace
        .complete_link(
            "notes/current.plumb",
            &LinkCompletionContext::VerbatimPath {
                replace: 2..3,
                envelope: 0..5,
                quote_count: 0,
                suffix: String::new(),
                query: "终稿".to_string(),
            },
        )
        .unwrap()
        .value;
    assert_eq!(closing_bracket[0].label, "方案]终稿.plumb");
    assert_eq!(closing_bracket[0].new_text, "`\"[方案]终稿.plumb]\"");
    assert_eq!(closing_bracket[0].replace, 0..5);
    let spaced_anchor = workspace
        .complete_link(
            "notes/current.plumb",
            &LinkCompletionContext::VerbatimAnchor {
                path: "Project Plan.plumb".to_string(),
                replace: 0..0,
                query: "road".to_string(),
            },
        )
        .unwrap()
        .value;
    assert_eq!(spaced_anchor[0].new_text, "roadmap");
    let anchors = workspace
        .complete_link(
            "notes/current.plumb",
            &LinkCompletionContext::Anchor {
                path: "design.plumb".to_string(),
                replace: 20..20,
                query: String::new(),
            },
        )
        .unwrap()
        .value;
    assert_eq!(anchors.len(), 1);
    assert_eq!(anchors[0].new_text, "api");
}

#[test]
fn completes_and_resolves_relative_embed_targets() {
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let root = std::env::temp_dir().join(format!(
        "plumb-image-completion-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let static_dir = root.join("static");
    std::fs::create_dir_all(static_dir.join("nested")).unwrap();
    std::fs::write(static_dir.join("image one.PNG"), b"png").unwrap();
    std::fs::write(static_dir.join("图 像(100%).PNG"), b"png").unwrap();
    std::fs::write(static_dir.join("literal%20name.PNG"), b"png").unwrap();
    std::fs::write(static_dir.join("quote\"image.PNG"), b"png").unwrap();
    std::fs::write(static_dir.join("closing]image.PNG"), b"png").unwrap();
    std::fs::write(static_dir.join("pipe image.PNG\n"), b"png").unwrap();
    std::fs::write(static_dir.join("tick`image.PNG"), b"png").unwrap();
    std::fs::write(static_dir.join("literal%20name.txt"), b"text").unwrap();
    std::fs::write(static_dir.join("ignored.txt"), b"text").unwrap();
    let source_path = root.join("current.plumb");
    let source = "`->\"static/image one.PNG\" `->{Result `\"static/image one.PNG\" `+{embed}} `->{{Literal percent} `\"static/literal%20name.PNG\" `+{embed}} `->\"static/literal%20name.txt\"\n";
    let mut workspace = Workspace::new();
    workspace.insert(&source_path, 3, source);

    let candidates = workspace.complete_embed_path(
        &source_path,
        &EmbedCompletionContext {
            replace: 18..25,
            query: "static/im".to_string(),
        },
    );
    let image_with_space = candidates
        .iter()
        .find(|candidate| candidate.label == "static/image one.PNG")
        .unwrap();
    assert_eq!(image_with_space.new_text, "{static/image one.PNG}");
    assert_eq!(image_with_space.detail, "embed target");
    assert_eq!(image_with_space.replace, 18..25);

    let unicode = workspace.complete_embed_path(
        &source_path,
        &EmbedCompletionContext {
            replace: 0..0,
            query: "static/图".to_string(),
        },
    );
    assert_eq!(unicode.len(), 1);
    assert_eq!(unicode[0].label, "static/图 像(100%).PNG");
    assert_eq!(unicode[0].new_text, "{static/图 像(100%).PNG}");

    let quoted = workspace.complete_embed_path(
        &source_path,
        &EmbedCompletionContext {
            replace: 0..0,
            query: "static/quote".to_string(),
        },
    );
    assert_eq!(quoted.len(), 1);
    assert_eq!(quoted[0].label, "static/quote\"image.PNG");
    assert_eq!(quoted[0].new_text, "static/quote\"image.PNG");

    for (query, expected) in [
        ("closing", "static/closing]image.PNG"),
        ("tick", "{static/tick``image.PNG}"),
    ] {
        let candidate = workspace
            .complete_embed_path(
                &source_path,
                &EmbedCompletionContext {
                    replace: 0..0,
                    query: format!("static/{query}"),
                },
            )
            .into_iter()
            .next()
            .unwrap_or_else(|| panic!("missing completion for {query}"));
        assert_eq!(candidate.new_text, expected);
        let completed = format!("`->{{alt {} `+{{embed}}}}\n", candidate.new_text);
        let parsed = parse(&completed);
        assert!(parsed.is_valid(), "{completed}\n{:?}", parsed.diagnostics);
        assert_eq!(
            analyze_document(
                parsed
                    .valid_syntax()
                    .expect("semantic analysis requires valid syntax")
            )
            .embeds()
            .get(0)
            .unwrap()
            .source
            .value,
            candidate.label
        );
    }
    assert!(workspace
        .complete_embed_path(
            &source_path,
            &EmbedCompletionContext {
                replace: 0..0,
                query: "static/pipe".to_string(),
            },
        )
        .is_empty());

    let directories = workspace.complete_embed_path(
        &source_path,
        &EmbedCompletionContext {
            replace: 0..0,
            query: "static/ne".to_string(),
        },
    );
    assert!(directories
        .iter()
        .any(|candidate| candidate.new_text == "static/nested/"));

    let link = workspace
        .link_at(&source_path, source.find("image one").unwrap())
        .unwrap();
    assert_eq!(
        workspace.resolve_link(&source_path, &link).unwrap().value,
        ResolvedTarget::File {
            path: static_dir.join("image one.PNG")
        }
    );
    let literal_percent = workspace
        .link_at(&source_path, source.rfind("literal%20name").unwrap())
        .unwrap();
    assert_eq!(
        workspace
            .resolve_link(&source_path, &literal_percent)
            .unwrap()
            .value,
        ResolvedTarget::File {
            path: static_dir.join("literal%20name.txt")
        }
    );
    let image = workspace
        .embed_at(&source_path, source.find("Result").unwrap())
        .unwrap();
    assert_eq!(
        workspace.resolve_embed(&source_path, &image),
        ResolvedTarget::File {
            path: static_dir.join("image one.PNG")
        }
    );
    let literal_percent_image = workspace
        .embed_at(&source_path, source.find("Literal percent").unwrap())
        .unwrap();
    assert_eq!(
        workspace.resolve_embed(&source_path, &literal_percent_image),
        ResolvedTarget::File {
            path: static_dir.join("literal%20name.PNG")
        }
    );
    assert!(workspace
        .diagnostics(&source_path)
        .unwrap()
        .value
        .is_empty());

    std::fs::remove_file(static_dir.join("image one.PNG")).unwrap();
    std::fs::remove_file(static_dir.join("图 像(100%).PNG")).unwrap();
    std::fs::remove_file(static_dir.join("literal%20name.PNG")).unwrap();
    std::fs::remove_file(static_dir.join("quote\"image.PNG")).unwrap();
    std::fs::remove_file(static_dir.join("literal%20name.txt")).unwrap();
    let unresolved = workspace
        .diagnostics(&source_path)
        .unwrap()
        .value
        .into_iter()
        .find(|diagnostic| diagnostic.code == "embed.unresolved-file")
        .unwrap();
    assert!(unresolved
        .message
        .contains(&static_dir.join("image one.PNG").display().to_string()));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn resolves_embeds_and_reports_missing_targets() {
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let root = std::env::temp_dir().join(format!(
        "plumb-file-resolution-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(root.join("static")).unwrap();
    std::fs::write(root.join("static/demo.mp4"), b"video").unwrap();
    std::fs::write(root.join("static/manual.pdf"), b"pdf").unwrap();
    let source_path = root.join("note.plumb");
    let source =
        "`->{Demo `\"static/demo.mp4\" `+{embed}} `->{Missing `\"static/missing.pdf\" `+{embed}}\n";
    let mut workspace = Workspace::new();
    workspace.insert(&source_path, 1, source);

    let file = workspace
        .embed_at(&source_path, source.find("Demo").unwrap())
        .unwrap();
    assert_eq!(
        workspace.resolve_embed(&source_path, &file),
        ResolvedTarget::File {
            path: root.join("static/demo.mp4")
        }
    );
    assert_eq!(
        workspace
            .target_at(&source_path, source.find("demo.mp4").unwrap())
            .unwrap()
            .value,
        Some(ResolvedTarget::File {
            path: root.join("static/demo.mp4")
        })
    );
    let completions = workspace.complete_embed_path(
        &source_path,
        &EmbedCompletionContext {
            replace: 0..0,
            query: "static/ma".to_string(),
        },
    );
    assert_eq!(completions.len(), 1);
    assert_eq!(completions[0].new_text, "static/manual.pdf");
    assert_eq!(completions[0].detail, "embed target");
    let diagnostics = workspace.diagnostics(&source_path).unwrap().value;
    assert_eq!(
        diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code == "embed.unresolved-file")
            .count(),
        1
    );
    assert!(diagnostics.iter().any(|diagnostic| diagnostic
        .message
        .contains(&root.join("static/missing.pdf").display().to_string())));

    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn searches_note_and_task_records_with_stable_fuzzy_results() {
    let root = Path::new("notes");
    let now = DateTime::parse_from_rfc3339("2026-07-22T12:00:00+08:00").unwrap();
    let mut workspace = Workspace::new();
    workspace.insert(
            "notes/design.plumb",
            4,
            "`= title Design Guide\n\n`- Review parser\n\n `+ task\n\n `@ review\n\n `= due 2026-07-23T12:00:00+08:00\n",
        );
    workspace.insert("notes/fallback.plumb", 2, "Fallback body\n");

    let notes = workspace
        .search_records(root, Some(SearchRecordKind::Note), "dsg", 20, now)
        .unwrap()
        .value;
    assert!(notes.complete);
    assert_eq!(notes.items.len(), 1);
    assert_eq!(notes.items[0].title, "Design Guide");
    assert_eq!(notes.items[0].relative_path, "design.plumb");
    assert_eq!(notes.items[0].revision, 4);

    let tasks = workspace
        .search_records(root, Some(SearchRecordKind::Task), "review", 20, now)
        .unwrap()
        .value;
    assert_eq!(tasks.items.len(), 1);
    assert_eq!(tasks.items[0].id.as_deref(), Some("review"));
    assert_eq!(tasks.items[0].task_state, Some(TaskWorkflowState::Ready));
    assert_eq!(tasks.items[0].wait_reasons, Some(Vec::new()));
    assert_eq!(tasks.items[0].blocked, Some(false));
    assert_eq!(tasks.items[0].actionable, Some(true));

    let fallback = workspace
        .search_records(root, Some(SearchRecordKind::Note), "fallback", 20, now)
        .unwrap()
        .value;
    assert_eq!(fallback.items[0].title, "fallback");
}

#[test]
fn derives_mutually_exclusive_task_workflow_states_for_search_and_cel() {
    let root = Path::new("notes");
    let now = DateTime::parse_from_rfc3339("2026-07-22T12:00:00+08:00").unwrap();
    let mut workspace = Workspace::new();
    workspace.insert(
            "notes/tasks.plumb",
            1,
            "`- Blocker\n\n `+ task\n\n `@ blocker\n\n`- Ready\n\n `+ task\n\n `@ ready\n\n `= priority 7\n\n`- Time wait\n\n `+ task\n\n `@ time\n\n `= wait 2026-07-23T12:00:00+08:00\n\n`- Dependency blocked\n\n `+ task\n\n `@ dependency\n\n `= depends #blocker\n\n`- Both reasons\n\n `+ task\n\n `@ both\n\n `= wait 2026-07-23T12:00:00+08:00\n `= depends #blocker\n\n`- Done\n\n `+ task\n\n `@ done\n\n `= done 2026-07-21T12:00:00+08:00\n\n`- Canceled\n\n `+ task\n\n `@ canceled\n\n `= canceled 2026-07-21T12:00:00+08:00\n\n`- Conflicted\n\n `+ task\n\n `@ conflicted\n\n `= done 2026-07-21T12:00:00+08:00\n `= canceled 2026-07-21T13:00:00+08:00\n",
        );

    let results = workspace
        .search_records(root, Some(SearchRecordKind::Task), "", 20, now)
        .unwrap()
        .value;
    let by_id = |id: &str| {
        results
            .items
            .iter()
            .find(|record| record.id.as_deref() == Some(id))
            .unwrap()
    };
    assert_eq!(by_id("ready").task_state, Some(TaskWorkflowState::Ready));
    assert_eq!(by_id("ready").priority, Some(7));
    assert_eq!(by_id("time").task_state, Some(TaskWorkflowState::Waiting));
    assert_eq!(by_id("time").wait_reasons, Some(vec![TaskWaitReason::Time]));
    assert_eq!(
        by_id("dependency").task_state,
        Some(TaskWorkflowState::Blocked)
    );
    assert_eq!(
        by_id("dependency").wait_reasons,
        Some(vec![TaskWaitReason::Dependency])
    );
    assert_eq!(
        by_id("both").wait_reasons,
        Some(vec![TaskWaitReason::Time, TaskWaitReason::Dependency])
    );
    assert_eq!(by_id("done").task_state, Some(TaskWorkflowState::Done));
    assert_eq!(
        by_id("canceled").task_state,
        Some(TaskWorkflowState::Canceled)
    );
    assert_eq!(
        by_id("conflicted").task_state,
        Some(TaskWorkflowState::Conflicted)
    );

    let waiting = workspace
        .search_records_filtered(
            root,
            Some(SearchRecordKind::Task),
            "",
            20,
            now,
            Some("state == 'waiting'"),
        )
        .unwrap()
        .value;
    assert_eq!(waiting.items.len(), 2);
    let blocked = workspace
        .search_records_filtered(
            root,
            Some(SearchRecordKind::Task),
            "",
            20,
            now,
            Some("state == 'blocked'"),
        )
        .unwrap()
        .value;
    assert_eq!(blocked.items.len(), 1);
    assert_eq!(blocked.items[0].id.as_deref(), Some("dependency"));
    let conflicted = workspace
        .search_records_filtered(
            root,
            Some(SearchRecordKind::Task),
            "",
            20,
            now,
            Some("state == 'conflicted'"),
        )
        .unwrap()
        .value;
    assert_eq!(conflicted.items.len(), 1);
    let time_waiting = workspace
        .search_records_filtered(
            root,
            Some(SearchRecordKind::Task),
            "",
            20,
            now,
            Some("wait_reasons.exists(reason, reason == 'time')"),
        )
        .unwrap()
        .value;
    assert_eq!(time_waiting.items.len(), 2);
    let prioritized = workspace
        .search_records_filtered(
            root,
            Some(SearchRecordKind::Task),
            "",
            20,
            now,
            Some("priority != null && priority >= 7"),
        )
        .unwrap()
        .value;
    assert_eq!(prioritized.items.len(), 1);
    assert_eq!(prioritized.items[0].id.as_deref(), Some("ready"));
}

#[test]
fn search_records_expose_derived_focus_facts_with_overlay_precedence() {
    let root = Path::new("tasks");
    let now = DateTime::parse_from_rfc3339("2026-08-28T12:00:00Z").unwrap();
    let source = concat!(
        "`- Open\n\n `+ task\n\n `@ open\n\n `= focused 2026-09-20T09:00:00+08:00--\n\n",
        "`- History\n\n `+ task\n\n `@ history\n\n",
        " `= focused 2026-09-20T09:00:00+08:00--2026-09-20T11:00:00+08:00\n",
    );
    let mut memory = Workspace::new();
    memory.insert("tasks/tasks.plumb", 1, source);
    let store = SqliteSemanticStore::open_in_memory().unwrap();
    let mut persistent = Workspace::with_sqlite_store(store);
    persistent.insert_disk("tasks/tasks.plumb", 1, source).unwrap();

    let filtered = |workspace: &Workspace| {
        workspace
            .search_records_filtered(
                root,
                Some(SearchRecordKind::Task),
                "",
                20,
                now,
                Some("focused_since != null"),
            )
            .unwrap()
            .value
    };
    let memory_items = filtered(&memory);
    let persistent_items = filtered(&persistent);
    assert_eq!(persistent_items, memory_items);
    assert_eq!(memory_items.items.len(), 1);
    assert_eq!(memory_items.items[0].id.as_deref(), Some("open"));
    assert!(memory_items.items[0].focused);
    assert!(memory_items.items[0].focus_valid);
    assert_eq!(
        memory_items.items[0].focused_since.as_deref(),
        Some("2026-09-20T09:00:00+08:00")
    );

    let all = memory
        .search_records(root, Some(SearchRecordKind::Task), "", 20, now)
        .unwrap()
        .value;
    let history = all
        .items
        .iter()
        .find(|record| record.id.as_deref() == Some("history"))
        .unwrap();
    assert!(!history.focused);
    assert_eq!(history.focused_since, None);
    assert!(history.focus_valid);

    let closed = "`- Open\n\n `+ task\n\n `@ open\n\n `= focused 2026-09-20T09:00:00+08:00--2026-09-20T11:00:00+08:00\n";
    memory.open_document("tasks/tasks.plumb", 2, closed);
    persistent.open_document("tasks/tasks.plumb", 2, closed);
    assert_eq!(filtered(&persistent), filtered(&memory));
    assert!(filtered(&memory).items.is_empty());
}

#[test]
fn batches_reverse_task_relations_with_open_document_precedence() {
    let now = DateTime::parse_from_rfc3339("2026-08-11T12:00:00+08:00").unwrap();
    let store = SqliteSemanticStore::open_in_memory().unwrap();
    let mut workspace = Workspace::with_sqlite_store(store);
    let target = "`- Target\n\n `+ task\n\n `@ target\n";
    let dependent =
        "`- Dependent\n\n `+ task\n\n `@ dependent\n\n `= depends target.plumb#target\n";
    workspace.insert_disk("target.plumb", 1, target).unwrap();
    workspace.insert_disk("source.plumb", 1, dependent).unwrap();

    let blocking_targets = |workspace: &Workspace| {
        workspace
            .search_records_filtered(
                Path::new(""),
                Some(SearchRecordKind::Task),
                "",
                20,
                now,
                Some("directly_blocking.size() > 0"),
            )
            .unwrap()
            .value
    };
    assert_eq!(
        blocking_targets(&workspace).items[0].id.as_deref(),
        Some("target")
    );

    workspace.open_document(
        "source.plumb",
        2,
        "`- Current source\n\n `+ task\n\n `@ dependent\n",
    );
    assert!(blocking_targets(&workspace).items.is_empty());

    workspace.open_document("source.plumb", 3, dependent);
    assert_eq!(
        blocking_targets(&workspace).items[0].id.as_deref(),
        Some("target")
    );
}

#[test]
fn propagates_effective_priority_through_open_dependencies_and_ancestors() {
    let root = Path::new("notes");
    let now = DateTime::parse_from_rfc3339("2026-08-05T12:00:00+08:00").unwrap();
    let mut workspace = Workspace::new();
    workspace.insert(
            "notes/a.plumb",
            1,
            "`- Parent\n\n `+ task\n\n `@ parent\n\n `= priority -10\n\n `- Urgent\n\n  `+ task\n\n  `@ urgent\n\n  `= priority 40\n  `= depends b.plumb#middle #closed\n\n`- Closed\n\n `+ task\n\n `@ closed\n\n `= priority -20\n `= done 2026-08-04T12:00:00+08:00\n",
        );
    workspace.insert(
        "notes/b.plumb",
        1,
        "`- Middle\n\n `+ task\n\n `@ middle\n\n `= priority 1\n `= depends c.plumb#base\n",
    );
    workspace.insert("notes/c.plumb", 1, "`- Base\n\n `+ task\n\n `@ base\n");
    workspace.insert(
            "notes/cycle.plumb",
            1,
            "`- Cycle high\n\n `+ task\n\n `@ cycle-high\n\n `= priority 30\n `= depends #cycle-low\n\n`- Cycle low\n\n `+ task\n\n `@ cycle-low\n\n `= priority -10\n `= depends #cycle-high\n",
        );

    let results = workspace
        .search_records(root, Some(SearchRecordKind::Task), "", 20, now)
        .unwrap()
        .value;
    let priority = |id: &str| {
        results
            .items
            .iter()
            .find(|record| record.id.as_deref() == Some(id))
            .unwrap()
            .effective_priority
    };
    assert_eq!(priority("urgent"), Some(40));
    assert_eq!(priority("parent"), Some(40));
    assert_eq!(priority("middle"), Some(40));
    assert_eq!(priority("base"), Some(40));
    assert_eq!(priority("closed"), Some(-20));
    assert_eq!(priority("cycle-high"), Some(30));
    assert_eq!(priority("cycle-low"), Some(30));
}

#[test]
fn propagates_search_priority_through_persistent_dependencies() {
    let now = DateTime::parse_from_rfc3339("2026-08-29T08:00:00+08:00").unwrap();
    let store = SqliteSemanticStore::open_in_memory().unwrap();
    let mut workspace = Workspace::with_sqlite_store(store);
    workspace
            .insert_disk(
                "source.plumb",
                1,
                "`- Urgent\n\n `+ task\n\n `@ urgent\n\n `= priority 40\n `= depends target.plumb#target\n",
            )
            .unwrap();
    workspace
        .insert_disk(
            "target.plumb",
            1,
            "`- Target\n\n `+ task\n\n `@ target\n\n `= priority -5\n",
        )
        .unwrap();

    let results = workspace
        .search_records("", Some(SearchRecordKind::Task), "", 20, now)
        .unwrap()
        .value;
    assert_eq!(
        results
            .items
            .iter()
            .find(|record| record.id.as_deref() == Some("target"))
            .unwrap()
            .effective_priority,
        Some(40)
    );
}

#[test]
fn unfiltered_search_decodes_only_selected_persistent_records() {
    let now = DateTime::parse_from_rfc3339("2026-08-29T08:00:00+08:00").unwrap();
    let store = SqliteSemanticStore::open_in_memory().unwrap();
    let mut workspace = Workspace::with_sqlite_store(store.clone());
    workspace
            .insert_disk(
                "selected.plumb",
                1,
                concat!(
                    "`- Selected task\n\n `+ task\n\n `@ selected-task\n\n `= due 2026-08-30T08:00:00+08:00\n",
                    "`- 09:00 Selected event\n\n `+ event\n\n `@ selected-event\n",
                ),
            )
            .unwrap();
    workspace
        .insert_disk(
            "other.plumb",
            1,
            concat!(
                "`- Other task\n\n `+ task\n\n `@ other-task\n",
                "`- 10:00 Other event\n\n `+ event\n\n `@ other-event\n",
            ),
        )
        .unwrap();
    store
        .execute_batch_for_test(
            "UPDATE tasks SET record = X'FF' WHERE title = 'Other task';\
                 UPDATE events SET record = X'FF' WHERE title = 'Other event';",
        )
        .unwrap();

    let results = workspace
        .search_records("", None, "Selected", 20, now)
        .unwrap()
        .value;
    assert_eq!(results.items.len(), 3);
    assert!(results.complete);
    let task = results
        .items
        .iter()
        .find(|record| record.kind == SearchRecordKind::Task)
        .unwrap();
    assert_eq!(task.due.as_deref(), Some("2026-08-30T08:00:00+08:00"));
    let event = results
        .items
        .iter()
        .find(|record| record.kind == SearchRecordKind::Event)
        .unwrap();
    assert_eq!(event.tasks, Some(Vec::new()));
}

#[test]
fn search_records_use_current_valid_snapshots_and_report_truncation() {
    let now = DateTime::parse_from_rfc3339("2026-07-22T12:00:00Z").unwrap();
    let mut workspace = Workspace::new();
    workspace.insert("a.plumb", 1, "Old title\n");
    workspace.insert("a.plumb", 2, "New title\n");
    workspace.insert("b.plumb", 1, "Another\n");

    let limited = workspace
        .search_records("", None, "", 1, now)
        .unwrap()
        .value;
    assert_eq!(limited.items.len(), 1);
    assert!(!limited.complete);
    assert!(limited
        .items
        .iter()
        .all(|record| record.revision != 1 || record.path != Path::new("a.plumb")));

    workspace.insert("a.plumb", 3, "`span[broken\n");
    let invalid = workspace
        .search_records("", None, "new", 20, now)
        .unwrap()
        .value;
    assert!(invalid.items.is_empty());
}

#[test]
fn document_rename_rewrites_incoming_and_outgoing_relative_paths() {
    let mut workspace = Workspace::new();
    workspace.insert(
        "notes/a.plumb",
        1,
        "`# A\n\n `@ a\n\n`->{c ../shared/c.plumb#c}\n",
    );
    workspace.insert("notes/b.plumb", 2, "`->{a a.plumb#a}\n");
    workspace.insert("shared/c.plumb", 3, "`# C\n  `@ c\n");
    let link = &workspace
        .get("notes/b.plumb")
        .unwrap()
        .current
        .as_ref()
        .unwrap()
        .output
        .links()
        .get(0)
        .unwrap();
    let offset = link.path_range.as_ref().unwrap().start;
    let target = workspace
        .path_rename_target_at("notes/b.plumb", offset)
        .unwrap();
    assert_eq!(target.input, PathRenameInput::Path);
    let edit = workspace
        .rename_document(&target, "archive/a.plumb")
        .unwrap();
    assert_eq!(edit.resource_operations.len(), 1);
    let incoming = edit
        .document_changes
        .iter()
        .find(|document| document.path == Path::new("notes/b.plumb"))
        .unwrap();
    assert_eq!(incoming.edits[0].new_text, "archive/a.plumb");
    let outgoing = edit
        .document_changes
        .iter()
        .find(|document| document.path == Path::new("notes/a.plumb"))
        .unwrap();
    assert_eq!(outgoing.edits[0].new_text, "../../shared/c.plumb");
}

#[test]
fn document_rename_strengthens_verbatim_link_delimiters() {
    let mut workspace = Workspace::new();
    workspace.insert("notes/a.plumb", 1, "`# A\n  `@ a\n");
    let reference = "`->\"a.plumb#a\"\n";
    workspace.insert("notes/b.plumb", 2, reference);
    let link = &workspace
        .get("notes/b.plumb")
        .unwrap()
        .current
        .as_ref()
        .unwrap()
        .output
        .links()
        .get(0)
        .unwrap();
    let target = workspace
        .path_rename_target_at("notes/b.plumb", link.path_range.as_ref().unwrap().start)
        .unwrap();
    let edit = workspace
        .rename_document(&target, "archive/a] final.plumb")
        .unwrap();
    let incoming = edit
        .document_changes
        .iter()
        .find(|document| document.path == Path::new("notes/b.plumb"))
        .unwrap();
    let mut edited = reference.to_string();
    for text_edit in incoming.edits.iter().rev() {
        edited.replace_range(text_edit.range.clone(), &text_edit.new_text);
    }
    assert_eq!(edited, "`->\"archive/a] final.plumb#a\"\n");
    assert!(parse(edited).is_valid());
}

#[test]
fn document_rename_preserves_rich_derived_link_label_structure() {
    let mut workspace = Workspace::new();
    workspace.insert("notes/a.plumb", 1, "`# A\n\n `@ a\n");
    let reference = "`->{`!{a.plumb#a}}\n";
    workspace.insert("notes/b.plumb", 2, reference);
    let link = &workspace
        .get("notes/b.plumb")
        .unwrap()
        .current
        .as_ref()
        .unwrap()
        .output
        .links()
        .get(0)
        .unwrap();
    let target = workspace
        .path_rename_target_at("notes/b.plumb", link.path_range.as_ref().unwrap().start)
        .unwrap();
    let edit = workspace
        .rename_document(&target, "archive/a.plumb")
        .unwrap();
    let incoming = edit
        .document_changes
        .iter()
        .find(|document| document.path == Path::new("notes/b.plumb"))
        .unwrap();
    let mut edited = reference.to_string();
    for text_edit in incoming.edits.iter().rev() {
        edited.replace_range(text_edit.range.clone(), &text_edit.new_text);
    }
    assert_eq!(edited, "`->{`!{archive/a.plumb#a}}\n");
    assert!(parse(edited).is_valid());
}

#[test]
fn document_rename_normalizes_multi_element_targets_and_preserves_declarations() {
    let mut workspace = Workspace::new();
    workspace.insert("notes/a.plumb", 1, "`# A\n `@ a\n");
    let reference = "`->{label `!{a.}`@{link-id}plumb#a}\n";
    workspace.insert("notes/b.plumb", 2, reference);
    let link = &workspace
        .get("notes/b.plumb")
        .unwrap()
        .current
        .as_ref()
        .unwrap()
        .output
        .links()
        .get(0)
        .unwrap();
    assert_eq!(link.target.value, "a.plumb#a");
    assert_eq!(link.target_element_count, 2);
    assert_eq!(link.target_declaration_ranges.len(), 1);
    let target = workspace
        .path_rename_target_at("notes/b.plumb", link.path_range.as_ref().unwrap().start)
        .unwrap();
    let edit = workspace
        .rename_document(&target, "archive/a.plumb")
        .unwrap();
    let incoming = edit
        .document_changes
        .iter()
        .find(|document| document.path == Path::new("notes/b.plumb"))
        .unwrap();
    let mut edited = reference.to_string();
    for text_edit in incoming.edits.iter().rev() {
        edited.replace_range(text_edit.range.clone(), &text_edit.new_text);
    }
    assert_eq!(edited, "`->{label archive/a.plumb#a `@{link-id}}\n");
    assert!(parse(edited).is_valid());
}

#[test]
fn resolves_open_task_dependencies_and_blocked_state() {
    let mut workspace = Workspace::new();
    workspace.insert(
            "notes/Project Plan.plumb",
            1,
            "`- Draft\n\n `+ task\n\n `@ draft\n\n`- Done\n\n `+ task\n\n `@ done\n\n `= done 2026-07-20T09:00:00Z\n",
        );
    workspace.insert(
            "notes/review.plumb",
            2,
            "`- Review\n\n `+ task\n\n `@ review\n\n `= depends Project Plan.plumb#draft Project Plan.plumb#done\n",
        );

    let task = &workspace
        .get("notes/review.plumb")
        .unwrap()
        .current
        .as_ref()
        .unwrap()
        .output
        .tasks()
        .tasks
        .get(0)
        .unwrap();
    let blockers = workspace
        .open_task_dependencies("notes/review.plumb", task)
        .unwrap()
        .value;
    assert_eq!(blockers.len(), 1);
    assert_eq!(blockers[0].target.id.as_deref(), Some("draft"));
    assert!(
        workspace
            .is_task_blocked("notes/review.plumb", task)
            .unwrap()
            .value
    );
    assert_eq!(
        workspace
            .directly_blocking_tasks("notes/Project Plan.plumb", "draft")
            .unwrap()
            .value,
        vec![TaskRef {
            path: PathBuf::from("notes/review.plumb"),
            id: Some("review".to_string()),
        }]
    );
    assert_eq!(
        workspace.task_at("notes/review.plumb", task.range.start),
        Some(task.clone())
    );

    let diagnostics = workspace.diagnostics("notes/review.plumb").unwrap().value;
    let blocked = diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code == "task.blocked")
        .unwrap();
    assert_eq!(blocked.severity, DiagnosticSeverity::Hint);
}

#[test]
fn diagnoses_completed_tasks_with_open_dependencies_and_descendants() {
    let mut workspace = Workspace::new();
    workspace.insert(
        "remote.plumb",
        1,
        "`- Remote blocker\n\n `+ task\n\n `@ remote\n",
    );
    workspace.insert(
            "tasks.plumb",
            2,
            "`- Completed parent\n\n `+ task\n\n `@ parent\n\n `= done 2026-07-27T10:00:00Z\n `= depends #explicit remote.plumb#remote\n\n `- Explicit child\n\n  `+ task\n\n  `@ explicit\n\n `- Implicit child\n\n  `+ task\n\n `- Canceled child\n\n  `+ task\n\n  `= canceled 2026-07-27T10:01:00Z\n\n`- Canceled parent\n\n `+ task\n\n `= canceled 2026-07-27T10:02:00Z\n\n `- Open child is allowed\n\n  `+ task\n\n`- Completed tree\n\n `+ task\n\n `= done 2026-07-27T10:03:00Z\n\n `- Completed child\n\n  `+ task\n\n  `= done 2026-07-27T10:04:00Z\n",
        );

    let diagnostics = workspace.diagnostics("tasks.plumb").unwrap().value;
    let dependency = diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code == "task.done-with-open-dependency")
        .unwrap();
    assert_eq!(dependency.severity, DiagnosticSeverity::Warning);
    assert_eq!(
        dependency.message,
        "completed task still depends on 2 open tasks"
    );
    assert_eq!(dependency.related.len(), 1);

    let descendant = diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code == "task.done-with-open-descendant")
        .unwrap();
    assert_eq!(descendant.severity, DiagnosticSeverity::Warning);
    assert_eq!(
        descendant.message,
        "completed task still contains 1 open descendant"
    );
    assert_eq!(descendant.related.len(), 1);
    assert_eq!(
        diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code.starts_with("task.done-with-open-"))
            .count(),
        2
    );
}

#[test]
fn diagnoses_invalid_task_targets_self_dependencies_and_cycles() {
    let mut workspace = Workspace::new();
    workspace.insert(
            "tasks.plumb",
            1,
            "`node Plain anchor\n\n `@ plain\n\n`- A\n\n `+ task\n\n `@ a\n\n `= depends #b\n\n`- B\n\n `+ task\n\n `@ b\n\n `= depends #a\n\n`- Self\n\n `+ task\n\n `@ self\n\n `= depends #self\n\n`- Invalid targets\n\n `+ task\n\n `= prev #plain\n `= depends #plain #missing bare#invalid missing.plumb#x\n",
        );

    let diagnostics = workspace.diagnostics("tasks.plumb").unwrap().value;
    let codes = diagnostics
        .iter()
        .map(|diagnostic| diagnostic.code)
        .collect::<Vec<_>>();
    assert!(codes.contains(&"task.non-task-target"));
    assert!(codes.contains(&"task.unresolved-anchor"));
    assert!(codes.contains(&"task.invalid-target"));
    assert!(codes.contains(&"task.unresolved-path"));
    assert!(codes.contains(&"task.self-dependency"));
    assert!(codes.contains(&"task.dependency-cycle"));
}

#[test]
fn diagnostic_target_filter_reads_unresolved_typed_targets_without_resolution() {
    let changed = "/notes/target notes.plumb";
    let ids = HashSet::from(["selected".to_owned()]);
    for (source, expected) in [
        ("See `->{label ../target notes.plumb#selected}\n", true),
        ("`- Task\n `+ task\n `= depends ../target notes.plumb#selected\n", true),
        ("`- Task\n `+ task\n `= prev ../target notes.plumb#selected\n", true),
        ("`- 2026-09-07T10:00:00Z Event\n `+ event\n `= tasks ../target notes.plumb#selected\n", true),
        ("`- 2026-09-07T10:00:00Z Event\n `+ event\n\n See `->{label ../target notes.plumb#selected}\n", true),
        ("See `->{label ../target notes.plumb#different}\n", false),
        ("See `->{label ../other.plumb#selected}\n", false),
        ("See `->{#selected}\n", false),
        ("See `->{{../target notes.plumb}}\n", false),
        ("`- Task\n `+ task\n `= depends invalid\n", false),
    ] {
        let mut workspace = Workspace::new();
        workspace.open_document("/notes/sub/source.plumb", 1, source);
        assert_eq!(workspace.document_may_reference_targets("/notes/sub/source.plumb", changed, &ids), expected, "{source}");
    }
    let mut workspace = Workspace::new();
    workspace.open_document(changed, 1, "See `->{#selected}\n");
    assert!(workspace.document_may_reference_targets(changed, changed, &ids));
    assert!(workspace.document_may_reference_targets("missing.plumb", changed, &ids));
    workspace.begin_document_revision(changed, 2, "{invalid\n");
    assert!(workspace.document_may_reference_targets(changed, changed, &ids));
}

#[test]
fn analysis_impact_collects_only_changed_ids_when_graph_inputs_are_stable() {
    let source =
        "`- First\n `+ task\n `@ a\n `= wait 2099-01-01T00:00:00Z\n\n`- Other\n `+ task\n `@ b\n";
    let mut workspace = Workspace::new();
    workspace.open_document("target.plumb", 1, source);
    let pending = workspace
        .begin_document_revision("target.plumb", 2, source.replace("`= wait", "`= done"))
        .unwrap();
    let impact = workspace
        .install_document_analysis_with_impact(pending.analyze())
        .unwrap();
    assert!(!impact.task_graph_changed);
    assert_eq!(
        impact.diagnostic_targets,
        Some(HashSet::from(["a".to_owned()]))
    );
    let pending = workspace
        .begin_document_revision(
            "target.plumb",
            3,
            format!("Prelude\n\n{}", source.replace("`= wait", "`= done")),
        )
        .unwrap();
    let impact = workspace
        .install_document_analysis_with_impact(pending.analyze())
        .unwrap();
    assert!(!impact.task_graph_changed);
    assert_eq!(
        impact.diagnostic_targets,
        Some(HashSet::from(["a".to_owned(), "b".to_owned()]))
    );
    let pending = workspace
        .begin_document_revision("target.plumb", 4, source.replace("`@ a", "`@ renamed"))
        .unwrap();
    let impact = workspace
        .install_document_analysis_with_impact(pending.analyze())
        .unwrap();
    assert!(impact.task_graph_changed);
    assert!(impact.diagnostic_targets.is_none());
}

#[test]
fn record_delta_limits_dependent_diagnostics_but_preserves_recovery_and_revision_gates() {
    for (old, new, affected) in [
        ("`= title Old\n", "`= title New\n", false),
        ("`->{a.plumb}\n", "`->{b.plumb}\n", false),
        (
            "`= date 2026-09-05\n`= timezone Z\n\n`- 10:00 Event\n `+ event\n `@ event\n",
            "`= date 2026-09-06\n`= timezone Z\n\n`- 10:00 Event\n `+ event\n `@ event\n",
            false,
        ),
        ("`node\n `@ old\n", "`node\n `@ new\n", true),
        ("Plain\n", "`- Task\n `+ task\n", true),
        (
            "`- Task\n `+ task\n",
            "`- Task\n `+ task\n `= done 2026-09-07T00:00:00Z\n",
            true,
        ),
        ("`node\n `@ id\n", "Prelude\n\n`node\n `@ id\n", true),
    ] {
        let mut workspace = Workspace::new();
        workspace.open_document("impact.plumb", 1, old);
        workspace.open_document("other.plumb", 1, "See `->{impact.plumb#id}\n");
        let before = workspace.diagnostics("other.plumb").unwrap().value;
        let prepared = workspace
            .begin_document_revision("impact.plumb", 2, new)
            .unwrap()
            .analyze();
        let impact = workspace
            .install_document_analysis_with_impact(prepared)
            .unwrap();
        assert_eq!(impact.dependent_diagnostics_changed, affected, "{new}");
        if !affected {
            assert_eq!(before, workspace.diagnostics("other.plumb").unwrap().value);
        }
    }
    let mut workspace = Workspace::new();
    let source = "`- 2026-09-07T10:00:00Z Old\n `+ event\n";
    workspace.open_document("event.plumb", 1, source);
    let regional = workspace
        .begin_document_revision("event.plumb", 2, "{invalid\n")
        .unwrap()
        .analyze();
    assert!(workspace.install_document_analysis(regional));
    let restored = workspace
        .begin_document_revision("event.plumb", 3, source)
        .unwrap()
        .analyze();
    let impact = workspace
        .install_document_analysis_with_impact(restored)
        .unwrap();
    assert!(!impact.dependent_diagnostics_changed);
    let stale = workspace
        .begin_document_revision("event.plumb", 4, "`node\n `@ temporary\n")
        .unwrap()
        .analyze();
    let latest = workspace
        .begin_document_revision("event.plumb", 5, source.replace("Old", "New"))
        .unwrap()
        .analyze();
    assert!(workspace
        .install_document_analysis_with_impact(stale)
        .is_none());
    let impact = workspace
        .install_document_analysis_with_impact(latest)
        .unwrap();
    assert_eq!(impact.exported, ExportedSemanticChange::Changed);
    assert!(!impact.dependent_diagnostics_changed);
}

#[test]
fn folding_record_impact_tracks_workflow_without_eager_metadata_comparison() {
    for (old, new, changed) in [
        ("`= author Old\n", "`= author New\n", false),
        (
            "`note See `->{foo.plumb}\n",
            "`note See `->{bar.plumb}\n",
            false,
        ),
        ("`node\n `@ old\n", "`node\n `@ new\n", true),
        (
            "`- Task\n `+ task\n `= wait 2099-01-01T00:00:00Z\n",
            "`- Task\n `+ task\n `= done 2099-01-01T00:00:00Z\n",
            true,
        ),
    ] {
        let mut workspace = Workspace::new();
        workspace.open_document("source.plumb", 1, old);
        let analysis = workspace
            .begin_document_revision("source.plumb", 2, new)
            .unwrap()
            .analyze();
        assert!(analysis.previous_valid_output().is_some());
        let impact = workspace
            .install_document_analysis_with_impact(analysis)
            .unwrap();
        assert_eq!(impact.folding_record_inputs_changed, changed, "{new}");
    }
}

#[test]
fn anchor_and_link_reference_impact_ignores_navigation_extent_and_editing_spelling() {
    for (old, new, expected) in [
        (
            "`# Title\n `@ main\n\n Body\n",
            "`# Title\n `@ main\n\n Longer body\n",
            false,
        ),
        (
            "`# Title\n `@ main\n\n`# Next\n `@ next\n",
            "`# Longer title\n `@ main\n\n`# Next\n `@ next\n",
            true,
        ),
        (
            "See `->{target.plumb#task}\n",
            "See `->\"target.plumb#task\"\n",
            false,
        ),
        (
            "See `->{target.plumb#task}\n",
            "See `->{target.plumb#else}\n",
            true,
        ),
        ("`# Title\n `@ main\n", "`# Title\n `@ else\n", true),
        (
            "`# Title\n `@ main\n",
            "`# Title\n `@ main\n\n`node\n `@ main\n",
            true,
        ),
    ] {
        let mut workspace = Workspace::new();
        workspace.open_document("target.plumb", 1, "`- Task\n `+ task\n `@ task\n");
        workspace.open_document("source.plumb", 1, old);
        workspace.open_document("ref.plumb", 1, "See `->{source.plumb#main}\n");
        let ids = HashSet::from(["task".to_owned(), "main".to_owned()]);
        let before = ["source.plumb", "target.plumb"].map(|path| {
            workspace
                .reverse_references_for_document(path, &ids)
                .unwrap()
                .value
        });
        let analysis = workspace
            .begin_document_revision("source.plumb", 2, new)
            .unwrap()
            .analyze();
        let impact = workspace
            .install_document_analysis_with_impact(analysis)
            .unwrap();
        assert_eq!(impact.exported, ExportedSemanticChange::Changed);
        assert_eq!(impact.reference_inputs_changed, expected, "{new}");
        if !expected {
            let after = ["source.plumb", "target.plumb"].map(|path| {
                workspace
                    .reverse_references_for_document(path, &ids)
                    .unwrap()
                    .value
            });
            assert_eq!(before, after, "{new}");
        }
    }
}

#[test]
fn task_reference_impact_ignores_workflow_but_preserves_identity_and_outgoing_references() {
    let old = "`- Main\n `+ task\n `@ main\n `= created 2026-09-07T10:00:00Z\n `= due 2026-09-08T10:00:00Z\n `= wait 2099-01-01T00:00:00Z\n `= priority 1\n `= prev target.plumb#task\n `= depends target.plumb#task\n";
    for (new, expected) in [
        (old.replace("Main", "Next"), false),
        (old.replace("`= wait", "`= done"), false),
        (old.replace("09-07", "09-06"), false),
        (old.replace("09-08", "09-09"), false),
        (old.replace("priority 1", "priority 2"), false),
        (old.replace("`@ main", "`@ else"), true),
        (old.replace("`+ task", "`+ nope"), true),
        (
            old.replace("prev target.plumb#task", "prev target.plumb#else"),
            true,
        ),
        (
            old.replace("depends target.plumb#task", "depends target.plumb#else"),
            true,
        ),
        (old.replace("Main", "Longer"), true),
        (format!("{old}\n`node\n `@ main\n"), true),
    ] {
        let mut workspace = Workspace::new();
        workspace.open_document("target.plumb", 1, "`- Task\n `+ task\n `@ task\n");
        workspace.open_document("task.plumb", 1, old);
        workspace.open_document(
            "event.plumb",
            1,
            "`- 2026-09-07T10:00:00Z Event\n `+ event\n\n See `->{label task.plumb#main}\n",
        );
        let ids = HashSet::from(["task".to_owned(), "main".to_owned()]);
        let before = ["target.plumb", "task.plumb"].map(|path| {
            workspace
                .reverse_references_for_document(path, &ids)
                .unwrap()
                .value
        });
        let analysis = workspace
            .begin_document_revision("task.plumb", 2, new.clone())
            .unwrap()
            .analyze();
        let impact = workspace
            .install_document_analysis_with_impact(analysis)
            .unwrap();
        assert_eq!(impact.exported, ExportedSemanticChange::Changed);
        assert_eq!(impact.reference_inputs_changed, expected, "{new}");
        if !expected {
            let after = ["target.plumb", "task.plumb"].map(|path| {
                workspace
                    .reverse_references_for_document(path, &ids)
                    .unwrap()
                    .value
            });
            assert_eq!(before, after, "{new}");
        }
    }
}

#[test]
fn reference_impact_preserves_implicit_event_link_containment_and_override() {
    let old = "`- 2026-09-07T10:00:00Z Old\n `+ event\n `= other target.plumb#else\n\n See `->{label target.plumb#task}\n";
    for (new, expected) in [
        (old.replace("Old", "New"), false),
        (old.replace("other", "tasks"), true),
        (old.replace("\n See", "\nSee "), true),
    ] {
        let mut workspace = Workspace::new();
        workspace.open_document("target.plumb", 1, "`- Task\n `+ task\n `@ task\n");
        workspace.open_document("event.plumb", 1, old);
        let ids = HashSet::from(["task".to_owned()]);
        let before = workspace
            .reverse_references_for_document("target.plumb", &ids)
            .unwrap()
            .value;
        let analysis = workspace
            .begin_document_revision("event.plumb", 2, new.clone())
            .unwrap()
            .analyze();
        let impact = workspace
            .install_document_analysis_with_impact(analysis)
            .unwrap();
        assert_eq!(impact.reference_inputs_changed, expected, "{new}");
        if !expected {
            assert_eq!(
                before,
                workspace
                    .reverse_references_for_document("target.plumb", &ids)
                    .unwrap()
                    .value
            );
        }
    }
}

#[test]
fn reference_impact_ignores_event_presentation_but_preserves_association_inputs() {
    let old = "`= title Notes\n`= date 2026-09-07\n`= timezone +08:00\n\n`- 10:00 Old\n `+ event\n `= tasks target.plumb#task\n";
    for (new, expected) in [
        (old.replace("Notes", "Other"), false),
        (old.replace("09-07", "09-08"), false),
        (old.replace("+08:00", "+09:00"), false),
        (old.replace("10:00", "11:00"), false),
        (old.replace("Old", "New"), false),
        (old.replace("#task", "#else"), true),
        (old.replace("tasks", "other"), true),
        (old.replace("Old", "Longer"), true),
    ] {
        let mut workspace = Workspace::new();
        workspace.open_document("target.plumb", 1, "`- Task\n `+ task\n `@ task\n");
        workspace.open_document("event.plumb", 1, old);
        let ids = HashSet::from(["task".to_owned()]);
        let before = workspace
            .reverse_references_for_document("target.plumb", &ids)
            .unwrap()
            .value;
        let analysis = workspace
            .begin_document_revision("event.plumb", 2, new.clone())
            .unwrap()
            .analyze();
        let impact = workspace
            .install_document_analysis_with_impact(analysis)
            .unwrap();
        assert_eq!(impact.exported, ExportedSemanticChange::Changed);
        assert_eq!(impact.reference_inputs_changed, expected, "{new}");
        if !expected {
            assert_eq!(
                before,
                workspace
                    .reverse_references_for_document("target.plumb", &ids)
                    .unwrap()
                    .value
            );
        }
    }
}

#[test]
fn analysis_impact_separates_event_and_title_changes_from_task_graph_inputs() {
    for (old, new, graph_changed) in [
        ("`= title Old\n", "`= title New\n", false),
        (
            "`- 2026-09-07T10:00:00+08:00 Old\n `+ event\n",
            "`- 2026-09-07T10:00:00+08:00 New\n `+ event\n",
            false,
        ),
        ("`node\n `@ old\n", "`node\n `@ new\n", true),
        (
            "`- Idless\n `+ task\n `= depends #a\n",
            "`- Idless\n `+ task\n `= depends #b\n",
            false,
        ),
        ("Plain\n", "`- Idless\n `+ task\n", false),
        (
            "`- Task\n `+ task\n",
            "`- Task\n `+ task\n `= done 2026-09-07T10:00:00+08:00\n",
            false,
        ),
        (
            "`- Task\n `+ task\n `@ task\n",
            "Prelude\n\n`- Task\n `+ task\n `@ task\n",
            false,
        ),
        (
            "`- Task\n `+ task\n `@ task\n `= depends #a\n",
            "`- Task\n `+ task\n `@ task\n `= depends #b\n",
            true,
        ),
    ] {
        let mut workspace = Workspace::new();
        workspace.open_document("impact.plumb", 1, old);
        let previous_graph = workspace.task_dependency_graph().unwrap();
        let analysis = workspace
            .begin_document_revision("impact.plumb", 2, new)
            .unwrap()
            .analyze();
        let impact = workspace
            .install_document_analysis_with_impact(analysis)
            .unwrap();
        assert_eq!(impact.exported, ExportedSemanticChange::Changed);
        assert_eq!(impact.task_graph_changed, graph_changed, "{new}");
        if !graph_changed {
            assert_eq!(previous_graph, workspace.task_dependency_graph().unwrap());
        }
    }
}

#[test]
fn reused_task_context_matches_fresh_diagnostics_after_state_and_layout_edits() {
    let original = "`- A\n `+ task\n `@ a\n `= depends b.plumb#b\n";
    for changed in [
        format!("{original} `= done 2026-09-07T10:00:00+08:00\n"),
        format!("{original} `= priority 42\n"),
        format!("Prelude\n\n{original}"),
        original.replace("`- A", "`- Renamed task"),
    ] {
        let mut workspace = Workspace::new();
        workspace.open_document("a.plumb", 1, original);
        workspace.open_document(
            "b.plumb",
            1,
            "`- B\n `+ task\n `@ b\n `= depends a.plumb#a\n",
        );
        let cached = workspace.diagnostic_context().unwrap();
        assert!(!cached.task_dependency_graph.is_empty());
        let prepared = workspace
            .begin_document_revision("a.plumb", 2, changed)
            .unwrap()
            .analyze();
        let impact = workspace
            .install_document_analysis_with_impact(prepared)
            .unwrap();
        assert_eq!(impact.exported, ExportedSemanticChange::Changed);
        assert!(!impact.task_graph_changed);
        let fresh = workspace.diagnostic_context().unwrap();
        assert_eq!(cached.task_dependency_graph, fresh.task_dependency_graph);
        for path in ["a.plumb", "b.plumb"] {
            let reused = workspace.diagnostics_with_context(path, &cached).unwrap();
            let rebuilt = workspace.diagnostics_with_context(path, &fresh).unwrap();
            assert_eq!(reused.value, rebuilt.value);
            assert!(reused
                .value
                .iter()
                .any(|diagnostic| diagnostic.code == "task.dependency-cycle"));
        }
    }
}

#[test]
fn idless_dependencies_do_not_enter_cycle_graph_but_still_report_resolution_errors() {
    let mut workspace = Workspace::new();
    workspace.open_document(
        "idless.plumb",
        1,
        "`- Idless\n `+ task\n `= depends #missing\n",
    );
    let context = workspace.diagnostic_context().unwrap();
    assert!(context.task_dependency_graph.is_empty());
    let diagnostics = workspace
        .diagnostics_with_context("idless.plumb", &context)
        .unwrap();
    assert!(diagnostics
        .value
        .iter()
        .any(|diagnostic| diagnostic.code == "task.unresolved-anchor"));
}

#[test]
#[ignore = "manual release profile; compares cycle algorithms including cache construction"]
fn profile_cycle_membership_batch() {
    let node = |index| TaskRef {
        path: PathBuf::from("chain.plumb"),
        id: Some(format!("task-{index}")),
    };
    let graph = (0..2_000)
        .map(|index| {
            (
                node(index),
                if index < 1_999 {
                    vec![node(index + 1)]
                } else {
                    Vec::new()
                },
            )
        })
        .collect::<HashMap<_, _>>();
    for cached in [false, true] {
        let mut samples = Vec::new();
        for iteration in 0..12 {
            let start = std::time::Instant::now();
            let count = if cached {
                let members = dependency_cycle_members(std::hint::black_box(&graph));
                graph.keys().filter(|node| members.contains(*node)).count()
            } else {
                graph
                    .keys()
                    .filter(|node| dependency_cycle_contains(std::hint::black_box(&graph), node))
                    .count()
            };
            let elapsed = start.elapsed();
            assert_eq!(count, 0);
            if iteration >= 2 {
                samples.push(elapsed);
            }
        }
        samples.sort();
        eprintln!(
            "cycle_membership_batch: nodes=2000 cached={cached} samples=10 median={:?}",
            samples[5]
        );
    }
}

#[test]
fn cycle_members_match_individual_reachability_for_all_three_node_graphs() {
    let nodes = (0..3)
        .map(|index| TaskRef {
            path: PathBuf::from("graph.plumb"),
            id: Some(index.to_string()),
        })
        .collect::<Vec<_>>();
    for mask in 0..512 {
        let graph = nodes
            .iter()
            .enumerate()
            .map(|(source, node)| {
                (
                    node.clone(),
                    nodes
                        .iter()
                        .enumerate()
                        .filter(|(target, _)| mask & (1 << (source * 3 + target)) != 0)
                        .map(|(_, node)| node.clone())
                        .collect::<Vec<_>>(),
                )
            })
            .collect::<HashMap<_, _>>();
        let members = dependency_cycle_members(&graph);
        for node in &nodes {
            assert_eq!(
                members.contains(node),
                dependency_cycle_contains(&graph, node),
                "mask {mask}, node {node:?}"
            );
        }
    }
}

#[test]
fn cycle_query_handles_long_chains_and_excludes_nodes_only_leading_to_cycles() {
    let node = |index| TaskRef {
        path: PathBuf::from("chain.plumb"),
        id: Some(format!("task-{index}")),
    };
    let mut graph = (0..20_000)
        .map(|index| (node(index), vec![node(index + 1)]))
        .collect::<HashMap<_, _>>();
    assert!(!dependency_cycle_contains(&graph, &node(0)));
    graph.insert(node(20_000), vec![node(19_999)]);
    assert!(!dependency_cycle_contains(&graph, &node(0)));
    assert!(dependency_cycle_contains(&graph, &node(19_999)));
    graph.insert(node(20_000), vec![node(0)]);
    assert!(dependency_cycle_contains(&graph, &node(0)));
    assert_eq!(dependency_cycle_members(&graph).len(), 20_001);
}

#[test]
#[ignore = "manual release profile; measures all task targets in one open document"]
fn profile_open_task_target_resolution() {
    for count in [1_000, 2_000] {
        let mut source = String::new();
        for index in 0..count {
            source.push_str(&format!("`- Task {index}\n `+ task\n `@ task-{index}\n\n"));
        }
        let mut workspace = Workspace::new();
        workspace.open_document("tasks.plumb", 1, source);
        let targets = (0..count)
            .map(|index| TaskReferenceTarget::Internal {
                id: format!("task-{index}"),
            })
            .collect::<Vec<_>>();
        let mut samples = Vec::new();
        for iteration in 0..12 {
            let start = std::time::Instant::now();
            for target in &targets {
                let result = workspace
                    .resolve_task_target(Path::new("tasks.plumb"), std::hint::black_box(target))
                    .unwrap();
                assert!(matches!(result, TaskTargetResolution::Task { .. }));
                std::hint::black_box(result);
            }
            let elapsed = start.elapsed();
            if iteration == 0 {
                eprintln!(
                    "open_task_targets: count={count} cold_batch_including_index={elapsed:?}"
                );
            }
            if iteration >= 2 {
                samples.push(elapsed);
            }
        }
        samples.sort();
        eprintln!(
            "open_task_targets: count={count} samples=10 median={:?}",
            samples[5]
        );
    }
}

#[test]
fn task_target_lookup_does_not_decode_unrelated_persistent_tasks() {
    let store = SqliteSemanticStore::open_in_memory().unwrap();
    let mut workspace = Workspace::with_sqlite_store(store.clone());
    workspace
        .insert_disk(
            "target.plumb",
            1,
            "`- Target\n `+ task\n `@ target\n\n`- Unrelated\n `+ task\n `@ unrelated\n",
        )
        .unwrap();
    store
        .execute_batch_for_test("UPDATE tasks SET record = X'FF' WHERE start <> 0")
        .unwrap();
    let resolved = workspace
        .resolve_task_target(
            Path::new("source.plumb"),
            &TaskReferenceTarget::External {
                path: "target.plumb".to_owned(),
                id: "target".to_owned(),
            },
        )
        .unwrap();
    assert!(matches!(resolved, TaskTargetResolution::Task { .. }));
    assert!(workspace.tasks_for_path(Path::new("target.plumb")).is_err());
}

#[test]
fn diagnostic_context_builds_persistent_cycles_without_decoding_task_records() {
    let store = SqliteSemanticStore::open_in_memory().unwrap();
    let mut workspace = Workspace::with_sqlite_store(store.clone());
    workspace
        .insert_disk(
            "a.plumb",
            1,
            "`- A\n\n `+ task\n\n `@ a\n\n `= depends b.plumb#b\n",
        )
        .unwrap();
    workspace
        .insert_disk(
            "b.plumb",
            1,
            "`- B\n\n `+ task\n\n `@ b\n\n `= depends a.plumb#a\n",
        )
        .unwrap();
    store
        .execute_batch_for_test(
            "UPDATE tasks SET record = X'FF'; UPDATE anchors SET record = X'FF';",
        )
        .unwrap();

    let context = workspace.diagnostic_context().unwrap();
    assert!(dependency_cycle_contains(
        &context.task_dependency_graph,
        &TaskRef {
            path: PathBuf::from("a.plumb"),
            id: Some("a".to_string()),
        }
    ));
    assert!(workspace.all_tasks().is_err());
}

#[test]
fn diagnostic_context_obeys_open_document_dependency_overlay() {
    let store = SqliteSemanticStore::open_in_memory().unwrap();
    let mut workspace = Workspace::with_sqlite_store(store);
    workspace
        .insert_disk(
            "a.plumb",
            1,
            "`- A\n\n `+ task\n\n `@ a\n\n `= depends b.plumb#b\n",
        )
        .unwrap();
    workspace
        .insert_disk(
            "b.plumb",
            1,
            "`- B\n\n `+ task\n\n `@ b\n\n `= depends a.plumb#a\n",
        )
        .unwrap();
    let task_a = TaskRef {
        path: PathBuf::from("a.plumb"),
        id: Some("a".to_string()),
    };
    assert!(dependency_cycle_contains(
        &workspace
            .diagnostic_context()
            .unwrap()
            .task_dependency_graph,
        &task_a,
    ));

    workspace.open_document("b.plumb", 2, "`- B\n\n `+ task\n\n `@ b\n");
    assert!(!dependency_cycle_contains(
        &workspace
            .diagnostic_context()
            .unwrap()
            .task_dependency_graph,
        &task_a,
    ));
}

#[test]
fn task_status_operation_is_guarded_and_formats_the_affected_block() {
    let mut workspace = Workspace::new();
    let source = "`- Write parser\n\n `+ task\n\n `@ write\n\n `= due 2026-07-21T09:00:00Z\n";
    workspace.insert("tasks.plumb", 7, source);

    let edit = workspace
        .set_task_status_by_id(
            "tasks.plumb",
            "write",
            TaskStatus::Done,
            "2026-07-20T12:00:00+08:00",
        )
        .unwrap();
    let document = &edit.document_changes[0];
    assert_eq!(document.expected_revision, 7);
    assert_eq!(document.edits.len(), 1);
    let operation = &document.edits[0];
    let mut edited = source.to_string();
    edited.replace_range(operation.range.clone(), &operation.new_text);
    assert!(edited.contains("`@ write"));
    assert!(edited.contains("2026-07-21T09:00:00Z"));
    assert!(edited.contains("2026-07-20T12:00:00+08:00"));
    assert_eq!(plumb_format::format(&edited).unwrap(), edited);
}

#[test]
fn task_status_targets_an_explicitly_anchored_nested_task() {
    let source = "`- MJCF in, USD out solver\n\n `+ task\n\n `@ task-f81deb18\n\n `= created 2026-05-24T02:35:50Z\n\n `- 刚体版本\n\n  `+ task\n\n  `@ task-9d49eb30\n\n  `= created 2026-05-24T02:35:32Z\n  `= done 2026-05-26T01:43:39Z\n\n `- parse MJCF\n\n  `+ task\n\n  `@ task-c2cf5756\n\n  `= created 2026-05-27T13:03:04Z\n\n `- solver with passive joint\n\n  `+ task\n\n  `@ task-99e28dad\n\n  `= created 2026-05-27T13:02:45Z\n";
    let mut workspace = Workspace::new();
    workspace.insert("embodied-intelligence.plumb", 12, source);

    let operation = workspace
        .set_task_status(
            "embodied-intelligence.plumb",
            source.find("parse MJCF").unwrap(),
            TaskStatus::Done,
            "2026-07-22T22:41:21+08:00",
        )
        .unwrap();
    let edit = &operation.document_changes[0].edits[0];
    let mut edited = source.to_string();
    edited.replace_range(edit.range.clone(), &edit.new_text);

    assert!(edited.contains("`@ task-c2cf5756"));
    assert!(edited.contains("2026-07-22T22:41:21+08:00"));
    assert_eq!(edited.matches("2026-07-22T22:41:21+08:00").count(), 1);
    assert_eq!(plumb_format::format(&edited).unwrap(), edited);
}

#[test]
fn task_status_formats_multiline_attributes_with_a_long_head() {
    let source = "`- `->{{如何在 nix 中检查 IFD} {如何在 nix 中检查 IFD.plumb}}\n\n `+ task\n\n `= created 2026-07-21T14:37:59+08:00\n";
    assert_eq!(plumb_format::format(source).unwrap(), source);
    let mut workspace = Workspace::new();
    workspace.insert("closed.plumb", 8, source);

    let operation = workspace
        .set_task_status(
            "closed.plumb",
            source.find("检查 IFD").unwrap(),
            TaskStatus::Done,
            "2026-07-21T21:52:24+08:00",
        )
        .unwrap();
    let edit = &operation.document_changes[0].edits[0];
    let mut edited = source.to_string();
    edited.replace_range(edit.range.clone(), &edit.new_text);

    assert_eq!(
            edited,
            "`- `->{{如何在 nix 中检查 IFD} {如何在 nix 中检查 IFD.plumb}}\n\n `+ task\n\n `= created 2026-07-21T14:37:59+08:00\n `= done    2026-07-21T21:52:24+08:00\n"
        );
    assert_eq!(plumb_format::format(&edited).unwrap(), edited);
}

#[test]
fn task_status_formats_the_complete_owner_subtree() {
    let source = "`- Parent\n\n `+ task\n\n `@ parent\n\n `- Child\n\n`# Following\n";
    let mut workspace = Workspace::new();
    workspace.insert("tasks.plumb", 9, source);

    let operation = workspace
        .set_task_status_by_id(
            "tasks.plumb",
            "parent",
            TaskStatus::Done,
            "2026-07-21T22:00:00+08:00",
        )
        .unwrap();
    let edited = apply_single_edit(source, &operation);

    assert!(edited.contains("`@ parent"));
    assert!(edited.contains("`= done 2026-07-21T22:00:00+08:00\n"));
    assert!(edited.contains("\n `- Child\n\n`# Following"));
    assert_eq!(plumb_format::format(&edited).unwrap(), edited);
}

#[test]
fn task_authoring_accepts_hash_and_explicit_sections() {
    for source in ["`# Section\n\n Body\n", "`- Section\n `+ section\n\n Body\n"] {
        let mut workspace = Workspace::new();
        workspace.insert("tasks.plumb", 1, source);
        let conversion = workspace.convert_item_to_task("tasks.plumb", source.find("Section").unwrap(), "2026-10-23T09:00:00+08:00").unwrap();
        let edited = apply_single_edit(source, &conversion);
        workspace.insert("tasks.plumb", 2, &edited);
        let output = workspace.documents.get(&normalize(Path::new("tasks.plumb"))).unwrap().current.as_ref().unwrap();
        assert_eq!(output.output.tasks().tasks.len(), 1);
        assert_eq!(output.output.headings().headings.len(), 1);
        assert!(output.output.lists().groups.is_empty());
        assert!(edited.contains(" Body"));
    }
}

#[test]
fn task_authoring_operations_convert_items_and_add_created() {
    let source = "`- Outer\n\n `@ outer\n\n `+ keep\n\n `- Nested\n\n`- Closed\n\n `+ task\n\n `@ closed\n\n `= done 2026-07-20T09:00:00Z\n\n`- Existing\n\n `+ task\n\n `@ existing\n\n `= created 2026-07-19T09:00:00Z\n";
    let mut workspace = Workspace::new();
    workspace.insert("tasks.plumb", 7, source);
    let timestamp = "2026-07-20T10:00:00+08:00";

    let nested_offset = source.find("Nested").unwrap();
    let conversion = workspace
        .convert_item_to_task("tasks.plumb", nested_offset, timestamp)
        .unwrap();
    assert_eq!(conversion.document_changes[0].expected_revision, 7);
    let edit = &conversion.document_changes[0].edits[0];
    let mut converted = source.to_string();
    converted.replace_range(edit.range.clone(), &edit.new_text);
    assert!(
        converted.contains(" `- Nested\n\n  `+ task\n\n  `= created 2026-07-20T10:00:00+08:00\n")
    );

    let outer_conversion = workspace
        .convert_item_to_task("tasks.plumb", source.find("Outer").unwrap(), timestamp)
        .unwrap();
    assert!(
            outer_conversion.document_changes[0].edits[0]
                .new_text
                .contains(
                "`- Outer\n\n `@ outer\n\n `+ keep\n `+ task\n\n `= created 2026-07-20T10:00:00+08:00\n"
            ),
            "{}",
            outer_conversion.document_changes[0].edits[0].new_text
        );

    let closed_offset = source.find("Closed").unwrap();
    let created = workspace
        .add_task_created("tasks.plumb", closed_offset, timestamp)
        .unwrap();
    assert!(created.document_changes[0].edits[0]
        .new_text
        .contains("`= created 2026-07-20T10:00:00+08:00\n"));
    assert_eq!(
        workspace.add_task_created("tasks.plumb", nested_offset, timestamp),
        Err(TaskEditError::TaskNotFound)
    );
    assert_eq!(
        workspace.add_task_created("tasks.plumb", source.find("Existing").unwrap(), timestamp),
        Err(TaskEditError::CreatedAlreadyExists)
    );
}

#[test]
fn task_authoring_operations_use_valid_syntax_while_semantics_are_pending() {
    let timestamp = "2026-07-20T10:00:00+08:00";
    let mut workspace = Workspace::new();
    let list_source = "`- Convert me\n";
    workspace
        .begin_document_revision("tasks.plumb", 1, list_source)
        .unwrap();
    assert!(workspace.get("tasks.plumb").unwrap().current.is_none());
    assert!(workspace
        .convert_item_to_task(
            "tasks.plumb",
            list_source.find("Convert").unwrap(),
            timestamp
        )
        .is_ok());

    let task_source = "`- Add created\n\n `+ task\n\n `@ task\n";
    workspace
        .begin_document_revision("tasks.plumb", 2, task_source)
        .unwrap();
    assert!(workspace
        .add_task_created(
            "tasks.plumb",
            task_source.find("Add created").unwrap(),
            timestamp,
        )
        .is_ok());
}

#[test]
fn authoring_operations_preserve_formatter_fixed_points() {
    let timestamp = "2026-07-21T21:52:24+08:00";

    let conversion_source = "`- Convert me\n  `@ item\n  `+ kind\n";
    let mut conversion_workspace = Workspace::new();
    conversion_workspace.insert("conversion.plumb", 1, conversion_source);
    let conversion = conversion_workspace
        .convert_item_to_task(
            "conversion.plumb",
            conversion_source.find("Convert").unwrap(),
            timestamp,
        )
        .unwrap();
    let converted = apply_single_edit(conversion_source, &conversion);
    assert_eq!(plumb_format::format(&converted).unwrap(), converted);

    let created_source = "`- Add created\n\n `+ task\n\n `@ created\n";
    let mut created_workspace = Workspace::new();
    created_workspace.insert("created.plumb", 2, created_source);
    let created = created_workspace
        .add_task_created(
            "created.plumb",
            created_source.find("Add created").unwrap(),
            timestamp,
        )
        .unwrap();
    let with_created = apply_single_edit(created_source, &created);
    assert_eq!(plumb_format::format(&with_created).unwrap(), with_created);

    let id_source = "`note Add an explicit identifier\n\n `+ class\n\n `= key value\n";
    let mut id_workspace = Workspace::new();
    id_workspace.insert("id.plumb", 3, id_source);
    let id = id_workspace
        .add_explicit_id("id.plumb", id_source.find("identifier").unwrap())
        .unwrap();
    let with_id = apply_single_edit(id_source, &id);
    assert_eq!(plumb_format::format(&with_id).unwrap(), with_id);

    let metadata_source = "`# Section\n";
    let mut metadata_workspace = Workspace::new();
    metadata_workspace.insert("metadata.plumb", 4, metadata_source);
    let metadata = metadata_workspace
        .insert_metadata("metadata.plumb", 0, "metadata", timestamp)
        .unwrap();
    let with_metadata = apply_single_edit(metadata_source, &metadata);
    assert_eq!(plumb_format::format(&with_metadata).unwrap(), with_metadata);
}

#[test]
fn add_explicit_id_targets_the_deepest_block_and_generates_unique_slugs() {
    let source = "`# Hello, World!\n\n `+ keep\n\n`node Outer\n\n `child Nested title\n\n`text\"\n raw\n\n`note Multiline attrs\n\n `+ keep\n\n`other Existing\n\n `@ hello-world\n\n`# Hello, World!\n";
    let mut workspace = Workspace::new();
    workspace.insert("note.plumb", 7, source);

    let heading = workspace
        .add_explicit_id("note.plumb", source.find("Hello, World!").unwrap())
        .unwrap();
    assert_eq!(heading.document_changes[0].expected_revision, 7);
    let applied = |operation: &WorkspaceEdit| {
        let edit = &operation.document_changes[0].edits[0];
        let mut edited = source.to_string();
        edited.replace_range(edit.range.clone(), &edit.new_text);
        edited
    };
    // The id is inserted next to the head, before existing facets.
    assert!(
        applied(&heading).starts_with("`# Hello, World!\n\n `@ hello-world-2\n\n `+ keep\n"),
        "{}",
        applied(&heading)
    );

    let nested = workspace
        .add_explicit_id("note.plumb", source.find("Nested title").unwrap())
        .unwrap();
    assert!(applied(&nested).contains("`child Nested title\n\n  `@ nested-title\n"), "{}", applied(&nested));

    let sibling_boundary = workspace
        .add_explicit_id("note.plumb", source.find("`node").unwrap())
        .unwrap();
    assert!(applied(&sibling_boundary).contains("`node Outer\n\n `@ outer\n"), "{}", applied(&sibling_boundary));

    assert_eq!(
        workspace.add_explicit_id("note.plumb", source.find("raw").unwrap()),
        Err(ExplicitIdError::BlockNotFound)
    );

    let multiline = workspace
        .add_explicit_id("note.plumb", source.find("Multiline attrs").unwrap())
        .unwrap();
    assert!(
        applied(&multiline).contains("`note Multiline attrs\n\n `@ multiline-attrs\n\n `+ keep\n"),
        "{}",
        applied(&multiline)
    );

    for operation in [&heading, &nested, &sibling_boundary, &multiline] {
        let edit = &operation.document_changes[0].edits[0];
        let mut edited = source.to_string();
        edited.replace_range(edit.range.clone(), &edit.new_text);
        let parsed = parse(&edited);
        assert!(parsed.is_valid(), "{edited}\n{:?}", parsed.diagnostics);
        assert!(!analyze_document(
            parsed
                .valid_syntax()
                .expect("semantic analysis requires valid syntax")
        )
        .anchors()
        .is_empty());
    }

    assert_eq!(
        workspace.add_explicit_id("note.plumb", source.find("Existing").unwrap()),
        Err(ExplicitIdError::IdAlreadyExists)
    );
}

#[test]
fn add_explicit_id_requires_a_valid_marked_block() {
    let mut workspace = Workspace::new();
    workspace.insert("plain.plumb", 1, "Plain paragraph\n");
    workspace.insert("raw.plumb", 1, "`\"\n raw\n");
    workspace.insert("invalid.plumb", 2, "`broken{\n");

    assert_eq!(
        workspace.add_explicit_id("plain.plumb", 2),
        Err(ExplicitIdError::BlockNotFound)
    );
    assert_eq!(
        workspace.add_explicit_id("raw.plumb", 4),
        Err(ExplicitIdError::BlockNotFound)
    );
    assert_eq!(
        workspace.add_explicit_id("invalid.plumb", 2),
        Err(ExplicitIdError::StaleOrInvalidDocument)
    );
    assert_eq!(
        workspace.add_explicit_id("missing.plumb", 0),
        Err(ExplicitIdError::StaleOrInvalidDocument)
    );
}

#[test]
fn task_status_cursor_falls_back_from_closed_child_to_open_parent() {
    let mut workspace = Workspace::new();
    let source =
            "`- Outer\n\n `+ task\n\n `@ outer\n\n  `- Inner\n\n   `+ task\n\n   `@ inner\n\n   `= done 2026-07-20T09:00:00Z\n";
    workspace.insert("tasks.plumb", 3, source);
    let tasks = &workspace
        .get("tasks.plumb")
        .unwrap()
        .current
        .as_ref()
        .unwrap()
        .output
        .tasks()
        .tasks;
    let edit = workspace
        .set_task_status(
            "tasks.plumb",
            source.find("Inner").unwrap(),
            TaskStatus::Done,
            "2026-07-20T12:00:00Z",
        )
        .unwrap();
    assert_eq!(edit.document_changes[0].edits.len(), 1);
    let operation = &edit.document_changes[0].edits[0];
    assert!(operation.range.start <= tasks.get(0).unwrap().range.start);
    assert!(operation.range.end >= tasks.get(0).unwrap().range.end);
    assert_ne!(
        operation.range.start,
        tasks.get(1).unwrap().attribute_insert
    );
    let mut edited = source.to_string();
    edited.replace_range(operation.range.clone(), &operation.new_text);
    assert!(edited.contains("`@ outer"));
    assert!(edited.contains("`= done 2026-07-20T12:00:00Z\n"));
    assert_eq!(edited.matches("`= done 2026-07-20T09:00:00Z\n").count(), 1);
    assert!(matches!(
        workspace.set_task_status_by_id(
            "tasks.plumb",
            "inner",
            TaskStatus::Done,
            "2026-07-20T12:00:00Z",
        ),
        Err(WorkspaceOperationError::Operation(
            TaskEditError::TaskAlreadyClosed
        ))
    ));
}

#[test]
fn task_status_operation_rejects_closed_blocked_and_recurring_tasks() {
    let mut workspace = Workspace::new();
    workspace.insert(
            "tasks.plumb",
            1,
            "`- Blocker\n\n `+ task\n\n `@ blocker\n\n`- Blocked\n\n `+ task\n\n `@ blocked\n\n `= depends #blocker\n\n`- Closed\n\n `+ task\n\n `@ closed\n\n `= done 2026-07-20T09:00:00Z\n\n`- Recurring\n\n `+ task\n\n `@ recur\n\n `= due 2026-07-21T09:00:00Z\n `= recur P1D\n",
        );
    let timestamp = "2026-07-20T12:00:00Z";
    let source = workspace.get("tasks.plumb").unwrap().parsed.source();
    assert!(matches!(
        workspace.set_task_status(
            "tasks.plumb",
            source.find("Blocked").unwrap(),
            TaskStatus::Done,
            timestamp,
        ),
        Err(WorkspaceOperationError::Operation(
            TaskEditError::TaskBlocked
        ))
    ));
    assert!(workspace
        .set_task_status(
            "tasks.plumb",
            source.find("Blocked").unwrap(),
            TaskStatus::Canceled,
            timestamp,
        )
        .is_ok());
    assert!(matches!(
        workspace.set_task_status(
            "tasks.plumb",
            source.find("Closed").unwrap(),
            TaskStatus::Canceled,
            timestamp,
        ),
        Err(WorkspaceOperationError::Operation(
            TaskEditError::TaskAlreadyClosed
        ))
    ));
    assert!(workspace
        .set_task_status(
            "tasks.plumb",
            source.find("Recurring").unwrap(),
            TaskStatus::Done,
            timestamp,
        )
        .is_ok());
}

#[test]
fn recurring_task_status_advances_and_clones_the_task_losslessly() {
    let mut workspace = Workspace::new();
    let source = "`- Monthly review\n\n `+ task\n\n `- daily\n\n `= due 2026-01-31T09:00:00+08:00\n `= wait 2026-01-30T09:00:00+08:00\n `= recur P1M\n `= focused 2026-01-25T09:00:00+08:00--\n\n `note Keep details\n\n `- Nested\n\n  `+ task\n\n  `@ nested\n\n  `= done 2026-01-20T09:00:00+08:00\n";
    workspace.insert("tasks.plumb", 4, source);

    let edit = workspace
        .set_task_status(
            "tasks.plumb",
            source.find("Nested").unwrap(),
            TaskStatus::Done,
            "2026-01-31T10:00:00+08:00",
        )
        .unwrap();
    let mut edits = edit.document_changes[0].edits.clone();
    assert_eq!(edits.len(), 1);
    edits.sort_by_key(|edit| std::cmp::Reverse(edit.range.start));
    let mut edited = source.to_string();
    for edit in edits {
        edited.replace_range(edit.range, &edit.new_text);
    }

    // The generated id sits next to the head and the closure field joins the
    // existing property run.
    assert!(
        edited.starts_with("`- Monthly review\n\n `@ monthly-review-2026-01-31\n\n `+ task\n"),
        "{edited}"
    );
    assert!(
        edited.contains("`= focused 2026-01-25T09:00:00+08:00--2026-01-31T10:00:00+08:00\n `= done 2026-01-31T10:00:00+08:00\n"),
        "{edited}"
    );
    assert!(edited.contains("`- Monthly review\n\n `@ monthly-review-2026-02-28\n\n `+ task\n"), "{edited}");
    assert!(edited.contains("`@ monthly-review-2026-02-28"));
    assert!(edited.contains("`= created 2026-01-31T10:00:00+08:00\n"));
    assert!(edited.contains("2026-02-28T09:00:00+08:00"));
    assert!(edited.contains("#monthly-review-2026-01-31"));
    // The closed instance keeps its focus history; the next instance does not
    // inherit it.
    assert_eq!(
        edited
            .matches("`= focused 2026-01-25T09:00:00+08:00--")
            .count(),
        1
    );
    assert_eq!(edited.matches("nested").count(), 1);
    assert_eq!(
        edited
            .matches("`= done 2026-01-20T09:00:00+08:00\n")
            .count(),
        1
    );
    let parsed = parse(&edited);
    assert!(parsed.is_valid(), "{}\n{:?}", edited, parsed.diagnostics);
    let output = analyze_document(
        parsed
            .valid_syntax()
            .expect("semantic analysis requires valid syntax"),
    );
    assert_eq!(output.tasks().tasks.len(), 4);
    assert_eq!(
        output.tasks().tasks.get(2).unwrap().state(),
        TaskState::Open
    );
}

#[test]
fn recurring_task_clone_preserves_crlf_and_nested_base_indent() {
    let source = "`node Parent\r\n\r\n `- Weekly review\r\n\r\n  `+ task\r\n\r\n  `= due 2026-07-20T09:00:00+08:00\r\n  `= recur P1W\r\n";
    let mut workspace = Workspace::new();
    workspace.insert("tasks.plumb", 5, source);
    let task = &workspace
        .get("tasks.plumb")
        .unwrap()
        .current
        .as_ref()
        .unwrap()
        .output
        .tasks()
        .tasks
        .get(0)
        .unwrap();
    let line_start = source[..task.range.start]
        .rfind('\n')
        .map_or(0, |offset| offset + 1);
    assert_eq!(&source[line_start..task.range.start], " ");

    let edit = workspace
        .set_task_status(
            "tasks.plumb",
            source.find("Weekly review").unwrap(),
            TaskStatus::Done,
            "2026-07-20T10:00:00+08:00",
        )
        .unwrap();
    assert_eq!(edit.document_changes[0].edits.len(), 1);
    let replacement = &edit.document_changes[0].edits[0].new_text;
    assert!(replacement.starts_with("`-"), "{replacement:?}");
    assert!(
        replacement.contains("\r\n\r\n  `+ task\r\n"),
        "{replacement:?}"
    );
    assert!(!replacement.starts_with("\r\n"));
    assert!(!replacement.replace("\r\n", "").contains('\n'));

    let mut edits = edit.document_changes[0].edits.clone();
    edits.sort_by_key(|edit| std::cmp::Reverse(edit.range.start));
    let mut edited = source.to_string();
    for edit in edits {
        edited.replace_range(edit.range, &edit.new_text);
    }
    assert!(
        edited.contains("`node Parent\r\n\r\n `- Weekly review"),
        "{edited:?}"
    );
    let parsed = parse(&edited);
    assert!(parsed.is_valid(), "{edited:?}\n{:?}", parsed.diagnostics);
    assert!(!edited.contains("\r\n\r\n\r\n"));
}

#[test]
fn recurring_task_completion_preserves_canonical_layout() {
    let source = "`# 饮食相关任务\n\n`- 控制饮食\n\n `+ task\n\n `@ 控制饮食-2026-07-20\n\n `= priority -5\n `= created 2026-07-20T01:06:48+08:00\n `= due 2026-07-20T23:59:59+08:00\n `= wait 2026-07-20T00:00:00+08:00\n `= recur P1D\n `= prev #控制饮食-2026-07-19\n\n`# 锻炼相关任务\n";
    assert_eq!(plumb_format::format(source).unwrap(), source);
    let mut workspace = Workspace::new();
    workspace.insert("减肥.plumb", 6, source);

    let operation = workspace
        .set_task_status_by_id(
            "减肥.plumb",
            "控制饮食-2026-07-20",
            TaskStatus::Done,
            "2026-07-21T18:01:12+08:00",
        )
        .unwrap();
    assert_eq!(operation.document_changes[0].edits.len(), 1);
    let edit = &operation.document_changes[0].edits[0];
    let mut edited = source.to_string();
    edited.replace_range(edit.range.clone(), &edit.new_text);

    assert!(edited.contains("2026-07-21T18:01:12+08:00"));
    assert!(edited.contains("#控制饮食-2026-07-20"), "{edited}");
    assert!(edited.contains("`# 锻炼相关任务"));
    assert_eq!(edited.matches("`= priority -5\n").count(), 2);
    assert_eq!(plumb_format::format(&edited).unwrap(), edited);
}

/// Canonical formatting, strict validity, green/materialized parity and fresh
/// semantic agreement for an edited task document.
fn assert_focus_edit_parity(edited: &str) {
    assert_eq!(plumb_format::format(edited).unwrap(), edited, "{edited}");
    let parsed = parse(edited);
    assert!(parsed.is_valid(), "{edited}\n{:?}", parsed.diagnostics);
    let mut workspace = Workspace::new();
    workspace.insert("parity.plumb", 1, edited);
    let entry = workspace.get("parity.plumb").unwrap();
    assert_eq!(
        entry.parsed.green().materialize(),
        plumb_syntax::parse(edited),
        "green/materialized parity\n{edited}"
    );
    let fresh = analyze_document(plumb_syntax::parse(edited).valid_syntax().unwrap());
    let stored = &entry.current.as_ref().unwrap().output;
    assert_eq!(
        stored.tasks().tasks.iter().collect::<Vec<_>>(),
        fresh.tasks().tasks.iter().collect::<Vec<_>>(),
        "workspace analysis must match fresh semantics\n{edited}"
    );
}

#[test]
fn focus_task_writes_a_single_open_interval() {
    // No explicit id: the offset locator must still find the task.
    let source = "`- Write parser\n\n `+ task\n\n `= created 2026-09-19T09:00:00+08:00\n";
    assert_eq!(plumb_format::format(source).unwrap(), source);
    let mut workspace = Workspace::new();
    workspace.insert("tasks.plumb", 7, source);

    let edit = workspace
        .focus_task(
            "tasks.plumb",
            source.find("Write parser").unwrap(),
            "2026-09-20T09:00:00+08:00",
        )
        .unwrap();
    assert_eq!(edit.document_changes[0].expected_revision, 7);
    let edited = apply_single_edit(source, &edit);
    assert!(
        edited.contains("`= focused 2026-09-20T09:00:00+08:00--\n"),
        "{edited}"
    );
    assert!(
        edited.contains("`= created 2026-09-19T09:00:00+08:00\n"),
        "{edited}"
    );
    assert_focus_edit_parity(&edited);
}

#[test]
fn focus_task_is_idempotent_when_already_focused() {
    let source = "`- Write parser\n\n `+ task\n\n `@ write\n\n `= focused 2026-09-20T09:00:00+08:00--\n";
    assert_eq!(plumb_format::format(source).unwrap(), source);
    let mut workspace = Workspace::new();
    workspace.insert("tasks.plumb", 7, source);

    let edit = workspace
        .focus_task_by_id("tasks.plumb", "write", "2026-09-20T12:00:00+08:00")
        .unwrap();
    assert_eq!(edit.document_changes.len(), 1);
    assert_eq!(edit.document_changes[0].expected_revision, 7);
    assert!(edit.document_changes[0].edits.is_empty());
    assert!(workspace
        .get("tasks.plumb")
        .unwrap()
        .parsed
        .source()
        .contains("`= focused 2026-09-20T09:00:00+08:00--\n"));
}

#[test]
fn focus_task_appends_to_finished_history_and_promotes_it_to_a_list() {
    let scalar = "`- Review\n\n `+ task\n\n `@ review\n\n `= focused 2026-09-20T09:00:00+08:00--2026-09-20T11:00:00+08:00\n";
    assert_eq!(plumb_format::format(scalar).unwrap(), scalar);
    let mut workspace = Workspace::new();
    workspace.insert("tasks.plumb", 3, scalar);
    let edit = workspace
        .focus_task_by_id("tasks.plumb", "review", "2026-09-20T14:00:00+08:00")
        .unwrap();
    let edited = apply_single_edit(scalar, &edit);
    assert!(
            edited.contains(
                "`= focused\n\n  `- 2026-09-20T09:00:00+08:00--2026-09-20T11:00:00+08:00\n  `- 2026-09-20T14:00:00+08:00--\n"
            ),
            "{edited}"
        );
    assert_focus_edit_parity(&edited);

    let listed = "`- Review\n\n `+ task\n\n `@ review\n\n `= focused\n\n  `- 2026-09-20T09:00:00+08:00--2026-09-20T11:00:00+08:00\n";
    assert_eq!(plumb_format::format(listed).unwrap(), listed);
    let mut workspace = Workspace::new();
    workspace.insert("tasks.plumb", 3, listed);
    let edit = workspace
        .focus_task_by_id("tasks.plumb", "review", "2026-09-20T14:00:00+08:00")
        .unwrap();
    let edited = apply_single_edit(listed, &edit);
    assert!(
            edited.contains(
                "`= focused\n\n  `- 2026-09-20T09:00:00+08:00--2026-09-20T11:00:00+08:00\n  `- 2026-09-20T14:00:00+08:00--\n"
            ),
            "{edited}"
        );
    assert_focus_edit_parity(&edited);
}

#[test]
fn unfocus_task_closes_the_open_interval_with_the_given_timestamp() {
    let source = "`- Write parser\n\n `+ task\n\n `@ write\n\n `= focused 2026-09-20T09:00:00+08:00--\n";
    assert_eq!(plumb_format::format(source).unwrap(), source);
    let mut workspace = Workspace::new();
    workspace.insert("tasks.plumb", 4, source);
    let edit = workspace
        .unfocus_task(
            "tasks.plumb",
            source.find("Write parser").unwrap(),
            "2026-09-20T11:30:00+08:00",
        )
        .unwrap();
    assert_eq!(edit.document_changes[0].expected_revision, 4);
    let edited = apply_single_edit(source, &edit);
    assert!(
        edited.contains("`= focused 2026-09-20T09:00:00+08:00--2026-09-20T11:30:00+08:00\n"),
        "{edited}"
    );
    assert_focus_edit_parity(&edited);

    let listed = "`- Review\n\n `+ task\n\n `@ review\n\n `= focused\n\n  `- 2026-09-20T09:00:00+08:00--2026-09-20T10:00:00+08:00\n  `- 2026-09-20T14:00:00+08:00--\n";
    assert_eq!(plumb_format::format(listed).unwrap(), listed);
    let mut workspace = Workspace::new();
    workspace.insert("tasks.plumb", 4, listed);
    let edit = workspace
        .unfocus_task_by_id("tasks.plumb", "review", "2026-09-20T15:00:00+08:00")
        .unwrap();
    let edited = apply_single_edit(listed, &edit);
    assert!(
        edited.contains("`- 2026-09-20T09:00:00+08:00--2026-09-20T10:00:00+08:00\n"),
        "{edited}"
    );
    assert!(
        edited.contains("`- 2026-09-20T14:00:00+08:00--2026-09-20T15:00:00+08:00\n"),
        "{edited}"
    );
    assert_focus_edit_parity(&edited);
}

#[test]
fn unfocus_task_closes_a_closed_tasks_open_interval() {
    // A hand-edited closed task may keep an open interval; an explicit unfocus
    // still ends it, while the closure fields stay untouched.
    let source = "`- Closed\n\n `+ task\n\n `@ closed\n\n `= done 2026-09-20T09:00:00+08:00\n `= focused 2026-09-20T10:00:00+08:00--\n";
    assert_eq!(plumb_format::format(source).unwrap(), source);
    let mut workspace = Workspace::new();
    workspace.insert("tasks.plumb", 5, source);
    let edit = workspace
        .unfocus_task(
            "tasks.plumb",
            source.find("Closed").unwrap(),
            "2026-09-20T11:00:00+08:00",
        )
        .unwrap();
    let edited = apply_single_edit(source, &edit);
    assert!(
        edited.contains("`= focused 2026-09-20T10:00:00+08:00--2026-09-20T11:00:00+08:00\n"),
        "{edited}"
    );
    assert!(edited.contains("`= done"), "{edited}");
    assert_focus_edit_parity(&edited);
}

#[test]
fn unfocus_task_is_idempotent_without_an_open_interval() {
    for source in [
        "`- Write parser\n\n `+ task\n\n `@ write\n\n `= focused 2026-09-20T09:00:00+08:00--2026-09-20T11:00:00+08:00\n",
        "`- Write parser\n\n `+ task\n\n `@ write\n",
    ] {
        let mut workspace = Workspace::new();
        workspace.insert("tasks.plumb", 4, source);
        let edit = workspace
            .unfocus_task_by_id("tasks.plumb", "write", "2026-09-20T12:00:00+08:00")
            .unwrap();
        assert_eq!(edit.document_changes.len(), 1);
        assert_eq!(edit.document_changes[0].expected_revision, 4);
        assert!(edit.document_changes[0].edits.is_empty(), "{source}");
    }
}

#[test]
fn focus_task_rejects_closed_tasks_and_non_rfc3339_timestamps() {
    let source = "`- Closed\n\n `+ task\n\n `@ closed\n\n `= done 2026-09-20T09:00:00+08:00\n";
    assert_eq!(plumb_format::format(source).unwrap(), source);
    let mut workspace = Workspace::new();
    workspace.insert("tasks.plumb", 2, source);

    assert!(matches!(
        workspace.focus_task(
            "tasks.plumb",
            source.find("Closed").unwrap(),
            "2026-09-20T12:00:00+08:00"
        ),
        Err(WorkspaceOperationError::Operation(
            TaskEditError::TaskAlreadyClosed
        ))
    ));
    assert!(matches!(
        workspace.focus_task_by_id("tasks.plumb", "closed", "2026-09-20T12:00:00+08:00"),
        Err(WorkspaceOperationError::Operation(
            TaskEditError::TaskAlreadyClosed
        ))
    ));
    assert!(matches!(
        workspace.focus_task_by_id("tasks.plumb", "closed", "tomorrow"),
        Err(WorkspaceOperationError::Operation(
            TaskEditError::InvalidTimestamp
        ))
    ));
    assert!(matches!(
        workspace.unfocus_task_by_id("tasks.plumb", "closed", "2026-09-20T12:00:00"),
        Err(WorkspaceOperationError::Operation(
            TaskEditError::InvalidTimestamp
        ))
    ));
}

#[test]
fn focus_task_allows_waiting_and_blocked_open_tasks() {
    let source = "`- Blocker\n\n `+ task\n\n `@ blocker\n\n`- Waiting\n\n `+ task\n\n `@ waiting\n\n `= wait 2026-10-01T09:00:00+08:00\n\n`- Blocked\n\n `+ task\n\n `@ blocked\n\n `= depends #blocker\n";
    assert_eq!(plumb_format::format(source).unwrap(), source);
    for id in ["waiting", "blocked"] {
        let mut workspace = Workspace::new();
        workspace.insert("tasks.plumb", 3, source);
        let edit = workspace
            .focus_task_by_id("tasks.plumb", id, "2026-09-20T09:00:00+08:00")
            .unwrap();
        let edited = apply_single_edit(source, &edit);
        assert!(
            edited.contains("`= focused 2026-09-20T09:00:00+08:00--\n"),
            "{id}: {edited}"
        );
        assert_focus_edit_parity(&edited);
    }
}

#[test]
fn focus_edit_preserves_unrelated_declarations_body_and_subtasks() {
    let source = "`- Parent\n\n `+ task\n\n `@ parent\n\n `= created 2026-09-01T09:00:00+08:00\n `= priority 3\n\n `note Keep this body\n\n `- Child\n\n  `+ task\n\n  `@ child\n\n  `= done 2026-09-02T09:00:00+08:00\n";
    assert_eq!(plumb_format::format(source).unwrap(), source);
    let mut workspace = Workspace::new();
    workspace.insert("tasks.plumb", 4, source);
    let edit = workspace
        .focus_task_by_id("tasks.plumb", "parent", "2026-09-20T09:00:00+08:00")
        .unwrap();
    let edited = apply_single_edit(source, &edit);
    for unchanged in [
        // The new property joins the existing unaligned run without realigning it.
        "`= created 2026-09-01T09:00:00+08:00\n",
        "`= priority 3\n",
        "`= focused 2026-09-20T09:00:00+08:00--\n",
        "`note Keep this body\n",
        "`- Child\n",
        "  `@ child\n",
        "  `= done 2026-09-02T09:00:00+08:00\n",
    ] {
        assert!(edited.contains(unchanged), "{unchanged:?} missing\n{edited}");
    }
    assert_focus_edit_parity(&edited);
}

#[test]
fn focus_operations_are_task_local_and_independent() {
    let source = "`- First\n\n `+ task\n\n `@ first\n\n`- Second\n\n `+ task\n\n `@ second\n";
    assert_eq!(plumb_format::format(source).unwrap(), source);
    let mut workspace = Workspace::new();
    workspace.insert("tasks.plumb", 1, source);
    let focused_first = apply_single_edit(
        source,
        &workspace
            .focus_task_by_id("tasks.plumb", "first", "2026-09-20T09:00:00+08:00")
            .unwrap(),
    );

    let mut workspace = Workspace::new();
    workspace.insert("tasks.plumb", 2, &focused_first);
    let both = apply_single_edit(
        &focused_first,
        &workspace
            .focus_task_by_id("tasks.plumb", "second", "2026-09-20T10:00:00+08:00")
            .unwrap(),
    );
    assert_eq!(both.matches("`= focused ").count(), 2, "{both}");

    // Unfocusing one task leaves the other task's interval untouched.
    let mut workspace = Workspace::new();
    workspace.insert("tasks.plumb", 3, &both);
    let one = apply_single_edit(
        &both,
        &workspace
            .unfocus_task_by_id("tasks.plumb", "first", "2026-09-20T11:00:00+08:00")
            .unwrap(),
    );
    assert!(
        one.contains("`= focused 2026-09-20T09:00:00+08:00--2026-09-20T11:00:00+08:00\n"),
        "{one}"
    );
    assert!(
        one.contains("`= focused 2026-09-20T10:00:00+08:00--\n"),
        "{one}"
    );
    assert_focus_edit_parity(&one);
}

#[test]
fn focus_and_unfocus_reject_invalid_history_without_writing() {
    for source in [
        // end before start
        "`- Bad\n\n `+ task\n\n `@ bad\n\n `= focused 2026-09-20T11:00:00+08:00--2026-09-20T09:00:00+08:00\n",
        // more than one open interval
        "`- Bad\n\n `+ task\n\n `@ bad\n\n `= focused\n\n  `- 2026-09-20T09:00:00+08:00--\n  `- 2026-09-20T10:00:00+08:00--\n",
    ] {
        let mut workspace = Workspace::new();
        workspace.insert("tasks.plumb", 5, source);
        assert!(matches!(
            workspace.focus_task_by_id("tasks.plumb", "bad", "2026-09-20T12:00:00+08:00"),
            Err(WorkspaceOperationError::Operation(
                TaskEditError::InvalidFocusHistory
            ))
        ));
        assert!(matches!(
            workspace.unfocus_task_by_id("tasks.plumb", "bad", "2026-09-20T12:00:00+08:00"),
            Err(WorkspaceOperationError::Operation(
                TaskEditError::InvalidFocusHistory
            ))
        ));
        assert_eq!(
            workspace.get("tasks.plumb").unwrap().parsed.source(),
            source,
            "a rejected operation must not touch the document"
        );
    }
}

#[test]
fn focus_and_unfocus_reject_clock_regression_without_writing() {
    let finished = "`- Review\n\n `+ task\n\n `@ review\n\n `= focused 2026-09-20T09:00:00+08:00--2026-09-20T11:00:00+08:00\n";
    let mut workspace = Workspace::new();
    workspace.insert("tasks.plumb", 6, finished);
    assert!(matches!(
        workspace.focus_task_by_id("tasks.plumb", "review", "2026-09-20T10:00:00+08:00"),
        Err(WorkspaceOperationError::Operation(
            TaskEditError::ClockRegression
        ))
    ));
    assert_eq!(
        workspace.get("tasks.plumb").unwrap().parsed.source(),
        finished
    );

    let open = "`- Review\n\n `+ task\n\n `@ review\n\n `= focused 2026-09-20T09:00:00+08:00--\n";
    let mut workspace = Workspace::new();
    workspace.insert("tasks.plumb", 6, open);
    assert!(matches!(
        workspace.unfocus_task_by_id("tasks.plumb", "review", "2026-09-20T08:00:00+08:00"),
        Err(WorkspaceOperationError::Operation(
            TaskEditError::ClockRegression
        ))
    ));
    assert_eq!(workspace.get("tasks.plumb").unwrap().parsed.source(), open);
    // A zero-length interval and a touching boundary are both accepted.
    let edit = workspace
        .unfocus_task_by_id("tasks.plumb", "review", "2026-09-20T09:00:00+08:00")
        .unwrap();
    assert!(apply_single_edit(open, &edit)
        .contains("`= focused 2026-09-20T09:00:00+08:00--2026-09-20T09:00:00+08:00\n"));
}

#[test]
fn complete_and_cancel_close_focus_in_the_same_revision_edit() {
    let scalar = "`- Ship\n\n `+ task\n\n `@ ship\n\n `= focused 2026-09-20T09:00:00+08:00--\n";
    assert_eq!(plumb_format::format(scalar).unwrap(), scalar);
    for (status, attribute) in [
        (TaskStatus::Done, "done"),
        (TaskStatus::Canceled, "canceled"),
    ] {
        let mut workspace = Workspace::new();
        workspace.insert("tasks.plumb", 8, scalar);
        let edit = workspace
            .set_task_status_by_id("tasks.plumb", "ship", status, "2026-09-20T11:00:00+08:00")
            .unwrap();
        assert_eq!(edit.document_changes.len(), 1);
        assert_eq!(edit.document_changes[0].edits.len(), 1);
        assert_eq!(edit.document_changes[0].expected_revision, 8);
        let edited = apply_single_edit(scalar, &edit);
        assert!(edited.contains(&format!("`= {attribute}")), "{edited}");
        assert!(edited.contains("2026-09-20T11:00:00+08:00"), "{edited}");
        assert!(
            edited.contains("2026-09-20T09:00:00+08:00--2026-09-20T11:00:00+08:00\n"),
            "{edited}"
        );
        let parsed = parse(&edited);
        let output = analyze_document(parsed.valid_syntax().unwrap());
        let task = output.tasks().tasks.iter().next().unwrap();
        assert_eq!(
            task.state(),
            if status == TaskStatus::Done {
                TaskState::Done
            } else {
                TaskState::Canceled
            }
        );
        assert_eq!(
            task.focused.intervals.last().unwrap().end.as_deref(),
            Some("2026-09-20T11:00:00+08:00")
        );
        assert_focus_edit_parity(&edited);
    }

    let listed = "`- Ship\n\n `+ task\n\n `@ ship\n\n `= focused\n\n  `- 2026-09-20T07:00:00+08:00--2026-09-20T08:00:00+08:00\n  `- 2026-09-20T09:00:00+08:00--\n";
    assert_eq!(plumb_format::format(listed).unwrap(), listed);
    let mut workspace = Workspace::new();
    workspace.insert("tasks.plumb", 8, listed);
    let edit = workspace
        .set_task_status_by_id(
            "tasks.plumb",
            "ship",
            TaskStatus::Done,
            "2026-09-20T11:00:00+08:00",
        )
        .unwrap();
    assert_eq!(edit.document_changes[0].edits.len(), 1);
    let edited = apply_single_edit(listed, &edit);
    assert!(
        edited.contains("`- 2026-09-20T09:00:00+08:00--2026-09-20T11:00:00+08:00\n"),
        "{edited}"
    );
    assert!(
        edited.contains("`- 2026-09-20T07:00:00+08:00--2026-09-20T08:00:00+08:00\n"),
        "{edited}"
    );
    assert_focus_edit_parity(&edited);
}

#[test]
fn rejected_completion_leaves_focus_history_untouched() {
    let blocked = "`- Blocker\n\n `+ task\n\n `@ blocker\n\n`- Blocked\n\n `+ task\n\n `@ blocked\n\n `= depends #blocker\n `= focused 2026-09-20T09:00:00+08:00--\n";
    assert_eq!(plumb_format::format(blocked).unwrap(), blocked);
    let mut workspace = Workspace::new();
    workspace.insert("tasks.plumb", 9, blocked);
    assert!(matches!(
        workspace.set_task_status_by_id(
            "tasks.plumb",
            "blocked",
            TaskStatus::Done,
            "2026-09-20T11:00:00+08:00"
        ),
        Err(WorkspaceOperationError::Operation(
            TaskEditError::TaskBlocked
        ))
    ));
    assert_eq!(
        workspace.get("tasks.plumb").unwrap().parsed.source(),
        blocked
    );
    // Cancel is still allowed and closes the interval in the same edit.
    let edit = workspace
        .set_task_status_by_id(
            "tasks.plumb",
            "blocked",
            TaskStatus::Canceled,
            "2026-09-20T11:00:00+08:00",
        )
        .unwrap();
    assert_eq!(edit.document_changes[0].edits.len(), 1);
    let edited = apply_single_edit(blocked, &edit);
    assert!(
        edited.contains("`= focused  2026-09-20T09:00:00+08:00--2026-09-20T11:00:00+08:00\n"),
        "{edited}"
    );

    let open = "`- Ship\n\n `+ task\n\n `@ ship\n\n `= focused 2026-09-20T09:00:00+08:00--\n";
    let mut workspace = Workspace::new();
    workspace.insert("tasks.plumb", 2, open);
    assert!(matches!(
        workspace.set_task_status_by_id(
            "tasks.plumb",
            "ship",
            TaskStatus::Done,
            "2026-09-20T08:00:00+08:00"
        ),
        Err(WorkspaceOperationError::Operation(
            TaskEditError::ClockRegression
        ))
    ));
    assert_eq!(workspace.get("tasks.plumb").unwrap().parsed.source(), open);

    let invalid = "`- Ship\n\n `+ task\n\n `@ ship\n\n `= focused\n\n  `- 2026-09-20T09:00:00+08:00--\n  `- 2026-09-20T10:00:00+08:00--\n";
    let mut workspace = Workspace::new();
    workspace.insert("tasks.plumb", 2, invalid);
    assert!(matches!(
        workspace.set_task_status_by_id(
            "tasks.plumb",
            "ship",
            TaskStatus::Done,
            "2026-09-20T11:00:00+08:00"
        ),
        Err(WorkspaceOperationError::Operation(
            TaskEditError::InvalidFocusHistory
        ))
    ));
    assert_eq!(workspace.get("tasks.plumb").unwrap().parsed.source(), invalid);
}

#[test]
fn recurring_close_keeps_focus_history_and_the_next_instance_has_none() {
    let source = "`- Review\n\n `+ task\n\n `@ review-2026-09-20\n\n `= due 2026-09-20T09:00:00+08:00\n `= recur P1D\n `= focused\n\n  `- 2026-09-19T09:00:00+08:00--2026-09-19T11:00:00+08:00\n  `- 2026-09-20T09:00:00+08:00--\n";
    assert_eq!(plumb_format::format(source).unwrap(), source);
    let mut workspace = Workspace::new();
    workspace.insert("tasks.plumb", 11, source);

    let edit = workspace
        .set_task_status_by_id(
            "tasks.plumb",
            "review-2026-09-20",
            TaskStatus::Done,
            "2026-09-20T12:00:00+08:00",
        )
        .unwrap();
    assert_eq!(edit.document_changes.len(), 1);
    assert_eq!(edit.document_changes[0].edits.len(), 1);
    let edited = apply_single_edit(source, &edit);
    // The closed instance keeps its finished interval and closes the open one.
    assert!(
        edited.contains("`- 2026-09-19T09:00:00+08:00--2026-09-19T11:00:00+08:00\n"),
        "{edited}"
    );
    assert!(
        edited.contains("`- 2026-09-20T09:00:00+08:00--2026-09-20T12:00:00+08:00\n"),
        "{edited}"
    );
    // The next instance carries neither the property nor its history.
    assert_eq!(edited.matches("`= focused").count(), 1, "{edited}");
    assert_eq!(
        edited.matches("2026-09-19T09:00:00+08:00").count(),
        1,
        "{edited}"
    );
    assert!(edited.contains("`@ review-2026-09-21"), "{edited}");
    assert!(
        edited.contains("2026-09-21T09:00:00+08:00"),
        "{edited}"
    );
    let parsed = parse(&edited);
    assert!(parsed.is_valid(), "{edited}\n{:?}", parsed.diagnostics);
    let output = analyze_document(parsed.valid_syntax().unwrap());
    assert_eq!(output.tasks().tasks.iter().count(), 2);
    let instances = output.tasks().tasks.iter().collect::<Vec<_>>();
    assert_eq!(instances[0].state(), TaskState::Done);
    assert!(!instances[0].focused.intervals.is_empty());
    assert_eq!(instances[1].state(), TaskState::Open);
    assert!(!instances[1].focused.present);
    assert_focus_edit_parity(&edited);
}

#[test]
fn inserts_metadata_with_revision_and_escaped_title() {
    let mut workspace = Workspace::new();
    workspace.insert("notes/my`note.plumb", 7, "`# Section\n");

    let edit = workspace
        .insert_metadata(
            "notes/my`note.plumb",
            0,
            "my`note",
            "2026-07-19T12:34:56+08:00",
        )
        .unwrap();

    assert_eq!(edit.document_changes.len(), 1);
    let document = &edit.document_changes[0];
    assert_eq!(document.path, Path::new("notes/my`note.plumb"));
    assert_eq!(document.expected_revision, 7);
    assert_eq!(document.edits[0].range, 0..0);
    assert_eq!(
        document.edits[0].new_text,
        "`= title   my``note\n`= created 2026-07-19T12:34:56+08:00\n\n"
    );
}

#[test]
fn inserts_metadata_title_with_spaces_as_first_rest_value() {
    let mut workspace = Workspace::new();
    workspace.insert("notes/Project Guide.plumb", 8, "");

    let edit = workspace
        .insert_metadata(
            "notes/Project Guide.plumb",
            0,
            "Project Guide",
            "2026-07-19T12:34:56+08:00",
        )
        .unwrap();

    assert_eq!(
        edit.document_changes[0].edits[0].new_text,
        "`= title   Project Guide\n`= created 2026-07-19T12:34:56+08:00\n"
    );
}

#[test]
fn inserts_formatted_metadata_into_an_empty_document() {
    let mut workspace = Workspace::new();
    workspace.insert("notes/empty.plumb", 11, "");

    let edit = workspace
        .insert_metadata("notes/empty.plumb", 0, "empty", "2026-07-22T12:34:56+08:00")
        .unwrap();

    let document = &edit.document_changes[0];
    assert_eq!(document.expected_revision, 11);
    assert_eq!(document.edits[0].range, 0..0);
    assert_eq!(
        document.edits[0].new_text,
        "`= title   empty\n`= created 2026-07-22T12:34:56+08:00\n"
    );
    assert_eq!(
        plumb_format::format(&document.edits[0].new_text).unwrap(),
        document.edits[0].new_text
    );
}

#[test]
fn metadata_insertion_preserves_crlf() {
    let mut workspace = Workspace::new();
    workspace.insert("note.plumb", 1, "First\r\nSecond\r\n");

    let edit = workspace
        .insert_metadata("note.plumb", 0, "note", "2026-07-19T12:34:56+08:00")
        .unwrap();

    assert_eq!(
        edit.document_changes[0].edits[0].new_text,
        "`= title   note\r\n`= created 2026-07-19T12:34:56+08:00\r\n\r\n"
    );
}

#[test]
fn aligns_block_arguments_with_a_guarded_workspace_edit() {
    let source = "`row 名 one\n`row alphabet two\n";
    let mut workspace = Workspace::new();
    workspace.insert("rows.plumb", 7, source);
    let edit = workspace
        .align_block_arguments("rows.plumb", source.find('名').unwrap())
        .unwrap();
    assert_eq!(edit.document_changes[0].expected_revision, 7);
    let aligned = apply_document_edit(source.to_string(), "rows.plumb", 7, edit).unwrap();
    assert_eq!(aligned, "`row 名       one\n`row alphabet two\n");

    workspace.insert("rows.plumb", 8, &aligned);
    assert_eq!(
        workspace.align_block_arguments("rows.plumb", aligned.find('名').unwrap()),
        Err(ArgumentAlignmentError::Unavailable)
    );
}

#[test]
fn metadata_insertion_rejects_existing_or_invalid_metadata_target() {
    let mut workspace = Workspace::new();
    workspace.insert("existing.plumb", 1, "`= title Existing\n");
    assert_eq!(
        workspace.insert_metadata("existing.plumb", 0, "existing", "created"),
        Err(MetadataInsertError::MetadataAlreadyExists)
    );

    workspace.insert("invalid.plumb", 2, "`broken{\n");
    assert_eq!(
        workspace.insert_metadata("invalid.plumb", 0, "invalid", "created"),
        Err(MetadataInsertError::StaleOrInvalidDocument)
    );
    assert_eq!(
        workspace.insert_metadata("missing.plumb", 0, "missing", "created"),
        Err(MetadataInsertError::StaleOrInvalidDocument)
    );
}

#[test]
fn metadata_insertion_requires_cursor_at_document_start() {
    let mut workspace = Workspace::new();
    workspace.insert("doc.plumb", 1, "`# Section\n");
    // Cursor at the very first byte: offered.
    assert!(workspace
        .insert_metadata("doc.plumb", 0, "doc", "2026-07-19T12:34:56+08:00")
        .is_ok());
    // Cursor past the first non-whitespace byte: rejected.
    assert_eq!(
        workspace.insert_metadata("doc.plumb", 3, "doc", "2026-07-19T12:34:56+08:00"),
        Err(MetadataInsertError::CursorNotAtDocumentStart)
    );

    // Leading blank lines do not create an alternate document-start target.
    workspace.insert("blank.plumb", 2, "\n\n`# Section\n");
    assert_eq!(
        workspace.insert_metadata("blank.plumb", 2, "blank", "2026-07-19T12:34:56+08:00"),
        Err(MetadataInsertError::CursorNotAtDocumentStart)
    );
}

#[test]
fn explicit_event_tasks_override_links_including_empty_declarations() {
    let mut workspace = Workspace::new();
    workspace.insert(
        "tasks.plumb",
        1,
        "`- Write\n\n `+ task\n\n `@ write\n\n`node Plain\n  `@ plain\n",
    );
    let events = "`= date 2026-07-30\n`= timezone +08:00\n\n`- 10:30 Early\n\n `+ event\n\n `= timezone +05:00\n`- 11:00 `->{Write tasks.plumb#write}\n\n `+ event\n`- 12:00 `->{Write tasks.plumb#write}\n\n `+ event\n\n `= tasks\n`- 14:00--15:00 Review\n\n `+ event\n\n `@ review\n\n `= uid review@example\n `= tasks tasks.plumb#write\n`- 15:00 Point\n\n `+ event\n\n `= tasks tasks.plumb#plain missing.plumb#task bad\n";
    workspace.insert("events.plumb", 2, events);

    let target = TaskRef {
        path: PathBuf::from("tasks.plumb"),
        id: Some("write".to_string()),
    };
    let associated = workspace.events_for_task(&target).unwrap().value;
    assert_eq!(associated.len(), 2);
    assert_eq!(
        associated
            .iter()
            .map(|event| event.event.title.as_str())
            .collect::<Vec<_>>(),
        ["Write", "Review"]
    );

    let day_start = DateTime::parse_from_rfc3339("2026-07-30T05:00:00Z").unwrap();
    let day_end = DateTime::parse_from_rfc3339("2026-07-30T08:00:00Z").unwrap();
    assert_eq!(
        workspace
            .events_overlapping(day_start, day_end)
            .unwrap()
            .value
            .iter()
            .map(|event| event.event.title.as_str())
            .collect::<Vec<_>>(),
        ["Early", "Review", "Point"]
    );

    let start = DateTime::parse_from_rfc3339("2026-07-30T14:30:00+08:00").unwrap();
    let end = DateTime::parse_from_rfc3339("2026-07-30T15:01:00+08:00").unwrap();
    assert_eq!(
        workspace
            .events_overlapping(start, end)
            .unwrap()
            .value
            .iter()
            .map(|event| event.event.title.as_str())
            .collect::<Vec<_>>(),
        ["Review", "Point"]
    );

    let reference_offset = events.find("tasks.plumb#write").unwrap();
    assert!(matches!(
        workspace
            .reference_target_at("events.plumb", reference_offset)
            .unwrap()
            .value,
        Some(ResolvedTarget::Document { ref path }) if path == Path::new("tasks.plumb")
    ));
    let references = workspace
        .references_to("tasks.plumb", "write")
        .unwrap()
        .value;
    assert_eq!(references.len(), 3);
    assert!(references
        .windows(2)
        .all(|pair| pair[0].1.id_range != pair[1].1.id_range));
    assert_eq!(
        workspace
            .referenced_documents_from("events.plumb")
            .unwrap()
            .value,
        [PathBuf::from("tasks.plumb")]
    );

    let codes = workspace
        .diagnostics("events.plumb")
        .unwrap()
        .value
        .iter()
        .map(|diagnostic| diagnostic.code)
        .collect::<Vec<_>>();
    assert!(codes.contains(&"event.target-not-task"), "{codes:?}");
    assert!(codes.contains(&"event.unresolved-task-path"), "{codes:?}");
    assert!(codes.contains(&"event.invalid-task-reference"), "{codes:?}");

    let filtered = workspace
            .search_records_filtered(
                Path::new(""),
                Some(SearchRecordKind::Event),
                "review",
                20,
                DateTime::parse_from_rfc3339("2026-07-30T00:00:00Z").unwrap(),
                Some("uid == 'review@example' && when == '14:00--15:00' && start < timestamp('2026-07-30T07:00:00Z')"),
            )
            .unwrap()
            .value;
    assert_eq!(filtered.items.len(), 1);
    assert_eq!(filtered.items[0].kind, SearchRecordKind::Event);
    assert_eq!(filtered.items[0].title, "Review");
    assert_eq!(
        filtered.items[0]
            .tasks
            .as_ref()
            .unwrap()
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["tasks.plumb#write"]
    );

    let point = workspace
        .search_records_filtered(
            Path::new(""),
            Some(SearchRecordKind::Event),
            "point",
            20,
            DateTime::parse_from_rfc3339("2026-07-30T00:00:00Z").unwrap(),
            Some("at == timestamp('2026-07-30T07:00:00Z')"),
        )
        .unwrap()
        .value;
    assert_eq!(point.items.len(), 1);
    assert_eq!(
        point.items[0].at.as_deref(),
        Some("2026-07-30T15:00:00+08:00")
    );
}

#[test]
fn event_task_associations_use_overlapping_containment_index_ranges() {
    let mut workspace = Workspace::new();
    workspace.insert("tasks.plumb", 1, "`- Write\n\n `+ task\n\n `@ write\n");
    workspace.insert(
            "events.plumb",
            2,
            "`= date 2026-08-11\n`= timezone +08:00\n\n`->{Before tasks.plumb#write}\n\n`- 10:00 Outer `->{Outer tasks.plumb#write}\n\n `+ event\n\n `- 11:00 Nested `->{Nested tasks.plumb#write}\n\n  `+ event\n\n`->{After tasks.plumb#write}\n",
        );

    let output = workspace.current_output(Path::new("events.plumb")).unwrap();
    let outer = output.events().events.get(0).unwrap();
    let nested = output.events().events.get(1).unwrap();
    let event_link_ranges = output.event_link_ranges();
    assert_eq!(event_link_ranges.len(), 2);
    assert_eq!(event_link_ranges[0].links, 1..3);
    assert_eq!(event_link_ranges[1].links, 2..3);

    assert_eq!(
        workspace
            .event_task_references("events.plumb", &outer)
            .unwrap()
            .value
            .len(),
        2
    );
    assert_eq!(
        workspace
            .event_task_references("events.plumb", &nested)
            .unwrap()
            .value
            .len(),
        1
    );
    assert_eq!(
        workspace
            .references_to("tasks.plumb", "write")
            .unwrap()
            .value
            .len(),
        4
    );

    workspace.insert(
            "events.plumb",
            3,
            "`= date 2026-08-11\n`= timezone +08:00\n\n`- 12:00 Replacement\n\n `+ event\n\n `->{Only tasks.plumb#write}\n",
        );
    let replacement = workspace.current_output(Path::new("events.plumb")).unwrap();
    let event_link_ranges = replacement.event_link_ranges();
    assert_eq!(event_link_ranges.len(), 1);
    assert_eq!(event_link_ranges[0].links, 0..1);
    assert_eq!(
        workspace
            .event_task_references("events.plumb", &replacement.events().events.get(0).unwrap(),)
            .unwrap()
            .value
            .len(),
        1
    );
}

#[test]
fn parses_reduced_precision_event_shorthand() {
    let now = DateTime::parse_from_rfc3339("2026-08-01T08:00:00+08:00").unwrap();
    for (source, at) in [
        ("11 relax: phone", "2026-08-01T11:00:00+08:00"),
        ("11:10 relax: phone", "2026-08-01T11:10:00+08:00"),
        ("11:10:24 relax: phone", "2026-08-01T11:10:24+08:00"),
        ("2026-05-21T11 relax: phone", "2026-05-21T11:00:00+08:00"),
        ("2026-05-21T11:10 relax: phone", "2026-05-21T11:10:00+08:00"),
        (
            "2026-05-21T11:10:24 relax: phone",
            "2026-05-21T11:10:24+08:00",
        ),
    ] {
        let input = parse_event_shorthand(source, now).unwrap();
        assert_eq!(input.title, "relax: phone");
        assert_eq!(input.at.as_deref(), Some(at), "{source}");
        assert!(input.start.is_none());
        assert!(input.end.is_none());
    }

    let interval = parse_event_shorthand("2026-05-21T11--11:20 review", now).unwrap();
    assert_eq!(interval.start.as_deref(), Some("2026-05-21T11:00:00+08:00"));
    assert_eq!(interval.end.as_deref(), Some("2026-05-21T11:20:00+08:00"));
    assert!(interval.at.is_none());

    let multi_day = parse_event_shorthand("2026-05-21T11--2026-05-23T11 review", now).unwrap();
    assert_eq!(
        multi_day.start.as_deref(),
        Some("2026-05-21T11:00:00+08:00")
    );
    assert_eq!(multi_day.end.as_deref(), Some("2026-05-23T11:00:00+08:00"));
}

#[test]
fn rejects_ambiguous_or_invalid_event_shorthand() {
    let now = DateTime::parse_from_rfc3339("2026-08-01T08:00:00+08:00").unwrap();
    for source in [
        "11",
        "9 meeting",
        "09:5 meeting",
        "09:05:7 meeting",
        "24 meeting",
        "2026-02-30T11 meeting",
        "2026-05-21 11 meeting",
        "11am meeting",
        "11--2026-08-01T12:00:00Z meeting",
        "11--2026-08-01T12:00:00+08:00 meeting",
    ] {
        assert_eq!(
            parse_event_shorthand(source, now),
            Err(EventShorthandError::InvalidShorthand),
            "{source}"
        );
    }
    assert_eq!(
        parse_event_shorthand("11:20--11:20 meeting", now),
        Err(EventShorthandError::InvalidInterval)
    );
    assert_eq!(
        parse_event_shorthand("2026-08-02T11:20--2026-08-01T11:20 meeting", now),
        Err(EventShorthandError::InvalidInterval)
    );
    let cross_midnight = parse_event_shorthand("23:40--00:00 meeting", now).unwrap();
    assert_eq!(
        cross_midnight.end.as_deref(),
        Some("2026-08-02T00:00:00+08:00")
    );
}

#[test]
fn converts_event_shorthand_item_in_place() {
    let source = "`- 2026-05-21T11:10--11:20 relax: phone\n";
    let mut workspace = Workspace::new();
    workspace.insert("agenda.plumb", 7, source);
    let now = DateTime::parse_from_rfc3339("2026-08-01T08:00:00+08:00").unwrap();
    let operation = workspace
        .convert_event_shorthand("agenda.plumb", source.find("relax").unwrap(), now)
        .unwrap();
    assert_eq!(operation.document_changes[0].expected_revision, 7);
    let converted = apply_text_edits(
        source.to_string(),
        operation.document_changes[0].edits.clone(),
    )
    .unwrap();
    assert!(converted.contains("\n `+ event\n"), "{converted}");
    assert!(!converted.contains("#e0001"), "{converted}");
    assert!(!converted.contains("event-uids"), "{converted}");
    assert!(converted.contains("2026-05-21"));
    assert!(converted.contains("`= timezone +08:00\n"));
    assert!(
        converted.contains("`- 11:10--11:20 {relax: phone}\n\n `+ event\n"),
        "{converted}"
    );
    assert!(!converted.contains("start="));
    assert!(!converted.contains("end="));
    assert_eq!(plumb_format::format(&converted).unwrap(), converted);

    // Existing id/classes are preserved and the schedule remains the first head argument.
    let kept_source = "`- 11:00--11:20 review\n  `@ mine\n  `+ kind\n";
    workspace.insert("keep.plumb", 8, kept_source);
    let kept = apply_single_edit(
        kept_source,
        &workspace
            .convert_event_shorthand("keep.plumb", 5, now)
            .unwrap(),
    );
    assert!(kept.contains("`@ mine"), "{kept}");
    assert!(kept.contains("`+ kind"), "{kept}");
    assert!(kept.contains("\n `+ event\n"), "{kept}");
    // The facet follows existing ids and facets instead of preceding them.
    assert!(
        kept.contains("`- 11:00--11:20 review\n\n `@ mine\n\n `+ kind\n `+ event\n"),
        "{kept}"
    );

    // Parsed and verbatim inline structure survives prefix removal.
    let rich_source =
        "`- 11 wheel: distinguish `code{{} `\"nix develop\" `={language sh}} and `*{normal} shell\n";
    workspace.insert("markup.plumb", 9, rich_source);
    let rich = apply_single_edit(
        rich_source,
        &workspace
            .convert_event_shorthand("markup.plumb", 3, now)
            .unwrap(),
    );
    assert!(
            rich.contains("`- 11:00 {wheel: distinguish `code{{} `\"nix develop\" `={language sh}} and `*{normal} shell}\n\n `+ event\n"),
            "{rich}"
        );

    // An item that is already an event is left alone.
    workspace.insert("done.plumb", 10, "`- 11:00--11:20 review\n\n `+ event\n");
    assert_eq!(
        workspace.convert_event_shorthand("done.plumb", 5, now),
        Err(EventShorthandError::EventAlreadyExists)
    );

    // A plain paragraph (no list marker) no longer offers the action.
    workspace.insert("plain.plumb", 11, "11:00--11:20 review\n");
    assert_eq!(
        workspace.convert_event_shorthand("plain.plumb", 3, now),
        Err(EventShorthandError::ItemNotFound)
    );
}

#[test]
fn converts_selected_event_shorthands_in_one_edit() {
    let source = "`= date 2026-08-01\n`= timezone +08:00\n\n`- 09:00 Existing\n\n `+ event\n\n `@ e0015\n\n`- 10:00--10:20 first\n`- ordinary item\n`- 10:20--10:30 second `\"code\"\n";
    let mut workspace = Workspace::new();
    workspace.insert("agenda.plumb", 9, source);
    let now = DateTime::parse_from_rfc3339("2026-08-03T08:00:00+09:00").unwrap();
    let start = source.find("10:00").unwrap();
    let end = source.len();
    let operation = workspace
        .convert_event_shorthands("agenda.plumb", start..end, now)
        .unwrap();
    let converted = apply_text_edits(
        source.to_string(),
        operation.document_changes[0].edits.clone(),
    )
    .unwrap();
    assert_eq!(converted.matches("`+ event").count(), 3, "{converted}");
    assert!(!converted.contains("event-uids"), "{converted}");
    assert!(converted.contains("`- 10:00--10:20 first\n\n `+ event\n"));
    assert!(converted.contains("`- 10:20--10:30 {second `\"code\"}\n\n `+ event\n"));
    assert!(converted.contains("`- ordinary item"));
    assert!(!converted.contains("date=2026-08-01"));
    assert!(!converted.contains("timezone=\"+08:00\""));
    workspace.insert("agenda.plumb", 10, converted);
    let events = &workspace
        .current_output(Path::new("agenda.plumb"))
        .unwrap()
        .events()
        .events;
    assert_eq!(
        events.get(1).unwrap().start.as_ref().unwrap().value,
        "2026-08-01T10:00:00+08:00"
    );
}

#[test]
fn infers_open_event_ends_from_adjacent_selected_siblings() {
    let source = "`= date 2026-08-01\n`= timezone +08:00\n\n`- 18:00-- 事件 1\n`- 18:30-- 事件 2\n";
    let mut workspace = Workspace::new();
    workspace.insert("agenda.plumb", 1, source);
    let now = DateTime::parse_from_rfc3339("2026-08-03T08:00:00+09:00").unwrap();
    let operation = workspace
        .convert_event_shorthands(
            "agenda.plumb",
            source.find("18:00").unwrap()..source.len(),
            now,
        )
        .unwrap();
    let converted = apply_text_edits(
        source.to_string(),
        operation.document_changes[0].edits.clone(),
    )
    .unwrap();
    assert!(
        converted.contains("`- 18:00--18:30 {事件 1}\n\n `+ event\n"),
        "{converted}"
    );
    assert!(converted.contains("`- 18:30-- 事件 2"), "{converted}");
    assert_eq!(converted.matches("`+ event").count(), 1, "{converted}");

    workspace.insert("agenda.plumb", 2, source);
    let first = workspace
        .convert_event_shorthand("agenda.plumb", source.find("事件 1").unwrap(), now)
        .unwrap();
    let first_converted =
        apply_text_edits(source.to_string(), first.document_changes[0].edits.clone()).unwrap();
    assert!(
        first_converted.contains("`- 18:00--18:30 {事件 1}\n\n `+ event\n"),
        "{first_converted}"
    );
    assert_eq!(
        workspace.convert_event_shorthand("agenda.plumb", source.find("事件 2").unwrap(), now,),
        Err(EventShorthandError::InvalidShorthand)
    );

    let chain = "`= date 2026-08-01\n`= timezone +08:00\n\n`- 18:00-- first\n`- 18:30-- second\n`- 19:00--20:00 third\n";
    workspace.insert("chain.plumb", 3, chain);
    let chained = apply_text_edits(
        chain.to_string(),
        workspace
            .convert_event_shorthands(
                "chain.plumb",
                chain.find("18:00").unwrap()..chain.len(),
                now,
            )
            .unwrap()
            .document_changes[0]
            .edits
            .clone(),
    )
    .unwrap();
    assert!(
        chained.contains("`- 18:00--18:30 first\n\n `+ event\n"),
        "{chained}"
    );
    assert!(
        chained.contains("`- 18:30--19:00 second\n\n `+ event\n"),
        "{chained}"
    );
    assert!(
        chained.contains("`- 19:00--20:00 third\n\n `+ event\n"),
        "{chained}"
    );
    assert_eq!(chained.matches("`+ event").count(), 3, "{chained}");

    let interrupted = "`- 18:00-- first\n`- ordinary\n`- 18:30 next\n";
    workspace.insert("interrupted.plumb", 4, interrupted);
    assert_eq!(
        workspace.convert_event_shorthand(
            "interrupted.plumb",
            interrupted.find("first").unwrap(),
            now,
        ),
        Err(EventShorthandError::InvalidShorthand)
    );
}

#[test]
fn creates_updates_and_deletes_events_with_guarded_canonical_edits() {
    let mut workspace = Workspace::new();
    let source = "`# Agenda\n";
    workspace.insert("agenda.plumb", 7, source);
    let created = workspace
        .create_event(
            "agenda.plumb",
            &EventInput {
                title: "Review".to_string(),
                at: None,
                start: Some("2026-07-30T14:00:00+08:00".to_string()),
                end: Some("2026-07-30T15:00:00+08:00".to_string()),
                tasks: vec!["tasks.plumb#write".to_string()],
            },
        )
        .unwrap();
    assert_eq!(created.document_changes[0].expected_revision, 7);
    let created_source = apply_single_edit(source, &created);
    assert!(created_source.contains("\n `+ event\n"), "{created_source}");
    assert!(!created_source.contains("#e0001"), "{created_source}");
    assert!(!created_source.contains("event-uids"), "{created_source}");
    assert!(
        created_source.contains("`- 14:00--15:00 Review\n\n `+ event\n"),
        "{created_source}"
    );
    assert!(
        created_source.contains(
            " `= date     2026-07-30\n `= timezone +08:00\n `= tasks    tasks.plumb#write\n"
        ),
        "{created_source}"
    );
    assert_eq!(
        plumb_format::format(&created_source).unwrap(),
        created_source
    );

    let multi_day = workspace
        .create_event(
            "agenda.plumb",
            &EventInput {
                title: "Conference".to_string(),
                at: None,
                start: Some("2026-07-30T14:00:00+08:00".to_string()),
                end: Some("2026-08-02T14:00:00+08:00".to_string()),
                tasks: Vec::new(),
            },
        )
        .unwrap();
    let multi_day_source = apply_single_edit(source, &multi_day);
    assert!(
        multi_day_source.contains("`- 14:00--2026-08-02T14:00 Conference\n\n `+ event\n"),
        "{multi_day_source}"
    );
    let multi_day_parsed = plumb_syntax::parse(multi_day_source);
    assert!(
        multi_day_parsed.is_valid(),
        "{:?}",
        multi_day_parsed.diagnostics
    );

    workspace.insert("agenda.plumb", 8, created_source.clone());
    let event = workspace
        .current_output(Path::new("agenda.plumb"))
        .unwrap()
        .events()
        .events
        .get(0)
        .unwrap();
    let updated = workspace
        .update_event(
            "agenda.plumb",
            event.range.clone(),
            &EventInput {
                title: "Updated review".to_string(),
                at: Some("2026-07-30T16:00:00+08:00".to_string()),
                start: None,
                end: None,
                tasks: Vec::new(),
            },
        )
        .unwrap();
    let updated_source = apply_single_edit(&created_source, &updated);
    assert!(updated_source.contains("Updated review"));
    assert!(
        updated_source.contains("`- 16:00 {Updated review}\n\n `+ event\n"),
        "{updated_source}"
    );
    assert!(!updated_source.contains("tasks.plumb#write"));

    workspace.insert("agenda.plumb", 9, updated_source.clone());
    let updated_event = workspace
        .current_output(Path::new("agenda.plumb"))
        .unwrap()
        .events()
        .events
        .get(0)
        .unwrap();
    let deleted = workspace
        .delete_event("agenda.plumb", updated_event.range)
        .unwrap();
    let deleted_source = apply_text_edits(
        updated_source.clone(),
        deleted.document_changes[0].edits.clone(),
    )
    .unwrap();
    assert!(!deleted_source.contains("event-uids"));
    assert!(deleted_source.contains("`# Agenda"));
    assert!(!deleted_source.contains("Updated review"));

    workspace.insert("agenda.plumb", 10, deleted_source.clone());
    let recreated = workspace
        .create_event(
            "agenda.plumb",
            &EventInput {
                title: "Next".to_string(),
                at: Some("2026-07-30T17:00:00+08:00".to_string()),
                start: None,
                end: None,
                tasks: Vec::new(),
            },
        )
        .unwrap();
    let recreated_source = apply_text_edits(
        deleted_source.clone(),
        recreated.document_changes[0].edits.clone(),
    )
    .unwrap();
    assert!(
        recreated_source.contains("\n `+ event\n"),
        "{recreated_source}"
    );
    assert!(
        recreated_source.contains("`- 17:00 Next\n\n `+ event\n"),
        "{recreated_source}"
    );

    assert_eq!(
        workspace.create_event(
            "agenda.plumb",
            &EventInput {
                title: "Bad".to_string(),
                at: None,
                start: Some("2026-07-30T16:00:00+08:00".to_string()),
                end: Some("2026-07-30T15:00:00+08:00".to_string()),
                tasks: Vec::new(),
            },
        ),
        Err(EventEditError::InvalidInterval)
    );
}

#[test]
fn updating_an_event_preserves_semantic_uid_and_opaque_when_property() {
    let source = "`= date 2026-07-30\n`= timezone +08:00\n\n`- 14:00 Review\n\n `+ event\n\n `@ review\n\n `= uid legacy@example\n `= when 14:00\n";
    let mut workspace = Workspace::new();
    workspace.insert("agenda.plumb", 1, source);
    let event = workspace
        .current_output(Path::new("agenda.plumb"))
        .unwrap()
        .events()
        .events
        .get(0)
        .unwrap();
    let operation = workspace
        .update_event(
            "agenda.plumb",
            event.range,
            &EventInput {
                title: "Updated".to_string(),
                at: Some("2026-07-30T15:00:00+08:00".to_string()),
                start: None,
                end: None,
                tasks: Vec::new(),
            },
        )
        .unwrap();
    let updated = apply_text_edits(
        source.to_string(),
        operation.document_changes[0].edits.clone(),
    )
    .unwrap();
    assert!(updated.contains("`@ review"), "{updated}");
    assert_eq!(updated.matches("`+ event").count(), 1, "{updated}");
    assert!(updated.contains("`= uid legacy@example\n"), "{updated}");
    assert!(updated.contains("`= when 14:00\n"), "{updated}");
    assert!(
        updated.contains("`- 15:00 Updated\n\n `+ event\n"),
        "{updated}"
    );
}

#[test]
fn creates_nested_tasks_and_updates_fields_without_losing_owned_content() {
    let mut workspace = Workspace::new();
    let source = "`- Parent\n\n `+ task\n\n `@ parent\n\n `= custom keep\n `= created 2026-07-01T09:00:00Z\n\n  `note Keep details\n\n`- Other\n\n `+ task\n\n `@ other\n\n`# Following\n";
    workspace.insert("tasks.plumb", 4, source);
    let parent = workspace
        .current_output(Path::new("tasks.plumb"))
        .unwrap()
        .tasks()
        .tasks
        .get(0)
        .unwrap()
        .clone();
    let created = workspace
        .create_task(
            "tasks.plumb",
            &TaskAuthoringInput {
                title: "Nested".to_string(),
                due: Some("2026-08-01T10:00:00Z".to_string()),
                priority: Some(-2),
                ..TaskAuthoringInput::default()
            },
            &TaskPlacement {
                parent: Some(parent.range.clone()),
                after: None,
            },
            "2026-07-31T10:00:00Z",
        )
        .unwrap();
    assert_eq!(created.document_changes[0].expected_revision, 4);
    let created_source = apply_single_edit(source, &created);
    assert!(created_source.contains("\n  `+ task\n"), "{created_source}");
    assert!(created_source.contains("`@ task-"), "{created_source}");
    assert!(created_source.contains("`= priority -2\n"));
    assert!(created_source.contains("`note Keep details"));

    workspace.insert("tasks.plumb", 5, created_source.clone());
    let parent = workspace
        .current_output(Path::new("tasks.plumb"))
        .unwrap()
        .tasks()
        .tasks
        .get(0)
        .unwrap()
        .clone();
    let updated = workspace
        .update_task(
            "tasks.plumb",
            parent.range,
            &TaskAuthoringInput {
                title: "Renamed parent".to_string(),
                due: Some("2026-09-01T10:00:00Z".to_string()),
                depends: vec!["#other".to_string()],
                ..TaskAuthoringInput::default()
            },
            "2026-07-31T11:00:00Z",
        )
        .unwrap();
    let updated_source = apply_single_edit(&created_source, &updated);
    assert!(updated_source.contains("`= custom"));
    assert!(updated_source.contains("keep\n"));
    assert!(updated_source.contains("`@ parent"));
    assert!(updated_source.contains("`= created 2026-07-31T11:00:00Z\n"));
    assert!(updated_source.contains("`= created 2026-07-01T09:00:00Z\n"));
    assert!(updated_source.contains("`note Keep details"));
    assert!(updated_source.contains("Nested"));
    assert!(updated_source.contains("Renamed parent"));
    assert!(!updated_source.contains("priority=-2\n`# Following"));

    workspace.insert("tasks.plumb", 6, updated_source.clone());
    let parent = workspace
        .current_output(Path::new("tasks.plumb"))
        .unwrap()
        .tasks()
        .tasks
        .get(0)
        .unwrap()
        .clone();
    let patched = workspace
        .update_task_patch(
            "tasks.plumb",
            parent.range,
            &TaskAuthoringPatch {
                priority: Some(Some(9)),
                ..TaskAuthoringPatch::default()
            },
            "2026-07-31T12:00:00Z",
        )
        .unwrap();
    let patched_source = apply_single_edit(&updated_source, &patched);
    assert!(patched_source.contains("`= priority 9\n"));
    assert!(patched_source.contains("2026-09-01T10:00:00Z"));
    assert!(patched_source.contains("#other"), "{patched_source}");
}

#[test]
fn task_authoring_rejects_invalid_fields_and_placements() {
    let mut workspace = Workspace::new();
    workspace.insert("tasks.plumb", 1, "`# Tasks\n");
    let invalid = |input: TaskAuthoringInput| {
        workspace.create_task(
            "tasks.plumb",
            &input,
            &TaskPlacement::default(),
            "2026-07-31T10:00:00Z",
        )
    };
    assert!(matches!(
        invalid(TaskAuthoringInput {
            title: "Bad datetime".to_string(),
            due: Some("tomorrow".to_string()),
            ..TaskAuthoringInput::default()
        }),
        Err(WorkspaceOperationError::Operation(
            TaskAuthoringError::InvalidDatetime
        ))
    ));
    assert!(matches!(
        invalid(TaskAuthoringInput {
            title: "Bad recurrence".to_string(),
            recur: Some("P0D".to_string()),
            ..TaskAuthoringInput::default()
        }),
        Err(WorkspaceOperationError::Operation(
            TaskAuthoringError::InvalidRecurrence
        ))
    ));
    assert!(matches!(
        invalid(TaskAuthoringInput {
            title: "Bad reference".to_string(),
            depends: vec!["missing-hash".to_string()],
            ..TaskAuthoringInput::default()
        }),
        Err(WorkspaceOperationError::Operation(
            TaskAuthoringError::InvalidReference
        ))
    ));
    assert!(matches!(
        invalid(TaskAuthoringInput {
            title: "Missing dependency".to_string(),
            depends: vec!["#missing".to_string()],
            ..TaskAuthoringInput::default()
        }),
        Err(WorkspaceOperationError::Operation(
            TaskAuthoringError::UnresolvedReference
        ))
    ));

    workspace.insert(
        "tasks.plumb",
        2,
        "`- A\n\n `+ task\n\n `@ a\n\n `= depends #b\n\n`- B\n\n `+ task\n\n `@ b\n",
    );
    let b = workspace
        .current_output(Path::new("tasks.plumb"))
        .unwrap()
        .tasks()
        .tasks
        .get(1)
        .unwrap()
        .clone();
    assert!(matches!(
        workspace.update_task_patch(
            "tasks.plumb",
            b.range,
            &TaskAuthoringPatch {
                depends: Some(vec!["#a".to_string()]),
                ..TaskAuthoringPatch::default()
            },
            "2026-07-31T10:00:00Z",
        ),
        Err(WorkspaceOperationError::Operation(
            TaskAuthoringError::DependencyCycle
        ))
    ));
}

#[test]
fn moves_task_subtrees_within_and_between_parents() {
    let mut workspace = Workspace::new();
    let source = plumb_format::format(
            "`- Left\n\n `+ task\n\n `@ left\n\n `- A\n\n  `+ task\n\n  `@ a\n\n  `note A details\n\n `- B\n\n  `+ task\n\n  `@ b\n\n`- Right\n\n `+ task\n\n `@ right\n",
        )
        .unwrap();
    workspace.insert("tasks.plumb", 1, &source);
    let tasks = &workspace
        .current_output(Path::new("tasks.plumb"))
        .unwrap()
        .tasks()
        .tasks;
    assert_eq!(
        tasks
            .iter()
            .map(|task| (task.id.as_ref().unwrap().value.clone(), task.depth))
            .collect::<Vec<_>>(),
        [
            ("left".to_string(), 0),
            ("a".to_string(), 1),
            ("b".to_string(), 1),
            ("right".to_string(), 0)
        ]
    );
    let by_id = |id: &str| {
        tasks
            .iter()
            .find(|task| task.id.as_ref().is_some_and(|field| field.value == id))
            .unwrap()
            .range
            .clone()
    };
    let reordered = workspace
        .move_task(
            "tasks.plumb",
            by_id("a"),
            &TaskPlacement {
                parent: Some(by_id("left")),
                after: Some(by_id("b")),
            },
        )
        .unwrap();
    let reordered_source = apply_document_edit(source, "tasks.plumb", 1, reordered).unwrap();
    assert!(reordered_source.find("`@ b").unwrap() < reordered_source.find("`@ a").unwrap());
    assert!(reordered_source.contains("`note A details"));
    assert!(parse(&reordered_source).is_valid(), "{reordered_source}");
    assert!(
        reordered_source.contains("`- Right\n\n `+ task\n\n `@ right\n"),
        "{reordered_source}"
    );

    workspace.insert("tasks.plumb", 2, reordered_source.clone());
    let tasks = &workspace
        .current_output(Path::new("tasks.plumb"))
        .unwrap()
        .tasks()
        .tasks;
    let range = |id: &str| {
        tasks
            .iter()
            .find(|task| task.id.as_ref().is_some_and(|field| field.value == id))
            .unwrap()
            .range
            .clone()
    };
    let reparented = workspace
        .move_task(
            "tasks.plumb",
            range("a"),
            &TaskPlacement {
                parent: Some(range("right")),
                after: None,
            },
        )
        .unwrap();
    let reparented_source =
        apply_document_edit(reordered_source.clone(), "tasks.plumb", 2, reparented).unwrap();
    workspace.insert("tasks.plumb", 3, reparented_source.clone());
    let tasks = &workspace
        .current_output(Path::new("tasks.plumb"))
        .unwrap()
        .tasks()
        .tasks;
    let a = tasks
        .iter()
        .find(|task| task.id.as_ref().is_some_and(|field| field.value == "a"))
        .unwrap();
    let right = tasks
        .iter()
        .find(|task| task.id.as_ref().is_some_and(|field| field.value == "right"))
        .unwrap();
    assert_eq!(a.depth, right.depth + 1, "{reparented_source}");
    assert!(reparented_source.contains("`note A details"));

    let updated = workspace
        .update_task_patch(
            "tasks.plumb",
            a.range.clone(),
            &TaskAuthoringPatch {
                due: Some(Some("2026-08-15T02:30:00Z".to_string())),
                priority: Some(Some(-7)),
                ..TaskAuthoringPatch::default()
            },
            "2026-07-31T10:00:00Z",
        )
        .unwrap();
    let updated_source = apply_document_edit(reparented_source, "tasks.plumb", 3, updated).unwrap();
    let parsed = parse(&updated_source);
    assert!(
        parsed.is_valid(),
        "{updated_source}\n{:?}",
        parsed.diagnostics
    );
    let formatted = plumb_format::format(&updated_source).expect("updated task source formats");
    assert_eq!(formatted, updated_source);
}

#[test]
fn updates_and_moves_task_subtrees_in_one_original_revision_operation() {
    let mut workspace = Workspace::new();
    let source = plumb_format::format(
            "`- Parent\n\n `+ task\n\n `@ parent\n\n `- Group\n\n  `+ task\n\n  `@ group\n\n  `- Idless child\n\n   `+ task\n\n   `= custom keep\n\n   `note Keep details\n\n `- Sibling\n\n  `+ task\n\n  `@ sibling\n\n`- Destination\n\n `+ task\n\n `@ destination\n",
        )
        .unwrap();
    workspace.insert("tasks.plumb", 17, &source);
    let tasks = &workspace
        .current_output(Path::new("tasks.plumb"))
        .unwrap()
        .tasks()
        .tasks;
    let child = tasks
        .iter()
        .find(|task| task.title == "Idless child")
        .unwrap();
    assert!(child.id.is_none());
    let parent = tasks
        .iter()
        .find(|task| task.id.as_ref().is_some_and(|id| id.value == "parent"))
        .unwrap();
    let operation = workspace
        .update_and_move_task(
            "tasks.plumb",
            child.range.clone(),
            &TaskAuthoringInput {
                title: "Updated idless child".to_string(),
                due: Some("2026-08-15T02:30:00Z".to_string()),
                priority: Some(-3),
                ..TaskAuthoringInput::default()
            },
            Some(&TaskPlacement {
                parent: Some(parent.range.clone()),
                after: Some(
                    tasks
                        .iter()
                        .find(|task| task.id.as_ref().is_some_and(|id| id.value == "sibling"))
                        .unwrap()
                        .range
                        .clone(),
                ),
            }),
            "2026-08-01T10:00:00Z",
        )
        .unwrap();
    assert_eq!(operation.document_changes.len(), 1);
    assert_eq!(operation.document_changes[0].expected_revision, 17);
    assert_eq!(operation.document_changes[0].edits.len(), 1);
    let updated = apply_document_edit(source, "tasks.plumb", 17, operation).unwrap();
    assert!(
        updated.contains(" `- Updated idless child\n\n  `+ task\n"),
        "{updated}"
    );
    assert!(updated.contains("`= custom"), "{updated}");
    assert!(updated.contains("keep\n"), "{updated}");
    assert!(updated.contains("`note Keep details"), "{updated}");
    assert!(updated.contains("2026-08-15T02:30:00Z"), "{updated}");
    assert!(updated.contains("`= priority -3\n"), "{updated}");
    let parsed = parse(&updated);
    assert!(parsed.is_valid(), "{updated}\n{:?}", parsed.diagnostics);
    assert_eq!(plumb_format::format(&updated).unwrap(), updated);

    workspace.insert("tasks.plumb", 18, updated.clone());
    let tasks = &workspace
        .current_output(Path::new("tasks.plumb"))
        .unwrap()
        .tasks()
        .tasks;
    let child = tasks
        .iter()
        .find(|task| task.title == "Updated idless child")
        .unwrap();
    let parent = tasks
        .iter()
        .find(|task| task.id.as_ref().is_some_and(|id| id.value == "parent"))
        .unwrap();
    assert_eq!(child.depth, parent.depth + 1, "{updated}");

    let destination = tasks
        .iter()
        .find(|task| task.id.as_ref().is_some_and(|id| id.value == "destination"))
        .unwrap();
    let cross_root = workspace
        .update_and_move_task(
            "tasks.plumb",
            child.range.clone(),
            &TaskAuthoringInput {
                title: "Cross-root child".to_string(),
                due: Some("2026-08-16T02:30:00Z".to_string()),
                priority: Some(-4),
                ..TaskAuthoringInput::default()
            },
            Some(&TaskPlacement {
                parent: Some(destination.range.clone()),
                after: None,
            }),
            "2026-08-01T11:00:00Z",
        )
        .unwrap();
    assert_eq!(cross_root.document_changes.len(), 1);
    assert_eq!(cross_root.document_changes[0].expected_revision, 18);
    assert_eq!(cross_root.document_changes[0].edits.len(), 2);
    let cross_root_updated = apply_document_edit(updated, "tasks.plumb", 18, cross_root).unwrap();
    assert!(cross_root_updated.contains(" `- Cross-root child\n\n  `+ task\n"));
    assert!(
        cross_root_updated.contains("`= custom   keep\n"),
        "{cross_root_updated}"
    );
    assert!(
        parse(&cross_root_updated).is_valid(),
        "{cross_root_updated}"
    );
    assert_eq!(
        plumb_format::format(&cross_root_updated).unwrap(),
        cross_root_updated
    );
}

#[test]
fn document_task_identity_and_focus_operations_preserve_children_and_revision_guards() {
    let source = "`- Child\n `+ task\n `@ child\n\n`= title Project\n\nDetails   stay `!{exact}.\n";
    let mut workspace = Workspace::new();
    workspace.insert("project.plumb", 1, source);
    let mark = workspace
        .mark_document_task("project.plumb", "2026-09-21T09:00:00+08:00")
        .unwrap();
    assert_eq!(
        apply_document_edit(source.into(), "project.plumb", 2, mark.clone()),
        Err(ApplyDocumentEditError::RevisionMismatch)
    );
    let mut source = apply_document_edit(source.into(), "project.plumb", 1, mark).unwrap();
    assert!(source.contains("Details   stay `!{exact}."));
    workspace.insert("project.plumb", 2, source.clone());
    assert_eq!(
        workspace
            .document_task("project.plumb")
            .unwrap()
            .created
            .unwrap()
            .value,
        "2026-09-21T09:00:00+08:00"
    );
    assert!(workspace
        .mark_document_task("project.plumb", "2026-09-21T10:00:00+08:00")
        .unwrap()
        .document_changes[0]
        .edits
        .is_empty());
    let focus = workspace
        .focus_document_task("project.plumb", "2026-09-21T10:00:00+08:00")
        .unwrap();
    source = apply_document_edit(source, "project.plumb", 2, focus).unwrap();
    workspace.insert("project.plumb", 3, source.clone());
    assert!(workspace
        .document_task("project.plumb")
        .unwrap()
        .is_focused());
    assert!(!workspace
        .task_at("project.plumb", source.find("Child").unwrap())
        .unwrap()
        .is_focused());
    assert!(workspace
        .focus_document_task("project.plumb", "2026-09-21T11:00:00+08:00")
        .unwrap()
        .document_changes[0]
        .edits
        .is_empty());
    let unfocus = workspace
        .unfocus_document_task("project.plumb", "2026-09-21T11:00:00+08:00")
        .unwrap();
    source = apply_document_edit(source, "project.plumb", 3, unfocus).unwrap();
    workspace.insert("project.plumb", 4, source.clone());
    let focus = workspace
        .focus_document_task("project.plumb", "2026-09-21T12:00:00+08:00")
        .unwrap();
    source = apply_document_edit(source, "project.plumb", 4, focus).unwrap();
    workspace.insert("project.plumb", 5, source.clone());
    let task = workspace.document_task("project.plumb").unwrap();
    assert_eq!(task.focused.intervals.len(), 2);
    assert!(task.focused.list_form);
    let done = workspace
        .set_document_task_status(
            "project.plumb",
            TaskStatus::Done,
            "2026-09-21T13:00:00+08:00",
        )
        .unwrap();
    source = apply_document_edit(source, "project.plumb", 5, done).unwrap();
    workspace.insert("project.plumb", 6, source.clone());
    let task = workspace.document_task("project.plumb").unwrap();
    assert_eq!(task.state(), plumb_semantics::TaskState::Done);
    assert!(!task.has_open_focus_interval());
    assert_eq!(
        workspace
            .task_at("project.plumb", source.find("Child").unwrap())
            .unwrap()
            .state(),
        plumb_semantics::TaskState::Open
    );
    let remove = workspace.remove_document_task("project.plumb").unwrap();
    let result = apply_document_edit(source.clone(), "project.plumb", 6, remove).unwrap();
    assert_eq!(result, source.replacen("`+ task\n", "", 1));
    workspace.insert("project.plumb", 7, result);
    assert!(workspace.document_task("project.plumb").is_none());
    assert!(workspace
        .remove_document_task("project.plumb")
        .unwrap()
        .document_changes[0]
        .edits
        .is_empty());
}

#[test]
fn document_task_mark_rejects_invalid_root_fields_but_not_existing_child_diagnostics() {
    let mut workspace = Workspace::new();
    for fields in [
        "`= created bad\n",
        "`= due\n `- bad\n",
        "`= recur P1D\n",
        "`= priority nope\n",
        "`= focused bad\n",
        "`= priority 1\n`= priority 2\n",
    ] {
        let source = format!("`= title Project\n{fields}\nBody.\n");
        workspace.insert("project.plumb", 1, source.clone());
        assert!(
            workspace
                .mark_document_task("project.plumb", "2026-09-21T09:00:00+08:00")
                .is_err(),
            "{fields}"
        );
        assert_eq!(
            workspace.get("project.plumb").unwrap().parsed.source(),
            source
        );
    }
    workspace.insert(
        "project.plumb",
        1,
        "`- Invalid child\n `+ task\n `= due bad\n\n`- Conflict child\n `+ task\n `+ event\n",
    );
    assert!(workspace
        .mark_document_task("project.plumb", "2026-09-21T09:00:00+08:00")
        .is_ok());
}

#[test]
fn document_task_closure_is_atomic_on_clock_regression() {
    let source = "`+ task\n`= title Project\n\nBody.\n\n`= focused 2026-09-21T12:00:00+08:00--\n";
    let mut workspace = Workspace::new();
    workspace.insert("project.plumb", 1, source);
    for status in [TaskStatus::Done, TaskStatus::Canceled] {
        assert!(matches!(
            workspace.set_document_task_status(
                "project.plumb",
                status,
                "2026-09-21T11:00:00+08:00"
            ),
            Err(WorkspaceOperationError::Operation(
                TaskEditError::ClockRegression
            ))
        ));
        assert_eq!(
            workspace.get("project.plumb").unwrap().parsed.source(),
            source
        );
    }
}

#[test]
fn explicit_document_task_actions_do_not_target_adjacent_or_closed_children() {
    let source = "`- Closed child\n `+ task\n `= done 2026-09-21T09:00:00+08:00\n`+ task\n";
    let mut workspace = Workspace::new();
    workspace.insert("project.plumb", 1, source);
    let timestamp = "2026-09-21T10:00:00+08:00";
    assert!(matches!(
        workspace.focus_task("project.plumb", source.find("Closed").unwrap(), timestamp),
        Err(WorkspaceOperationError::Operation(
            TaskEditError::TaskAlreadyClosed
        ))
    ));
    assert!(matches!(
        workspace.set_task_status(
            "project.plumb",
            source.find("Closed").unwrap(),
            TaskStatus::Done,
            timestamp
        ),
        Err(WorkspaceOperationError::Operation(
            TaskEditError::TaskAlreadyClosed
        ))
    ));
    let edit = workspace
        .focus_document_task("project.plumb", timestamp)
        .unwrap();
    let updated = apply_document_edit(source.into(), "project.plumb", 1, edit).unwrap();
    workspace.insert("project.plumb", 2, updated.clone());
    assert!(workspace
        .document_task("project.plumb")
        .unwrap()
        .is_focused());
    assert!(!workspace
        .task_at("project.plumb", updated.find("Closed").unwrap())
        .unwrap()
        .is_focused());
}

#[test]
fn document_task_cannot_complete_while_its_first_list_task_dependency_is_open() {
    let source = "`- Child\n `+ task\n `@ child\n`+ task\n`= depends #child\n";
    let mut workspace = Workspace::new();
    workspace.insert("project.plumb", 1, source);
    let task = workspace.document_task("project.plumb").unwrap();
    assert_eq!(
        workspace
            .task_dependencies("project.plumb", &task)
            .unwrap()
            .value
            .len(),
        1
    );
    assert!(matches!(
        workspace.set_document_task_status(
            "project.plumb",
            TaskStatus::Done,
            "2026-09-21T10:00:00+08:00"
        ),
        Err(WorkspaceOperationError::Operation(
            TaskEditError::TaskBlocked
        ))
    ));
}

#[test]
fn document_dependency_completion_includes_paths_and_excludes_self_and_existing() {
    for disk in [false, true] {
        let mut workspace = if disk {
            Workspace::with_sqlite_store(SqliteSemanticStore::open_in_memory().unwrap())
        } else { Workspace::new() };
        let source = "`+ task\n`= title Source\n";
        workspace.open_document("source.plumb", 1, source);
        for (path, source) in [
            (
                "Project Plan.plumb",
                "`+ task\n`= title Plan\n\n`- Review\n `+ task\n `@ review\n",
            ),
            ("ordinary.plumb", "No task.\n"),
        ] {
            if disk { workspace.insert_disk(path, 1, source).unwrap(); }
            else { workspace.insert(path, 1, source); }
        }
        let mut context = TaskDependencyCompletionContext {
            id_replace: None,
            replace: 0..0, query: String::new(), task_range: 0..source.len(), existing: Vec::new(),
        };
        let result = workspace
            .complete_task_dependency("source.plumb", &context)
            .unwrap()
            .value;
        assert_eq!(
            result
                .iter()
                .map(|candidate| candidate.label.as_str())
                .collect::<Vec<_>>(),
            ["Project Plan.plumb", "Project Plan.plumb#"]
        );
        context.existing.push(TaskReferenceTarget::Document {
            path: "Project Plan.plumb".into(),
        });
        let result = workspace
            .complete_task_dependency("source.plumb", &context)
            .unwrap()
            .value;
        assert_eq!(
            result
                .iter()
                .map(|candidate| candidate.label.as_str())
                .collect::<Vec<_>>(),
            ["Project Plan.plumb#"]
        );
    }
}

#[test]
fn task_tree_query_preserves_nonmatching_ancestors_without_counting_them_as_matches() {
    for disk in [false, true] {
        let mut workspace = if disk {
            Workspace::with_sqlite_store(SqliteSemanticStore::open_in_memory().unwrap())
        } else { Workspace::new() };
        let source = "`+ task\n`= title Project\n`= done 2026-09-21T09:00:00+08:00\n\n`- Parent\n `+ task\n\n `- Needle\n  `+ task\n\n`- Other\n `+ task\n";
        if disk { workspace.insert_disk("project.plumb", 1, source).unwrap(); }
        else { workspace.insert("project.plumb", 1, source); }
        let query = TaskPageQuery {
            root: PathBuf::from("."), text: "Needle".into(), filter_groups: Vec::new(),
            sort: vec![TaskSortOrder::Source], limit: 10, cursor: None, workspace_revision: 1,
            now: DateTime::parse_from_rfc3339("2026-09-21T10:00:00+08:00").unwrap(),
        };
        let ordinary = workspace.query_task_page(&query).unwrap().value;
        assert_eq!(ordinary.tasks.len(), 1);
        let tree = workspace.query_task_tree_page(&query).unwrap().value;
        assert_eq!(tree.tasks.iter().map(|item| (item.task.title.as_str(), item.matched)).collect::<Vec<_>>(),
            [("Project", false), ("Parent", false), ("Needle", true)]);
        assert!(tree.complete);
    }
}

#[test]
fn task_tree_pages_keep_whole_documents_and_reject_cross_mode_and_stale_cursors() {
    let mut workspace = Workspace::new();
    for path in ["a.plumb", "b.plumb"] {
        workspace.insert(
            path,
            1,
            "`+ task\n\n`- Parent\n `+ task\n\n `- Needle\n  `+ task\n",
        );
    }
    let mut query = TaskPageQuery {
        root: PathBuf::from("."), text: "Needle".into(), filter_groups: Vec::new(),
        sort: vec![TaskSortOrder::Source], limit: 1, cursor: None, workspace_revision: 1,
        now: DateTime::parse_from_rfc3339("2026-09-21T10:00:00+08:00").unwrap(),
    };
    let first = workspace.query_task_tree_page(&query).unwrap().value;
    assert!(!first.complete);
    assert_eq!(first.tasks.len(), 3);
    assert!(first.tasks.iter().all(|task| task.path == Path::new("a.plumb")));
    query.cursor = first.next_cursor;
    assert!(workspace.query_task_page(&query).is_err());
    let last = workspace.query_task_tree_page(&query).unwrap().value;
    assert_eq!(last.tasks.len(), 3);
    assert_eq!(last.tasks.iter().filter(|task| task.matched).count(), 1);
    assert!(last.tasks.iter().all(|task| task.path == Path::new("b.plumb")));
    assert!(last.complete);
    assert!(last.next_cursor.is_none());
    query.workspace_revision += 1;
    assert!(workspace.query_task_tree_page(&query).is_err());
}

#[test]
fn escaped_task_reference_renames_preserve_decoded_paths_and_anchor_components() {
    for spelling in [
        "{项目 `{计划`}.plumb#build}",
        "`\"项目 {计划}.plumb#build\"",
    ] {
        let path = "项目 {计划}.plumb";
        let source = format!("`+ task\n`= prev {spelling}\n`= depends {spelling}\n");
        let mut workspace = Workspace::new();
        workspace.insert(path, 1, "`+ task\n\n`- Build\n `+ task\n `@ build\n");
        workspace.insert("source.plumb", 1, &source);
        let offset = source.find("#build").unwrap() + 1;
        let target = workspace.anchor_rename_target_at("source.plumb", offset).unwrap();
        let renamed = workspace.rename_anchor(&target, "renamed").unwrap();
        let edits = renamed.document_changes.iter().find(|change| change.path == Path::new("source.plumb")).unwrap();
        let updated = apply_text_edits(source.clone(), edits.edits.clone()).unwrap();
        let parsed = plumb_syntax::parse(&updated);
        let task = plumb_semantics::analyze_tasks(parsed.valid_syntax().unwrap()).document_task().unwrap().to_owned();
        assert_eq!(task.prev.unwrap().value, format!("{path}#renamed"));
        assert_eq!(task.depends[0].source, format!("{path}#renamed"));

        let target = workspace.path_rename_target_at("source.plumb", source.find("项目").unwrap()).unwrap();
        let replacement = "新 {计划} \".plumb";
        let renamed = workspace.rename_document(&target, replacement).unwrap();
        let edits = renamed.document_changes.iter().find(|change| change.path == Path::new("source.plumb")).unwrap();
        let updated = apply_text_edits(source.clone(), edits.edits.clone()).unwrap();
        let parsed = plumb_syntax::parse(&updated);
        assert!(parsed.is_valid(), "{updated}: {:?}", parsed.diagnostics);
        let task = plumb_semantics::analyze_tasks(parsed.valid_syntax().unwrap()).document_task().unwrap().to_owned();
        assert_eq!(task.prev.unwrap().value, format!("{replacement}#build"));
        assert_eq!(task.depends[0].source, format!("{replacement}#build"));
    }
}

#[test]
fn completion_after_escaped_path_replaces_only_the_anchor() {
    for spelling in ["{项目 `{计划`}.plumb#bu}", "`\"项目 {计划}.plumb#bu\""] {
        let source = format!("`+ task\n`= depends {spelling}\n");
        let mut workspace = Workspace::new();
        workspace.insert("source.plumb", 1, &source);
        workspace.insert("项目 {计划}.plumb", 1, "`- Build\n `+ task\n `@ build\n");
        let green = plumb_syntax::GreenDocument::parse(&source);
        let offset = source.find("#bu").unwrap() + 3;
        let context = plumb_semantics::green_task_dependency_completion_context(&green, offset).unwrap();
        let candidates = workspace.complete_task_dependency("source.plumb", &context).unwrap().value;
        let candidate = candidates.iter().find(|candidate| candidate.label == "build").unwrap();
        assert_eq!(&source[candidate.replace.clone()], "bu");
        let mut updated = source.clone();
        updated.replace_range(candidate.replace.clone(), &candidate.new_text);
        let parsed = plumb_syntax::parse(&updated);
        let task = plumb_semantics::analyze_tasks(parsed.valid_syntax().unwrap()).document_task().unwrap().to_owned();
        assert_eq!(task.depends[0].source, "项目 {计划}.plumb#build");
    }
}

#[test]
fn document_parent_placement_creates_root_list_task_without_wrapping_document() {
    let source = "`+ task\n`= title Project\n\nBody.\n";
    let mut workspace = Workspace::new();
    workspace.insert("project.plumb", 1, source);
    let placement = TaskPlacement {
        parent: Some(0..source.len()),
        after: None,
    };
    let edit = workspace
        .create_task(
            "project.plumb",
            &TaskAuthoringInput {
                title: "Child".into(),
                ..Default::default()
            },
            &placement,
            "2026-09-21T10:00:00+08:00",
        )
        .unwrap();
    let updated = apply_text_edits(source.into(), edit.document_changes[0].edits.clone()).unwrap();
    assert!(updated.starts_with(source));
    assert!(updated.contains("\n`- Child\n"));
    let parsed = plumb_syntax::parse(&updated);
    let tasks = plumb_semantics::analyze_tasks(parsed.valid_syntax().unwrap());
    assert_eq!(tasks.tasks.len(), 2);
    assert_eq!(tasks.tasks.get(1).unwrap().depth, 1);
}

#[test]
fn document_task_cursor_region_controls_new_fields_and_preserves_other_regions() {
    let source = "`= title Project\n\n`+ custom\n\n`= priority 1\n\nBody unchanged\n";
    let mut workspace = Workspace::new();
    workspace.insert("regions.plumb", 1, source);
    let timestamp = "2026-09-21T09:00:00+08:00";
    let edit = workspace
        .mark_document_task_at(
            "regions.plumb",
            timestamp,
            Some(source.find("priority").unwrap()),
        )
        .unwrap();
    let marked = apply_document_edit(source.into(), "regions.plumb", 1, edit).unwrap();
    let prefix = "`= title Project\n\n`+ custom\n\n";
    assert!(marked.starts_with(prefix));
    assert!(marked.contains("`= priority 1\n`= created  2026-09-21T09:00:00+08:00\n\n`+ task"));
    workspace.insert("regions.plumb", 2, marked.clone());
    let edit = workspace
        .focus_document_task_at(
            "regions.plumb",
            timestamp,
            Some(marked.find("priority").unwrap()),
        )
        .unwrap();
    let focused = apply_document_edit(marked.clone(), "regions.plumb", 2, edit).unwrap();
    assert!(focused.starts_with(prefix));
    assert!(focused.find("`= focused").unwrap() < focused.find("`+ task").unwrap());
    workspace.insert("regions.plumb", 3, focused.clone());
    // A cursor in the other region must update the existing field in place.
    let edit = workspace.unfocus_document_task_at("regions.plumb", "2026-09-21T10:00:00+08:00", Some(2)).unwrap();
    let unfocused = apply_document_edit(focused, "regions.plumb", 3, edit).unwrap();
    assert!(unfocused.starts_with(prefix));
    assert_eq!(unfocused.matches("`= focused").count(), 1);
    assert!(unfocused.contains("09:00:00+08:00--2026-09-21T10:00:00+08:00"));
    workspace.insert("regions.plumb", 2, marked.clone());
    for status in [TaskStatus::Done, TaskStatus::Canceled] {
        let edit = workspace
            .set_document_task_status_at(
                "regions.plumb",
                status,
                timestamp,
                Some(marked.find("priority").unwrap()),
            )
            .unwrap();
        let result = apply_document_edit(marked.clone(), "regions.plumb", 2, edit).unwrap();
        assert!(result.starts_with(prefix));
        let field = if status == TaskStatus::Done { "`= done" } else { "`= canceled" };
        assert!(result.find(field).unwrap() < result.find("`+ task").unwrap());
        assert!(result.ends_with("\n\nBody unchanged\n"));
    }
}

#[test]
fn task_tree_refresh_retains_documents_beyond_soft_limit_and_continues_without_gaps() {
    for disk in [false, true] {
        let mut workspace = if disk {
            Workspace::with_sqlite_store(SqliteSemanticStore::open_in_memory().unwrap())
        } else { Workspace::new() };
        for path in ["a.plumb", "b.plumb", "c.plumb", "d.plumb"] {
            let source = "`+ task\n\n`- Needle\n `+ task\n `@ needle\n";
            if disk { workspace.insert_disk(path, 1, source).unwrap(); }
            else { workspace.insert(path, 1, source); }
        }
        let mut query = TaskPageQuery {
            root: PathBuf::from("."), text: "Needle".into(), filter_groups: Vec::new(),
            sort: vec![TaskSortOrder::Source], limit: 1, cursor: None, workspace_revision: 2,
            now: DateTime::parse_from_rfc3339("2026-09-21T10:00:00+08:00").unwrap(),
        };
        let retained = [PathBuf::from("c.plumb"), PathBuf::from("deleted.plumb")];
        let page = workspace.query_task_tree_page_retaining(&query, &retained).unwrap().value;
        assert_eq!(page.tasks.len(), 6);
        assert_eq!(page.tasks.iter().filter(|task| task.matched).count(), 3);
        assert_eq!(page.tasks.last().unwrap().path, Path::new("c.plumb"));
        assert!(!page.complete);
        query.cursor = page.next_cursor;
        let next = workspace.query_task_tree_page(&query).unwrap().value;
        assert_eq!(next.tasks.len(), 2);
        assert!(next.tasks.iter().all(|task| task.path == Path::new("d.plumb")));
        assert!(next.complete);
        query.cursor = None;
        let removed = workspace.query_task_tree_page_retaining(&query, &[PathBuf::from("missing.plumb")]).unwrap().value;
        assert_eq!(removed.tasks.len(), 2);
        let all = workspace.query_task_tree_page_retaining(&query, &[PathBuf::from("d.plumb")]).unwrap().value;
        assert!(all.complete);
        assert!(all.next_cursor.is_none());
    }
}

#[test]
fn event_authoring_round_trips_open_interval_and_closure() {
    let mut workspace = Workspace::new();
    let mut source = String::new();
    workspace.insert("day.plumb", 1, &source);
    let mut input = EventInput {
        title: "Working".into(), at: None,
        start: Some("2026-09-26T08:00:00+08:00".into()), end: None, tasks: Vec::new(),
    };
    let edit = workspace.create_event("day.plumb", &input).unwrap();
    source = apply_document_edit(source, "day.plumb", 1, edit).unwrap();
    assert!(source.contains("08:00-- Working"));
    for (revision, end) in [(2, Some("2026-09-26T09:00:00+08:00")), (3, None)] {
        workspace.insert("day.plumb", revision, &source);
        let event = workspace.get("day.plumb").unwrap().current.as_ref().unwrap().output.events().events.get(0).unwrap();
        input.end = end.map(str::to_string);
        let edit = workspace.update_event("day.plumb", event.range.clone(), &input).unwrap();
        source = apply_document_edit(source, "day.plumb", revision, edit).unwrap();
        workspace.insert("day.plumb", revision + 1, &source);
        let event = workspace.get("day.plumb").unwrap().current.as_ref().unwrap().output.events().events.get(0).unwrap();
        assert_eq!(event.is_running(), end.is_none());
        assert_eq!(event.end.is_some(), end.is_some());
    }
}

#[test]
fn category_value_completion_collects_all_sets_and_overlays_disk() {
    let mut workspace =
        Workspace::with_sqlite_store(SqliteSemanticStore::open_in_memory().unwrap());
    workspace.insert_disk("vocabulary.plumb", 1, "`= event-category research\n\n`- No id\n `= event-category\n  `- work\n  `- phd misc\n  `- work\n\n`. Another\n `= event-category `\"{literal ` value}\"\n").unwrap();
    workspace
        .insert_disk("overlay.plumb", 1, "`= event-category stale\n")
        .unwrap();
    workspace.open_document("overlay.plumb", 2, "`= event-category current\n");
    let context = plumb_semantics::EventCategoryCompletionContext {
        query: String::new(),
        replace: 10..12,
    };
    let candidates = workspace.complete_event_category(&context).unwrap().value;
    assert_eq!(
        candidates
            .iter()
            .map(|c| c.label.as_str())
            .collect::<Vec<_>>(),
        ["current", "literal ` value", "phd misc", "research", "work"]
    );
    for candidate in candidates {
        assert_eq!(candidate.replace, 10..12);
        let mut rendered = Workspace::new();
        rendered.insert(
            "test.plumb",
            1,
            format!("`= event-category {}\n", candidate.new_text),
        );
        let values = rendered.complete_event_category(&context).unwrap().value;
        assert_eq!(values[0].label, candidate.label);
    }
    workspace.open_document("overlay.plumb", 3, "`= event-category {broken\n");
    assert!(!workspace
        .complete_event_category(&context)
        .unwrap()
        .value
        .iter()
        .any(|c| c.label == "current"));
    workspace
        .insert_disk("vocabulary.plumb", 2, "`= event-category replacement\n")
        .unwrap();
    assert!(!workspace
        .complete_event_category(&context)
        .unwrap()
        .value
        .iter()
        .any(|c| c.label == "work"));
    workspace
        .insert_disk("literal.plumb", 1, "`= event-category {ph* misc}\n")
        .unwrap();
    let context = plumb_semantics::EventCategoryCompletionContext {
        query: "ph*".into(),
        replace: 0..2,
    };
    assert_eq!(
        workspace.complete_event_category(&context).unwrap().value[0].label,
        "ph* misc"
    );
    workspace
        .insert_disk("vocabulary.plumb", 3, "`= event-category {phd misc}\n")
        .unwrap();
    let context = plumb_semantics::EventCategoryCompletionContext {
        query: "phd".into(),
        replace: 0..2,
    };
    assert_eq!(
        workspace.complete_event_category(&context).unwrap().value[0].label,
        "phd misc"
    );
}

#[test]
fn explicit_id_on_property_targets_its_owner() {
    let source = "`- Work\n `= event-category\n  `- research\n";
    let mut workspace = Workspace::new();
    workspace.insert("work.plumb", 1, source);
    for offset in [
        source.find("event-category").unwrap(),
        source.find("research").unwrap(),
    ] {
        let edit = workspace.add_explicit_id("work.plumb", offset).unwrap();
        let result = apply_single_edit(source, &edit);
        assert!(result.contains(" `@ work\n"), "{result}");
        assert!(!result.contains("  `@"), "{result}");
    }
    workspace.insert("work.plumb", 2, "`= title Work\n");
    assert_eq!(workspace.add_explicit_id("work.plumb", 5), Err(ExplicitIdError::BlockNotFound));
    workspace.insert("work.plumb", 3, "`- Work\n `@ work\n `= key value\n");
    assert_eq!(workspace.add_explicit_id("work.plumb", 23), Err(ExplicitIdError::IdAlreadyExists));
}

#[test]
fn batched_reverse_references_keep_explicit_events_and_deduplicate_implicit_links() {
    let mut workspace = Workspace::new();
    workspace.open_document("target.plumb", 1, "`- Target\n `+ task\n `@ target\n");
    workspace.open_document("events.plumb", 1,
        "`= date 2026-09-28\n`= timezone +08:00\n\n`- 10:00 `->{target.plumb#target}\n `+ event\n\n`- 11:00 Explicit\n `+ event\n `= tasks target.plumb#target\n\n`- 12:00 `->{elsewhere.plumb#missing}\n `+ event\n");
    let ids = HashSet::from(["target".to_owned()]);
    let batched = workspace
        .reverse_references_for_document("target.plumb", &ids)
        .unwrap()
        .value;
    assert_eq!(batched.document.len(), 2);
    assert_eq!(batched.anchors["target"].len(), 2);
    assert_eq!(
        batched.document.len(),
        workspace
            .references_to_document("target.plumb")
            .unwrap()
            .value
            .len()
    );
    assert_eq!(
        batched.anchors["target"].len(),
        workspace
            .references_to("target.plumb", "target")
            .unwrap()
            .value
            .len()
    );
}

#[test]
fn reverse_query_does_not_decode_unrelated_target_anchors() {
    let store = SqliteSemanticStore::open_in_memory().unwrap();
    let mut workspace = Workspace::with_sqlite_store(store.clone());
    workspace
        .insert_disk("unrelated.plumb", 1, "`- Broken\n `+ task\n `@ broken\n")
        .unwrap();
    store
        .execute_batch_for_test("UPDATE anchors SET record = X'FF'")
        .unwrap();
    workspace.open_document("target.plumb", 1, "`# Target\n `@ target\n");
    workspace.open_document("source.plumb", 1,
        "`= date 2026-09-28\n`= timezone +08:00\n\n`- 10:00 `->{unrelated.plumb#broken}\n `+ event\n\n`- Task\n `+ task\n `= depends unrelated.plumb#broken\n\n`- 11:00 Explicit\n `+ event\n `= tasks unrelated.plumb#broken\n");
    let reverse = workspace
        .reverse_references_for_document("target.plumb", &HashSet::from(["target".to_owned()]))
        .unwrap()
        .value;
    assert!(reverse.document.is_empty());
    assert!(reverse.anchors.is_empty());
    assert!(workspace
        .anchors_named(Path::new("unrelated.plumb"), "broken")
        .is_err());
}

#[test]
fn query_store_version_detects_local_and_other_connection_writes() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("index.sqlite");
    let store = SqliteSemanticStore::open(&path).unwrap();
    let other = SqliteSemanticStore::open(&path).unwrap();
    let workspace = Workspace::with_sqlite_store(store.clone());
    let before = workspace.query_store_version().unwrap();
    assert_eq!(before, workspace.query_store_version().unwrap());
    store
        .execute_batch_for_test(
            "CREATE TABLE version_probe (value INTEGER); INSERT INTO version_probe VALUES (1)",
        )
        .unwrap();
    let local = workspace.query_store_version().unwrap();
    assert_ne!(before, local);
    other
        .execute_batch_for_test("UPDATE version_probe SET value = 2")
        .unwrap();
    assert_ne!(local, workspace.query_store_version().unwrap());
}

#[test]
fn recurring_closure_reports_exact_generated_identity_for_both_statuses() {
    for status in [TaskStatus::Done, TaskStatus::Canceled] {
        for explicit_id in ["", " `@ original\n"] {
            let source = format!("`- Routine\n `+ task\n{explicit_id} `= due 2026-01-31T09:00:00+08:00\n `= recur P1M\n`- Collision\n `@ routine-2026-02-28\n");
            let mut workspace = Workspace::new();
            workspace.insert("tasks.plumb", 1, &source);
            let edit = workspace.set_task_status("tasks.plumb", 0, status, "2026-01-31T10:00:00+08:00").unwrap();
            let generated = edit.generated_task.clone().unwrap();
            let updated = apply_document_edit(source, "tasks.plumb", 1, edit).unwrap();
            workspace.insert("tasks.plumb", 2, &updated);
            let entry = workspace.get("tasks.plumb").unwrap();
            let output = &entry.current.as_ref().unwrap().output;
            let task = output.tasks().tasks.iter().find(|task| task.id.as_ref().map(|id| &id.value) == generated.id.as_ref()).unwrap();
            assert_eq!(generated.path, PathBuf::from("tasks.plumb"));
            assert_ne!(generated.id.as_deref(), Some("routine-2026-02-28"));
            assert_eq!(task.state(), TaskState::Open);
            assert_eq!(task.due.as_ref().unwrap().value, "2026-02-28T09:00:00+08:00");
        }
        let mut workspace = Workspace::new();
        workspace.insert("plain.plumb", 1, "`- Plain\n `+ task\n");
        assert!(workspace.set_task_status("plain.plumb", 0, status, "2026-01-31T10:00:00+08:00").unwrap().generated_task.is_none());
    }
}

#[test]
fn task_selection_is_projected_without_changing_tree_membership_or_pages() {
    for disk in [false, true] {
        let mut workspace = if disk {
            Workspace::with_sqlite_store(SqliteSemanticStore::open_in_memory().unwrap())
        } else { Workspace::new() };
        let mut insert = |path: &str, source: &str| {
            if disk { workspace.insert_disk(path, 1, source).unwrap(); }
            else { workspace.insert(path, 1, source); }
        };
        insert("a.plumb", "`- Alpha\n `+ task\n `@ a\n");
        insert("z.plumb", "`+ task\n`= title Project\n`- Target\n `+ task\n `@ target\n `= priority 3\n");
        let selected = TaskRef { path: PathBuf::from("z.plumb"), id: Some("target".into()) };
        let mut query = TaskPageQuery {
            root: PathBuf::from("."), text: String::new(), filter_groups: Vec::new(),
            sort: vec![TaskSortOrder::Source], limit: 1, cursor: None, workspace_revision: 1,
            now: DateTime::parse_from_rfc3339("2026-09-21T10:00:00+08:00").unwrap(),
        };
        for text in ["", "Alpha", "Target", "No matching task"] {
            query.text = text.into();
            let plain = workspace.query_task_tree_page(&query).unwrap().value;
            for _ in 0..2 {
                let page = workspace.query_task_tree_page_with_selection(&query, &[], Some(&selected)).unwrap().value;
                assert_eq!(page.hydrated_records, plain.hydrated_records + usize::from(!page.tasks.iter().any(|task| task.task.id.as_ref().is_some_and(|id| id.value == "target"))));
                assert_eq!(page.tasks, plain.tasks);
                assert_eq!(page.next_cursor, plain.next_cursor);
                assert_eq!(page.complete, plain.complete);
                assert_eq!(page.selected_in_results, text == "" || text == "Target");
                assert_eq!(page.selected.as_ref().unwrap().task.title, "Target");
                assert_eq!(page.selected.as_ref().unwrap().task.priority, Some(3));
            }
        }
        query.text = "Target".into();
        let document = TaskRef { path: selected.path.clone(), id: None };
        let page = workspace.query_task_tree_page_with_selection(&query, &[], Some(&document)).unwrap().value;
        assert!(page.selected_in_results, "nonmatching ancestors belong to the tree");
        assert!(!page.selected.unwrap().matched);
        let missing = TaskRef { path: selected.path.clone(), id: Some("deleted".into()) };
        assert!(workspace.query_task_tree_page_with_selection(&query, &[], Some(&missing)).unwrap().value.selected.is_none());
        // Unrelated growth does not enlarge the selection projection or page.
        query.text.clear();
        let before = workspace.query_task_tree_page_with_selection(&query, &[], Some(&selected)).unwrap().value;
        for i in 0..20 {
            let path = format!("other-{i}.plumb");
            let source = "`- Unrelated\n `+ task\n `@ unrelated\n";
            if disk { workspace.insert_disk(&path, 1, source).unwrap(); }
            else { workspace.insert(&path, 1, source); }
        }
        let after = workspace.query_task_tree_page_with_selection(&query, &[], Some(&selected)).unwrap().value;
        assert_eq!(before.tasks, after.tasks);
        assert_eq!(before.selected, after.selected);
        assert_eq!(before.hydrated_records, after.hydrated_records);
    }
}

#[test]
fn task_selection_tracks_overlay_deletion_recovery_and_snapshot_boundaries() {
    let store = SqliteSemanticStore::open_in_memory().unwrap();
    let mut workspace = Workspace::with_sqlite_store(store.clone());
    let source = "`- Selected\n `+ task\n `@ target\n `= priority 1\n";
    workspace.insert_disk("a.plumb", 1, source).unwrap();
    let snapshot = workspace.with_updated_store(store.readonly_snapshot().unwrap());
    let selected = TaskRef { path: PathBuf::from("a.plumb"), id: Some("target".into()) };
    let query = TaskPageQuery {
        root: PathBuf::from("."), text: "excluded".into(), filter_groups: Vec::new(),
        sort: vec![TaskSortOrder::Source], limit: 1, cursor: None, workspace_revision: 1,
        now: DateTime::parse_from_rfc3339("2026-09-21T10:00:00+08:00").unwrap(),
    };
    let project = |workspace: &Workspace| workspace.query_task_tree_page_with_selection(&query, &[], Some(&selected)).unwrap().value;
    workspace.insert("a.plumb", 2, source.replace("priority 1", "priority 7"));
    let overlay = project(&workspace);
    assert_eq!(overlay.selected.unwrap().task.priority, Some(7));
    assert_eq!(overlay.hydrated_records, 1);
    workspace.close_document("a.plumb");
    assert_eq!(project(&workspace).selected.unwrap().task.priority, Some(1));
    workspace.remove_disk("a.plumb").unwrap();
    assert!(project(&workspace).selected.is_none());
    assert_eq!(project(&snapshot).selected.unwrap().task.priority, Some(1));
    workspace.insert_disk("a.plumb", 3, source.replace("priority 1", "priority 9")).unwrap();
    let recovered = project(&workspace);
    assert_eq!(recovered.selected.as_ref().unwrap().task.priority, Some(9));
    let mut cold = Workspace::new();
    cold.insert("a.plumb", 3, source.replace("priority 1", "priority 9"));
    assert_eq!(recovered, project(&cold));
}


#[test]
fn focus_edits_report_the_exact_anonymous_owner_and_preserve_source_identity() {
    let path = PathBuf::from("focus.plumb");
    let source = "`- Same title\n `+ task\n`- Parent\n `+ task\n `- Same title 中文\n  `+ task\n  `= priority 50\n";
    let mut workspace = Workspace::new();
    workspace.insert(&path, 1, source);
    let start = source.find("`- Same title 中文").unwrap();
    for (revision, focus) in [(1, true), (2, true), (3, false), (4, false)] {
        let edit = if focus {
            workspace.focus_task(&path, start, "2026-11-03T08:00:00+08:00")
        } else {
            workspace.unfocus_task(&path, start, "2026-11-03T09:00:00+08:00")
        }.unwrap();
        let retained = edit.retained_task.as_ref().unwrap();
        assert_eq!(retained.path, path);
        assert_eq!(retained.start, start);
        let current = workspace.get(&path).unwrap().parsed.source().to_string();
        let updated = apply_document_edit(current, &path, revision, edit).unwrap();
        assert!(!updated.contains("`@"));
        workspace.insert(&path, revision + 1, updated);
        let target = workspace.get(&path).unwrap().current.as_ref().unwrap().output.tasks().tasks.iter()
            .find(|task| task.source_key() == start).unwrap();
        assert_eq!(target.title, "Same title 中文");
        assert_eq!(target.is_focused(), focus);
    }
}

#[test]
fn source_selection_requires_matching_revision_in_memory_and_persistent_facts() {
    for disk in [false, true] {
        let mut workspace = if disk { Workspace::with_sqlite_store(SqliteSemanticStore::open_in_memory().unwrap()) }
            else { Workspace::new() };
        let path = PathBuf::from("selection.plumb");
        let source = "`- Neighbor\n `+ task\n`- Target\n `+ task\n";
        if disk { workspace.insert_disk(&path, 2, source).unwrap(); } else { workspace.insert(&path, 2, source); }
        let query = TaskPageQuery {
            root: PathBuf::from("."), text: "Neighbor".into(), filter_groups: Vec::new(),
            sort: vec![TaskSortOrder::Source], limit: 1, cursor: None, workspace_revision: 2,
            now: DateTime::parse_from_rfc3339("2026-11-03T10:00:00+08:00").unwrap(),
        };
        for revision in [1, 2, 3] {
            let selected = TaskSelection::Source { path: path.clone(), start: source.find("`- Target").unwrap(), revision };
            let page = workspace.query_task_tree_page_with_selection_target(&query, &[], Some(&selected)).unwrap().value;
            assert_eq!(page.tasks.len(), 1);
            assert_eq!(page.tasks[0].task.title, "Neighbor");
            assert!(!page.selected_in_results);
            assert_eq!(page.selected.is_some(), revision == 2);
            assert_eq!(page.hydrated_records, 1 + usize::from(revision == 2));
            if let Some(task) = page.selected { assert_eq!(task.task.title, "Target"); }
        }
    }
}

/// Authoring rank of a direct declaration child on a non-document owner.
fn declaration_rank(block: &plumb_syntax::Block) -> Option<u8> {
    let plumb_syntax::Block::Parsed(parsed) = block else {
        return None;
    };
    match parsed.mark.as_ref()?.marker.as_str() {
        "@" if parsed.children.is_empty() => Some(0),
        "+" if parsed.children.is_empty() => Some(1),
        "=" => Some(2),
        _ => None,
    }
}

/// Every marked non-declaration owner lists id, facets, then properties.
fn assert_declarations_in_authoring_order(source: &str) {
    fn visit(source: &str, blocks: &[plumb_syntax::Block]) {
        for block in blocks {
            let plumb_syntax::Block::Parsed(parsed) = block else {
                continue;
            };
            if parsed.mark.as_ref().is_some_and(|mark| mark.marker == "=") {
                continue;
            }
            let ranks = parsed
                .children
                .iter()
                .filter_map(declaration_rank)
                .collect::<Vec<_>>();
            assert!(
                ranks.windows(2).all(|pair| pair[0] <= pair[1]),
                "declarations out of order in {:?}:\n{source}",
                &source[parsed.range.clone()]
            );
            visit(source, &parsed.children);
        }
    }
    let parsed = parse(source);
    assert!(parsed.is_valid(), "{source}\n{:?}", parsed.diagnostics);
    visit(source, &parsed.syntax.blocks);
}

fn apply_workspace_edit(source: &str, operation: &WorkspaceEdit) -> String {
    assert_eq!(operation.document_changes.len(), 1);
    let mut edits = operation.document_changes[0].edits.clone();
    edits.sort_by_key(|edit| std::cmp::Reverse(edit.range.start));
    let mut edited = source.to_string();
    for edit in edits {
        edited.replace_range(edit.range, &edit.new_text);
    }
    edited
}

#[test]
fn edit_operations_write_declarations_in_authoring_order() {
    let source = "`- Plain\n\n `@ plain\n\n Body\n\n`- Work\n\n `@ work\n\n `+ task\n\n `= created 2026-11-01T09:00:00+08:00\n\n`- 11:00--11:20 review\n\n `@ mine\n\n`- Monthly\n\n `+ task\n\n `= due 2026-11-30T09:00:00+08:00\n `= recur P1M\n";
    assert_declarations_in_authoring_order(source);
    let mut workspace = Workspace::new();
    workspace.insert("order.plumb", 1, source);
    let timestamp = "2026-11-24T10:00:00+08:00";
    let now = DateTime::parse_from_rfc3339(timestamp).unwrap();
    let offset = |needle: &str| source.find(needle).unwrap();
    let task_range = |needle: &str| {
        workspace
            .tasks_for_path(Path::new("order.plumb"))
            .unwrap()
            .into_iter()
            .find(|task| task.range.contains(&offset(needle)))
            .unwrap()
            .range
    };

    let operations = [
        workspace
            .convert_item_to_task("order.plumb", offset("Plain"), timestamp)
            .unwrap(),
        workspace
            .set_task_status("order.plumb", offset("Work"), TaskStatus::Done, timestamp)
            .unwrap(),
        workspace
            .focus_task("order.plumb", offset("Work"), timestamp)
            .unwrap(),
        workspace
            .add_explicit_id("order.plumb", offset("Monthly"))
            .unwrap(),
        workspace
            .add_task_created("order.plumb", offset("Monthly"), timestamp)
            .unwrap(),
        workspace
            .set_task_status("order.plumb", offset("Monthly"), TaskStatus::Done, timestamp)
            .unwrap(),
        workspace
            .convert_event_shorthand("order.plumb", offset("review"), now)
            .unwrap(),
        workspace
            .create_task(
                "order.plumb",
                &TaskAuthoringInput {
                    title: "Created".into(),
                    due: Some("2026-12-01T09:00:00+08:00".into()),
                    ..TaskAuthoringInput::default()
                },
                &TaskPlacement::default(),
                timestamp,
            )
            .unwrap(),
        workspace
            .update_task(
                "order.plumb",
                task_range("Work"),
                &TaskAuthoringInput {
                    title: "Work".into(),
                    due: Some("2026-12-01T09:00:00+08:00".into()),
                    ..TaskAuthoringInput::default()
                },
                timestamp,
            )
            .unwrap(),
    ];
    for operation in &operations {
        assert_declarations_in_authoring_order(&apply_workspace_edit(source, operation));
    }
    let converted = apply_workspace_edit(source, &operations[0]);
    assert!(
        converted.starts_with("`- Plain\n\n `@ plain\n\n `+ task\n\n `= created 2026-11-24T10:00:00+08:00\n\n Body\n"),
        "{converted}"
    );
}

#[test]
fn edit_operations_never_move_existing_declarations() {
    let source = "`- Odd\n\n `= due 2026-11-30T09:00:00+08:00\n\n `@ odd\n";
    let mut workspace = Workspace::new();
    workspace.insert("odd.plumb", 1, source);
    let converted = apply_workspace_edit(
        source,
        &workspace
            .convert_item_to_task("odd.plumb", 2, "2026-11-24T10:00:00+08:00")
            .unwrap(),
    );
    let parsed = parse(&converted);
    let plumb_syntax::Block::Parsed(item) = &parsed.syntax.blocks[0] else {
        panic!("item is parsed");
    };
    let ranks = item
        .children
        .iter()
        .filter_map(declaration_rank)
        .collect::<Vec<_>>();
    // The facet precedes the first property; existing disorder stays.
    assert_eq!(ranks, [1, 2, 0, 2], "{converted}");
    assert!(converted.find("`= due").unwrap() < converted.find("`@ odd").unwrap());
}

#[test]
fn editing_settings_follow_the_deepest_root_and_control_property_alignment() {
    let source = "`- Ship\n\n `+ task\n\n `@ ship\n\n `= created 2026-09-20T09:00:00+08:00\n";
    let mut workspace = Workspace::new();
    workspace.insert("/notes/inner/tasks.plumb", 1, source);
    let generation = workspace.get("/notes/inner/tasks.plumb").unwrap().revision;
    let complete = |workspace: &Workspace| {
        let edit = workspace
            .set_task_status_by_id(
                "/notes/inner/tasks.plumb",
                "ship",
                TaskStatus::Done,
                "2026-09-20T11:00:00+08:00",
            )
            .unwrap();
        apply_single_edit(source, &edit)
    };
    assert!(complete(&workspace).contains("`= done    2026-09-20T11:00:00+08:00\n"));
    workspace.set_editing_settings("/notes", EditingSettings { property_alignment: PropertyAlignment::Always });
    workspace.set_editing_settings("/notes/inner", EditingSettings { property_alignment: PropertyAlignment::Never });
    assert_eq!(workspace.editing_settings("/notes/inner/tasks.plumb").property_alignment, PropertyAlignment::Never);
    assert_eq!(workspace.editing_settings("/notes/other.plumb").property_alignment, PropertyAlignment::Always);
    assert_eq!(workspace.editing_settings("/elsewhere.plumb").property_alignment, PropertyAlignment::Preserve);
    assert!(complete(&workspace).contains(
        "`= created 2026-09-20T09:00:00+08:00\n `= done 2026-09-20T11:00:00+08:00\n"
    ));
    // The policy is not a semantic input: the analyzed revision is untouched.
    assert_eq!(workspace.get("/notes/inner/tasks.plumb").unwrap().revision, generation);
    let clone = workspace.clone();
    assert_eq!(clone.editing_settings("/notes/inner/tasks.plumb").property_alignment, PropertyAlignment::Never);
    workspace.clear_editing_settings();
    assert_eq!(workspace.editing_settings("/notes/inner/tasks.plumb").property_alignment, PropertyAlignment::Preserve);
}
