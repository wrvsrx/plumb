//! Document root declarations: metadata regions and the root transaction.
use std::ops::Range;

use plumb_edit::{
    edit_green_root_children, green_root_children, green_root_markers, owned_positional_indices,
    plain_owned_argument, plain_owned_element, ChildRanking, EditError, OwnedBlock,
    RootChildEdit, TextEdit,
};
use plumb_syntax::GreenDocument;

use crate::declarations::{
    owned_block_declaration, owned_declaration_key, OwnedDeclaration, FACET, PROPERTY,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RootDeclarationEdit {
    SetProperty(OwnedDeclaration),
    RemoveProperty(String),
    SetFacet { name: String, present: bool },
}

const ROOT_MARKERS: &[&str] = &[PROPERTY, FACET];

/// Root authoring rank (standard semantics 2.1): the document has no id, and its
/// head is usually the title property, so properties precede facets.
fn root_declaration_rank(block: &OwnedBlock) -> Option<u8> {
    match block {
        OwnedBlock::Parsed {
            marker: Some(marker),
            ..
        } if marker == FACET => Some(1),
        OwnedBlock::Parsed {
            marker: Some(marker),
            ..
        } if marker == PROPERTY => Some(0),
        _ => None,
    }
}

fn root_ranking() -> ChildRanking<'static> {
    ChildRanking {
        markers: ROOT_MARKERS,
        rank: &root_declaration_rank,
    }
}

fn root_property_key(block: &OwnedBlock) -> Option<String> {
    if let OwnedBlock::Parsed {
        marker: Some(marker),
        head,
        children,
        raw: None,
    } = block
    {
        if marker == PROPERTY && !children.is_empty() {
            return plain_owned_argument(head)
                .map(|key| key.trim().to_owned())
                .filter(|key| !key.is_empty());
        }
    }
    owned_declaration_key(block)
}

fn facet_name(block: &OwnedBlock) -> Option<String> {
    let OwnedBlock::Parsed {
        marker: Some(marker),
        head,
        children,
        raw: None,
    } = block
    else {
        return None;
    };
    if marker != FACET || !children.is_empty() {
        return None;
    }
    let positions = owned_positional_indices(head);
    if positions.len() != 1 {
        return None;
    }
    plain_owned_element(&head[positions[0]]).filter(|name| !name.is_empty())
}

/// Read a root scalar/list property without materializing a document-wide syntax tree.
/// Duplicate matching declarations are ambiguous and are rejected.
pub fn green_root_declaration(
    document: &GreenDocument,
    key: &str,
) -> Result<Option<OwnedDeclaration>, EditError> {
    let mut found = None;
    for child in green_root_children(document, ROOT_MARKERS)? {
        if root_property_key(&child.block).as_deref() == Some(key) {
            if found.is_some() {
                return Err(EditError::GeneratedInvalid);
            }
            found = Some(owned_block_declaration(&child.block).ok_or(EditError::GeneratedInvalid)?);
        }
    }
    Ok(found)
}

/// Metadata regions are a property run followed by a facet run.
pub fn root_declaration_region(
    document: &GreenDocument,
    cursor: Option<usize>,
) -> Option<Range<usize>> {
    let mut regions: Vec<Range<usize>> = Vec::new();
    let mut active = false;
    let mut facet = false;
    for (range, marker) in green_root_markers(document) {
        let marker = marker.as_deref();
        if !matches!(marker, Some(m) if m == PROPERTY || m == FACET) {
            active = false;
            continue;
        }
        if !active || (facet && marker == Some(PROPERTY)) {
            regions.push(range);
        } else {
            regions.last_mut().unwrap().end = range.end;
        }
        active = true;
        facet = marker == Some(FACET);
    }
    match cursor {
        Some(cursor) => {
            if cursor > document.source().len() || !document.source().is_char_boundary(cursor) {
                return None;
            }
            let line = document.source()[..cursor].rfind('\n').map_or(0, |i| i + 1);
            let end = document.source()[line..]
                .find('\n')
                .map_or(document.source().len(), |i| line + i);
            if document.source()[line..end].trim().is_empty() {
                return None;
            }
            regions.into_iter().find(|range| {
                range.contains(&cursor)
                    || (cursor == document.source().len() && range.end == cursor)
            })
        }
        None => regions
            .into_iter()
            .next()
            .filter(|range| document.source()[..range.start].trim().is_empty()),
    }
}

/// Apply a declaration transaction against one valid green revision.
/// Existing body blocks and unrelated declarations retain their exact source bytes.
/// Duplicate properties cannot be silently overwritten; removal explicitly removes all
/// declarations with the requested key/facet. New declarations are inserted at the root.
pub fn edit_green_root_declarations(
    document: &GreenDocument,
    intents: &[RootDeclarationEdit],
) -> Result<Vec<TextEdit>, EditError> {
    edit_green_root_declarations_at(document, intents, None)
}

pub fn edit_green_root_declarations_at(
    document: &GreenDocument,
    intents: &[RootDeclarationEdit],
    cursor: Option<usize>,
) -> Result<Vec<TextEdit>, EditError> {
    if !document.is_valid() {
        return Err(EditError::GeneratedInvalid);
    }
    let region = root_declaration_region(document, cursor);
    if cursor.is_some()
        && region.is_none()
        && !(cursor == Some(0) && root_declaration_region(document, None).is_none())
    {
        return Err(EditError::InvalidRange);
    }
    let region = region.unwrap_or(0..0);
    // (range, original, current); new declarations have no range.
    let mut declarations = green_root_children(document, ROOT_MARKERS)?
        .into_iter()
        .map(|child| (Some(child.range), Some(child.block.clone()), Some(child.block)))
        .collect::<Vec<_>>();
    for intent in intents {
        let matches = declarations
            .iter()
            .enumerate()
            .filter_map(|(index, (_, _, current))| {
                let block = current.as_ref()?;
                let matches = match intent {
                    RootDeclarationEdit::SetProperty(declaration) => {
                        root_property_key(block).as_deref() == Some(declaration.key.as_str())
                    }
                    RootDeclarationEdit::RemoveProperty(key) => {
                        root_property_key(block).as_deref() == Some(key.as_str())
                    }
                    RootDeclarationEdit::SetFacet { name, .. } => {
                        facet_name(block).as_deref() == Some(name.as_str())
                    }
                };
                matches.then_some(index)
            })
            .collect::<Vec<_>>();
        match intent {
            RootDeclarationEdit::SetProperty(declaration) => {
                let replacement = declaration.clone().into_block()?;
                match matches.as_slice() {
                    [] => declarations.push((None, None, Some(replacement))),
                    [index] => {
                        let existing = declarations[*index].2.as_ref().unwrap();
                        if owned_block_declaration(existing).as_ref() != Some(declaration) {
                            declarations[*index].2 = Some(replacement);
                        }
                    }
                    _ => return Err(EditError::GeneratedInvalid),
                }
            }
            RootDeclarationEdit::SetFacet {
                name,
                present: true,
            } => {
                if name.is_empty() {
                    return Err(EditError::GeneratedInvalid);
                }
                if matches.is_empty() {
                    let mut block = OwnedBlock::marked(FACET, "");
                    block.set_head_text_arguments([name]);
                    declarations.push((None, None, Some(block)));
                }
            }
            RootDeclarationEdit::RemoveProperty(_)
            | RootDeclarationEdit::SetFacet { present: false, .. } => {
                for index in matches {
                    declarations[index].2 = None;
                }
            }
        }
    }
    let changes = declarations
        .into_iter()
        .filter(|(_, original, current)| original != current)
        .map(|(range, _, current)| match (range, current) {
            (None, Some(block)) => RootChildEdit::Insert(block),
            (Some(range), Some(block)) => RootChildEdit::Replace { range, block },
            (Some(range), None) => RootChildEdit::Remove(range),
            (None, None) => unreachable!("new declarations are present"),
        })
        .collect::<Vec<_>>();
    if changes.is_empty() {
        return Ok(Vec::new());
    }
    edit_green_root_children(document, region, &changes, root_ranking())
}

#[cfg(test)]
mod tests {
    use super::*;
    use plumb_edit::{apply_text_edits, format_green};

    #[test]
    fn region_cursor_accepts_eof_but_rejects_leading_blank_line() {
        let source = "`= title Plan";
        let document = GreenDocument::parse(source);
        assert_eq!(
            root_declaration_region(&document, Some(source.len())),
            Some(0..source.len())
        );
        let document = GreenDocument::parse("\n`= title Plan\n");
        assert!(edit_green_root_declarations_at(
            &document,
            &[RootDeclarationEdit::SetFacet {
                name: "task".into(),
                present: true
            }],
            Some(0)
        )
        .is_err());
    }

    #[test]
    fn empty_groups_and_body_boundaries_use_local_region() {
        for source in ["`+ custom\n\nBody\n", "`= title Plan\n\nBody\n"] {
            let document = GreenDocument::parse(source);
            let edits = edit_green_root_declarations_at(
                &document,
                &[
                    RootDeclarationEdit::SetProperty(OwnedDeclaration::scalar("done", "now")),
                    RootDeclarationEdit::SetFacet {
                        name: "task".into(),
                        present: true,
                    },
                ],
                Some(2),
            )
            .unwrap();
            let result = apply_text_edits(source.into(), edits).unwrap();
            assert!(result.find("`= done").unwrap() < result.find("`+ task").unwrap());
            assert!(result.ends_with("\n\nBody\n"));
            if source.contains("custom") {
                assert!(result.find("custom").unwrap() < result.find("task").unwrap());
            }
        }
        let source = "Body\n\n`= title Tail\n";
        let doc = GreenDocument::parse(source);
        let intents = [RootDeclarationEdit::SetFacet {
            name: "task".into(),
            present: true,
        }];
        let result = apply_text_edits(
            source.into(),
            edit_green_root_declarations(&doc, &intents).unwrap(),
        )
        .unwrap();
        assert!(result.starts_with("`+ task\n\nBody"));
        let result = apply_text_edits(
            source.into(),
            edit_green_root_declarations_at(&doc, &intents, Some(source.find("Tail").unwrap()))
                .unwrap(),
        )
        .unwrap();
        assert!(result.starts_with("Body\n\n`= title Tail\n\n`+ task"));
    }

    #[test]
    fn cursor_selects_region_without_reordering_other_regions() {
        for nl in ["\n", "\r\n"] {
            let source = "`= title First\n\n`+ custom\n\n`= tags\n\n `- alpha\n\n`+ task\n\nBody unchanged\n".replace('\n', nl);
            let doc = GreenDocument::parse(&source);
            let intents = [RootDeclarationEdit::SetProperty(OwnedDeclaration::scalar(
                "done", "now",
            ))];
            for cursor in [
                source.find("tags").unwrap(),
                source.find("alpha").unwrap(),
                source.find("task").unwrap(),
            ] {
                let result = apply_text_edits(
                    source.clone(),
                    edit_green_root_declarations_at(&doc, &intents, Some(cursor)).unwrap(),
                )
                .unwrap();
                assert!(result.starts_with(&source[..source.find("`= tags").unwrap()]));
                assert!(result.contains(&"`= done now\n\n`+ task".replace('\n', nl)));
                assert!(result.ends_with(&"\n\nBody unchanged\n".replace('\n', nl)));
            }
            let result = apply_text_edits(
                source.clone(),
                edit_green_root_declarations(&doc, &intents).unwrap(),
            )
            .unwrap();
            assert!(result.contains(&"`= done now\n\n`+ custom".replace('\n', nl)));
            assert!(root_declaration_region(&doc, Some(source.find("\n").unwrap() + 1)).is_none());
            let result = apply_text_edits(
                source.clone(),
                edit_green_root_declarations_at(
                    &doc,
                    &[RootDeclarationEdit::SetProperty(OwnedDeclaration::scalar(
                        "title", "Updated",
                    ))],
                    Some(source.find("tags").unwrap()),
                )
                .unwrap(),
            )
            .unwrap();
            assert!(result.ends_with(&source[source.find("`= tags").unwrap()..]));
        }
    }

    #[test]
    fn new_root_declarations_keep_properties_before_task_and_append_after_metadata() {
        let document = GreenDocument::parse("`= title Plan\n\nBody\n");
        let edits = edit_green_root_declarations(
            &document,
            &[
                RootDeclarationEdit::SetFacet {
                    name: "task".into(),
                    present: true,
                },
                RootDeclarationEdit::SetProperty(OwnedDeclaration::scalar(
                    "created",
                    "2026-09-24T09:00:00+08:00",
                )),
            ],
        )
        .unwrap();
        let source = apply_text_edits(document.source().to_owned(), edits).unwrap();
        assert_eq!(
            source,
            "`= title Plan\n`= created 2026-09-24T09:00:00+08:00\n\n`+ task\n\nBody\n"
        );

        let document = GreenDocument::parse(&source);
        let edits = edit_green_root_declarations(
            &document,
            &[RootDeclarationEdit::SetProperty(OwnedDeclaration::scalar(
                "focused",
                "2026-09-24T10:00:00+08:00--",
            ))],
        )
        .unwrap();
        let source = apply_text_edits(document.source().to_owned(), edits).unwrap();
        assert_eq!(
            source,
            "`= title Plan\n`= created 2026-09-24T09:00:00+08:00\n`= focused 2026-09-24T10:00:00+08:00--\n\n`+ task\n\nBody\n"
        );
    }

    #[test]
    fn root_insertion_matches_formatter_at_existing_and_new_boundaries() {
        for newline in ["\n", "\r\n"] {
            for source in [
                "",
                "`= title Plan",
                "`= title Plan\n\nBody\n",
                "`= title Plan\n\n`+ task\n\nBody\n",
            ] {
                let source = source.replace('\n', newline);
                let document = GreenDocument::parse(&source);
                let edits = edit_green_root_declarations(
                    &document,
                    &[
                        RootDeclarationEdit::SetProperty(OwnedDeclaration::scalar(
                            "title", "Updated",
                        )),
                        RootDeclarationEdit::SetProperty(OwnedDeclaration::scalar(
                            "done",
                            "2026-09-24T10:00:00+08:00",
                        )),
                        RootDeclarationEdit::SetFacet {
                            name: "task".into(),
                            present: true,
                        },
                    ],
                )
                .unwrap();
                let result = apply_text_edits(source, edits).unwrap();
                assert!(
                    format_green(&GreenDocument::parse(&result))
                        .unwrap()
                        .is_empty(),
                    "{result:?}"
                );
                assert!(result.starts_with("`= title Updated"));
            }
        }
    }

    #[test]
    fn root_transaction_updates_cross_shard_properties_and_preserves_body() {
        for newline in ["\n", "\r\n"] {
            let body = "`- Child\n `+ task\n\nUnusual   spacing `!{重要}.\n".replace('\n', newline);
            let source = format!("`= title Original{newline}{newline}{body}{newline}`= focused 2026-09-21T09:00:00+08:00--{newline}");
            let document = GreenDocument::parse(&source);
            let intents = [
                RootDeclarationEdit::SetFacet {
                    name: "task".into(),
                    present: true,
                },
                RootDeclarationEdit::SetProperty(OwnedDeclaration::scalar("title", "New title")),
                RootDeclarationEdit::SetProperty(OwnedDeclaration::scalar(
                    "done",
                    "2026-09-21T10:00:00+08:00",
                )),
                RootDeclarationEdit::SetProperty(OwnedDeclaration::scalar(
                    "focused",
                    "2026-09-21T09:00:00+08:00--2026-09-21T10:00:00+08:00",
                )),
            ];
            let edits = edit_green_root_declarations(&document, &intents).unwrap();
            assert!(edits
                .windows(2)
                .all(|pair| pair[0].range.end <= pair[1].range.start));
            let result = apply_text_edits(source, edits).unwrap();
            assert!(result.contains(&body));
            if newline == "\r\n" {
                assert!(!result.replace("\r\n", "").contains('\n'));
            }
            let updated = GreenDocument::parse(result);
            assert!(updated.is_valid());
            assert_eq!(
                green_root_declaration(&updated, "title").unwrap(),
                Some(OwnedDeclaration::scalar("title", "New title"))
            );
            assert!(edit_green_root_declarations(&updated, &intents)
                .unwrap()
                .is_empty());
        }
    }

    #[test]
    fn removing_root_facet_preserves_properties_nested_facets_and_history() {
        let source = "`+ task\n`= focused 2026-09-21T09:00:00+08:00--\n\n`- Child\n `+ task\n\n`+ task\n`+ custom\n";
        let edits = edit_green_root_declarations(
            &GreenDocument::parse(source),
            &[RootDeclarationEdit::SetFacet {
                name: "task".into(),
                present: false,
            }],
        )
        .unwrap();
        assert_eq!(
            apply_text_edits(source.into(), edits).unwrap(),
            source
                .replacen("`+ task\n", "", 1)
                .replace("\n`+ task\n", "\n")
        );
    }

    #[test]
    fn root_transaction_rejects_duplicate_properties_without_partial_result() {
        let document = GreenDocument::parse("`= title One\n\nBody.\n\n`= title Two\n");
        assert_eq!(
            edit_green_root_declarations(
                &document,
                &[
                    RootDeclarationEdit::SetFacet {
                        name: "task".into(),
                        present: true
                    },
                    RootDeclarationEdit::SetProperty(OwnedDeclaration::scalar(
                        "title",
                        "Replacement"
                    )),
                ]
            ),
            Err(EditError::GeneratedInvalid)
        );
        assert!(green_root_declaration(&document, "title").is_err());
    }

    #[test]
    fn root_property_identity_uses_full_head_for_child_bearing_declarations() {
        let source = "`= due dates\n `+ tomorrow\n\nBody.\n";
        let green = GreenDocument::parse(source);
        assert_eq!(green_root_declaration(&green, "due").unwrap(), None);
        let edits = edit_green_root_declarations(
            &green,
            &[RootDeclarationEdit::SetProperty(OwnedDeclaration::scalar(
                "due",
                "2026-09-21T09:00:00+08:00",
            ))],
        )
        .unwrap();
        let result = apply_text_edits(source.into(), edits).unwrap();
        assert_eq!(
            result,
            "`= due dates\n `+ tomorrow\n\n`= due 2026-09-21T09:00:00+08:00\n\nBody.\n"
        );
    }

    #[test]
    fn root_properties_convert_between_scalar_and_history_list() {
        let document = GreenDocument::parse("`= focused start--end\n\nBody.\n");
        let history = OwnedDeclaration::list("focused", ["start--end", "later--"]);
        let edits = edit_green_root_declarations(
            &document,
            &[RootDeclarationEdit::SetProperty(history.clone())],
        )
        .unwrap();
        let result =
            GreenDocument::parse(apply_text_edits(document.source().into(), edits).unwrap());
        assert_eq!(
            green_root_declaration(&result, "focused").unwrap(),
            Some(history)
        );
        let scalar = OwnedDeclaration::scalar("focused", "start--end");
        let edits = edit_green_root_declarations(
            &result,
            &[RootDeclarationEdit::SetProperty(scalar.clone())],
        )
        .unwrap();
        let result = GreenDocument::parse(apply_text_edits(result.source().into(), edits).unwrap());
        assert_eq!(
            green_root_declaration(&result, "focused").unwrap(),
            Some(scalar)
        );
    }

    #[test]
    fn root_insertions_keep_existing_region_bytes_and_order() {
        for newline in ["\n", "\r\n"] {
            let source = "`= title  Plan\n`= owner  me\n\n`+ custom\n\nBody\n".replace('\n', newline);
            let document = GreenDocument::parse(&source);
            let edits = edit_green_root_declarations(
                &document,
                &[
                    RootDeclarationEdit::SetFacet {
                        name: "task".into(),
                        present: true,
                    },
                    RootDeclarationEdit::SetProperty(OwnedDeclaration::scalar("done", "now")),
                ],
            )
            .unwrap();
            assert!(edits.iter().all(|edit| edit.range.is_empty()));
            let result = apply_text_edits(source.clone(), edits).unwrap();
            assert_eq!(
                result,
                "`= title  Plan\n`= owner  me\n`= done now\n\n`+ custom\n`+ task\n\nBody\n"
                    .replace('\n', newline)
            );
        }
        // Replacing the anchor and inserting after it is one edit.
        let source = "`= title Plan\n\nBody\n";
        let document = GreenDocument::parse(source);
        let edits = edit_green_root_declarations(
            &document,
            &[
                RootDeclarationEdit::SetProperty(OwnedDeclaration::scalar("title", "New")),
                RootDeclarationEdit::SetProperty(OwnedDeclaration::scalar("done", "now")),
            ],
        )
        .unwrap();
        assert_eq!(edits.len(), 1);
        assert_eq!(
            apply_text_edits(source.into(), edits).unwrap(),
            "`= title New\n`= done now\n\nBody\n"
        );
    }
}
