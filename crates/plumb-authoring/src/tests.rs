//! Authoring tests moved from plumb-edit together with the semantic APIs.
use super::*;
use plumb_edit::*;
use plumb_syntax::{parse, Block, GreenDocument, ParsedDocument};
use std::ops::Range;

fn markers(block: &OwnedBlock) -> Vec<String> {
    let OwnedBlock::Parsed { children, .. } = block else {
        return Vec::new();
    };
    children
        .iter()
        .filter_map(|child| match child {
            OwnedBlock::Parsed {
                marker: Some(marker),
                ..
            } => {
                let text = child.head_plain_text().unwrap_or_default();
                Some(format!("{marker} {}", text.split_whitespace().next().unwrap_or("")))
            }
            _ => None,
        })
        .collect()
}

const ALIGN: DeclarationEditOptions = DeclarationEditOptions { property_alignment: crate::PropertyAlignment::Always };

const KEEP: DeclarationEditOptions = DeclarationEditOptions {
    property_alignment: crate::PropertyAlignment::Never,
};

/// The single edit of a green block transaction that keeps existing padding.
fn block_edit(
    green: &GreenDocument,
    owner: Range<usize>,
    intent: DeclarationEdit,
) -> Result<Option<TextEdit>, EditError> {
    let mut edits = edit_green_declarations(green, DeclarationOwner::Block(owner), &[intent], KEEP)?;
    assert!(edits.len() <= 1, "{edits:?}");
    Ok(edits.pop())
}

fn insert_green_block_attribute(
    green: &GreenDocument,
    owner: Range<usize>,
    item: OwnedAttribute,
) -> Result<TextEdit, EditError> {
    block_edit(green, owner, item.into()).map(|edit| edit.expect("insert edit"))
}

fn set_green_declaration(
    green: &GreenDocument,
    owner: Range<usize>,
    declaration: OwnedDeclaration,
) -> Result<Option<TextEdit>, EditError> {
    block_edit(green, owner, DeclarationEdit::SetProperty(declaration))
}

fn remove_green_declaration(
    green: &GreenDocument,
    owner: Range<usize>,
    key: &str,
) -> Result<Option<TextEdit>, EditError> {
    block_edit(green, owner, DeclarationEdit::remove_property(key))
}

fn append_green_declaration_item(
    green: &GreenDocument,
    owner: Range<usize>,
    key: &str,
    item: &str,
) -> Result<Option<TextEdit>, EditError> {
    block_edit(
        green,
        owner,
        DeclarationEdit::AppendPropertyItem {
            key: key.into(),
            item: item.into(),
        },
    )
}

fn set_owned_declaration(
    parsed: &ParsedDocument,
    owner: Range<usize>,
    declaration: OwnedDeclaration,
) -> Result<Option<TextEdit>, EditError> {
    set_green_declaration(&GreenDocument::parse(parsed.source.clone()), owner, declaration)
}

fn remove_owned_declaration(
    parsed: &ParsedDocument,
    owner: Range<usize>,
    key: &str,
) -> Result<Option<TextEdit>, EditError> {
    remove_green_declaration(&GreenDocument::parse(parsed.source.clone()), owner, key)
}

fn append_owned_declaration_item(
    parsed: &ParsedDocument,
    owner: Range<usize>,
    key: &str,
    item: &str,
) -> Result<Option<TextEdit>, EditError> {
    append_green_declaration_item(&GreenDocument::parse(parsed.source.clone()), owner, key, item)
}

fn edit_green_root_declarations(
    green: &GreenDocument,
    intents: &[DeclarationEdit],
) -> Result<Vec<TextEdit>, EditError> {
    edit_green_declarations(green, DeclarationOwner::Root { cursor: None }, intents, KEEP)
}

/// Single-intent owned edits in the shape the older tests use.
trait OwnedEdits: Sized {
    fn insert_declaration(&mut self, attribute: OwnedAttribute);
    fn retain_attributes(&mut self, predicate: impl FnMut(&OwnedAttribute) -> bool);
    fn set_declaration(&mut self, declaration: OwnedDeclaration) -> Result<bool, EditError>;
    fn append_declaration_item(&mut self, key: &str, item: &str) -> Result<bool, EditError>;
    fn with_attributes(self, attributes: Vec<OwnedAttribute>) -> Self;
    fn with_aligned_attributes(self, attributes: Vec<OwnedAttribute>) -> Self;
}

impl OwnedEdits for OwnedBlock {
    fn insert_declaration(&mut self, attribute: OwnedAttribute) {
        edit_owned_declarations(self, &[attribute.into()], DeclarationEditOptions::default())
            .unwrap();
    }

    fn retain_attributes(&mut self, mut predicate: impl FnMut(&OwnedAttribute) -> bool) {
        let removed = self
            .attributes()
            .iter()
            .filter(|attribute| !predicate(attribute))
            .map(DeclarationEdit::removing)
            .collect::<Vec<_>>();
        edit_owned_declarations(self, &removed, DeclarationEditOptions::default()).unwrap();
    }

    fn set_declaration(&mut self, declaration: OwnedDeclaration) -> Result<bool, EditError> {
        edit_owned_declarations(self, &[DeclarationEdit::SetProperty(declaration)], KEEP)
    }

    fn append_declaration_item(&mut self, key: &str, item: &str) -> Result<bool, EditError> {
        edit_owned_declarations(
            self,
            &[DeclarationEdit::AppendPropertyItem {
                key: key.into(),
                item: item.into(),
            }],
            KEEP,
        )
    }

    fn with_attributes(self, attributes: Vec<OwnedAttribute>) -> Self {
        let intents = attributes.into_iter().map(Into::into).collect::<Vec<_>>();
        with_declarations(self, &intents, KEEP).unwrap()
    }

    fn with_aligned_attributes(self, attributes: Vec<OwnedAttribute>) -> Self {
        let intents = attributes.into_iter().map(Into::into).collect::<Vec<_>>();
        with_declarations(self, &intents, DeclarationEditOptions::default()).unwrap()
    }
}

const FOCUS_CLOSED: &str = "2026-09-20T09:00:00+08:00--2026-09-20T11:00:00+08:00";
const FOCUS_OPEN: &str = "2026-09-20T14:00:00+08:00--";

fn closed_focus_leaf_source() -> String {
    format!(
        "`- Implement parser\n `+ task\n `@ write-parser\n `= focused {FOCUS_CLOSED}\n `= due 2026-09-21T09:00:00+08:00\n"
    )
}

fn focused_list_source() -> String {
    format!(
        "`- Implement parser\n `+ task\n `@ write-parser\n `= focused\n\n  `- {FOCUS_CLOSED}\n  `- {FOCUS_OPEN}\n `= due 2026-09-21T09:00:00+08:00\n"
    )
}

fn parse_owner(source: &str) -> (ParsedDocument, Range<usize>) {
    let parsed = parse(source);
    assert!(parsed.is_valid(), "{:?}\n{source}", parsed.diagnostics);
    let owner = parsed.syntax.blocks[0].range().clone();
    (parsed, owner)
}


#[test]
fn block_attributes_group_keys_containing_spaces() {
    let attribute = OwnedAttribute::bare("key part", "value[part]");
    let formatted = attribute.into_block().format().unwrap();
    assert_eq!(formatted, "`= {key part} value[part]\n");
    assert!(parse(&formatted).is_valid(), "{formatted}");
}

#[test]
fn owned_marked_block_renders_children_before_one_raw_tail() {
    let block = OwnedBlock::Parsed {
        marker: Some("rust".into()),
        head: Vec::new(),
        children: vec![
            OwnedAttribute::id("example").into_block(),
            OwnedBlock::marked("note", "nested"),
        ],
        raw: Some("fn main() {}\n".into()),
    };
    let formatted = block.format().unwrap();
    assert_eq!(
        formatted,
        "`rust\n `@ example\n\n `note nested\n\n `\"\n  fn main() {}\n"
    );
    let parsed = parse(&formatted);
    assert!(parsed.is_valid(), "{:?}", parsed.diagnostics);
    let [Block::Parsed(owner)] = parsed.syntax.blocks.as_slice() else {
        panic!("expected parsed raw owner");
    };
    assert_eq!(owner.children.len(), 3);
    assert!(matches!(owner.children.last(), Some(Block::Verbatim(_))));
}

#[test]
fn adding_attributes_explicitizes_anonymous_raw() {
    let block = OwnedBlock::Verbatim {
        marker: None,
        text: "raw".into(),
    }
    .with_attributes(vec![OwnedAttribute::id("example")]);
    assert_eq!(block.format().unwrap(), "`()\n `@ example\n\n `\"\n  raw");
}

fn insert_attribute(source: &str, item: OwnedAttribute) -> String {
    let green = GreenDocument::parse(source);
    let owner = green_root_children(&green, &["task"]).unwrap().remove(0).range;
    let edit = insert_green_block_attribute(&green, owner, item).unwrap();
    let edited = apply_text_edits(source.to_string(), vec![edit]).unwrap();
    assert!(parse(&edited).is_valid(), "{edited}");
    edited
}

#[test]
fn replacing_an_interleaved_declaration_preserves_ordinary_children() {
    let source = "`task Work\n\n `note before\n\n `@ old\n\n `note after\n";
    let green = GreenDocument::parse(source);
    let owner = green_root_children(&green, &["task"]).unwrap().remove(0).range;
    let id = green_owner_children(&green, owner, &[ID]).unwrap().remove(0);
    let edit = replace_green_child(&green, id.range, &OwnedAttribute::id("new").into_block()).unwrap();
    let edited = apply_text_edits(source.to_string(), vec![edit]).unwrap();
    assert_eq!(edited, "`task Work\n\n `note before\n\n `@ new\n\n `note after\n");
}

#[test]
fn inserts_direct_declarations_into_an_owner_without_a_slot() {
    let with_id = insert_attribute("`task Work\n", OwnedAttribute::id("work"));
    assert_eq!(with_id, "`task Work\n\n `@ work\n");
    let with_created = insert_attribute(
        &with_id,
        OwnedAttribute::bare("created", "2026-08-26T00:00:00+08:00"),
    );
    assert_eq!(
        with_created,
        "`task Work\n\n `@ work\n\n `= created 2026-08-26T00:00:00+08:00\n"
    );
}

#[test]
fn inserting_before_a_noncanonical_declaration_preserves_ownership() {
    let edited = insert_attribute("`task Work\n  `+ keep\n", OwnedAttribute::id("work"));
    assert_eq!(edited, "`task Work\n  `@ work\n\n  `+ keep\n");
}

#[test]
fn appending_a_declaration_before_a_following_sibling_stays_valid() {
    let source = "`task Closed\n\n `@ closed\n\n `= done 2026-07-20T09:00:00Z\n\n`task Existing\n\n `@ existing\n";
    let edited = insert_attribute(
        source,
        OwnedAttribute::quoted("created", "2026-07-20T10:00:00+08:00"),
    );
    assert!(edited.contains("`= done 2026-07-20T09:00:00Z\n `= created 2026-07-20T10:00:00+08:00\n"));
    assert!(edited.contains("`task Existing"));
}

#[test]
fn rewrites_marked_owners_with_declarations_in_one_revision() {
    let source = "`task First\n `@ first\n\n`event Second\n";
    let parsed = parse(source);
    let first = parsed.syntax.blocks[0].range().clone();
    let second = parsed.syntax.blocks[1].range().clone();
    let rewrites = vec![
        MarkedOwnerRewrite {
            owner_range: first,
            marker: "-".to_string(),
            child: Some(OwnedAttribute::class("task").into_block()),
        },
        MarkedOwnerRewrite {
            owner_range: second,
            marker: "-".to_string(),
            child: Some(OwnedAttribute::class("event").into_block()),
        },
    ];
    let edits = rewrite_marked_owners(&parsed, &rewrites, declaration_ranking()).unwrap();
    assert_eq!(edits.len(), 4);
    let edited = apply_text_edits(source.to_string(), edits).unwrap();
    assert_eq!(
        edited,
        "`- First\n `@ first\n\n `+ task\n\n`- Second\n\n `+ event\n"
    );
    assert!(parse(&edited).is_valid(), "{edited}");
    assert_eq!(
        rewrite_marked_owners(
            &parsed,
            &[MarkedOwnerRewrite {
                owner_range: 1..3,
                marker: "-".to_string(),
                child: None,
            }],
            declaration_ranking(),
        ),
        Err(EditError::InvalidRange)
    );
}

#[test]
fn marked_owner_rewrite_preserves_crlf_when_adding_a_declaration() {
    let source = "`task Work\r\n";
    let parsed = parse(source);
    let edits = rewrite_marked_owners(
        &parsed,
        &[MarkedOwnerRewrite {
            owner_range: parsed.syntax.blocks[0].range().clone(),
            marker: "-".to_string(),
            child: Some(OwnedAttribute::class("task").into_block()),
        }],
        declaration_ranking(),
    )
    .unwrap();
    let edited = apply_text_edits(source.to_string(), edits).unwrap();
    assert_eq!(edited, "`- Work\r\n\r\n `+ task\r\n");
    assert!(parse(&edited).is_valid(), "{edited:?}");
}

#[test]
fn green_block_ownership_and_replacement_match_materialized_edits() {
    let source = "Prelude\n\n`- Task\n `+ task\n `@ task\n\n`note After\n";
    let parsed = parse(source);
    let green = GreenDocument::parse(source);
    let Block::Parsed(task) = &parsed.syntax.blocks[1] else {
        panic!("task is parsed")
    };
    let mut expected = OwnedBlock::from_parsed(source, task);
    assert_eq!(
        own_green_block(&green, task.range.clone()).unwrap(),
        expected
    );
    expected.insert_declaration(OwnedAttribute::quoted("done", "2026-09-05T12:00:00Z"));
    assert_eq!(
        replace_green_block(&green, task.range.clone(), &expected).unwrap(),
        replace_owned_block(&parsed, task.range.clone(), &expected).unwrap()
    );
    assert_eq!(
        replace_green_blocks(
            &green,
            task.range.clone(),
            &[expected.clone(), expected.clone()],
        )
        .unwrap(),
        replace_owned_blocks(&parsed, task.range.clone(), &[expected.clone(), expected])
            .unwrap()
    );
    assert_eq!(
        remove_green_block(&green, task.range.clone()).unwrap(),
        remove_block(&parsed, task.range.clone()).unwrap()
    );
}

#[test]
fn explicit_id_target_and_insertion_match_materialized_edits() {
    let source = "Prelude\n\n`parent\n `a One\n `b Two\n\nTail\n";
    let parsed = parse(source);
    let green = GreenDocument::parse(source);
    let Block::Parsed(parent) = &parsed.syntax.blocks[1] else {
        panic!("parent is parsed")
    };
    let Block::Parsed(child) = &parent.children[0] else {
        panic!("child is parsed")
    };
    assert_eq!(
        green_block_attribute_target(&green, source.find("One").unwrap()).unwrap(),
        GreenBlockAttributeTarget {
            range: child.range.clone(),
            seed: "One".to_string(),
            has_id: false,
        }
    );
    let edit = insert_green_block_attribute(&green, child.range.clone(), OwnedAttribute::id("one"))
        .unwrap();
    assert_eq!(
        apply_text_edits(source.to_string(), vec![edit]).unwrap(),
        "Prelude\n\n`parent\n `a One\n\n  `@ one\n `b Two\n\nTail\n"
    );
}

#[test]
fn green_alignment_matches_materialized_nested_and_top_level_runs() {
    let source = "`= a one\n`= longer two\n\n`parent\n `= x one\n `= wider two\n";
    let parsed = parse(source);
    let green = GreenDocument::parse(source);
    for offset in [source.find("a one").unwrap(), source.find("x one").unwrap()] {
        assert_eq!(
            crate::align_green_block_arguments(&green, offset).unwrap(),
            crate::align_block_arguments(&parsed, offset).unwrap()
        );
    }
}

#[test]
fn declarations_insert_replace_and_remove_single_blocks() {
    let source =
        "`task Work\n\n `note before\n\n `@ old\n\n `+ keep\n\n `= created now\n\n `note after\n";
    let inserted = insert_attribute(source, OwnedAttribute::class("extra"));
    assert!(inserted.find("`+ keep").unwrap() < inserted.find("`+ extra").unwrap());
    assert!(inserted.find("`+ extra").unwrap() < inserted.find("`= created").unwrap());
    assert!(inserted.contains("`note before"));
    assert!(inserted.contains("`note after"));

    let green = GreenDocument::parse(source);
    let owner = green_root_children(&green, &["task"]).unwrap().remove(0).range;
    let removed = remove_green_declaration(&green, owner, "created").unwrap().unwrap();
    let removed = apply_text_edits(source.to_string(), vec![removed]).unwrap();
    assert!(!removed.contains("`= created now\n"));
    assert!(removed.contains("`+ keep"));
}

#[test]
fn sequence_declarations_preserve_item_boundaries_in_root_and_owned_edits() {
    let source = "`- Owner\n `+ task\n `= depends other\n  `+ opaque.plumb\n";
    let parsed = parse(source);
    let mut owned = OwnedBlock::from_syntax(source, &parsed.syntax.blocks[0]);
    let declaration = OwnedDeclaration::sequence(
        "depends",
        ["Project Plan.plumb", "archive.plumb notes.plumb"],
    );
    assert!(owned.set_declaration(declaration.clone()).unwrap());
    let edit =
        replace_owned_block(&parsed, parsed.syntax.blocks[0].range().clone(), &owned).unwrap();
    let updated = apply_text_edits(source.into(), vec![edit]).unwrap();
    let parsed = parse(&updated);
    let owned = OwnedBlock::from_syntax(&updated, &parsed.syntax.blocks[0]);
    assert_eq!(owned.declaration("depends"), Some(declaration.clone()));
    assert_eq!(
        owned.declaration("depends other"),
        Some(OwnedDeclaration::sequence(
            "depends other",
            ["opaque.plumb"]
        ))
    );
    let green = plumb_syntax::GreenDocument::parse("Body.\n");
    let edits = edit_green_root_declarations(
        &green,
        &[DeclarationEdit::SetProperty(declaration.clone())],
    )
    .unwrap();
    let updated = apply_text_edits(green.source().into(), edits).unwrap();
    let green = plumb_syntax::GreenDocument::parse(&updated);
    assert_eq!(
        green_root_declaration(&green, "depends").unwrap(),
        Some(declaration.clone())
    );
    assert!(edit_green_root_declarations(
        &green,
        &[DeclarationEdit::SetProperty(declaration)]
    )
    .unwrap()
    .is_empty());
}

#[test]
fn locates_leaf_and_child_bearing_declarations_on_an_owned_block() {
    let leaf = closed_focus_leaf_source();
    let parsed = parse(&leaf);
    let owned = OwnedBlock::from_syntax(&leaf, &parsed.syntax.blocks[0]);
    assert_eq!(
        owned.declaration("focused"),
        Some(OwnedDeclaration::scalar("focused", FOCUS_CLOSED))
    );
    assert_eq!(owned.declaration("missing"), None);

    let list = focused_list_source();
    let parsed = parse(&list);
    assert!(parsed.is_valid(), "{:?}", parsed.diagnostics);
    let owned = OwnedBlock::from_syntax(&list, &parsed.syntax.blocks[0]);
    assert_eq!(
        owned.declaration("focused"),
        Some(OwnedDeclaration::list("focused", [FOCUS_CLOSED, FOCUS_OPEN]))
    );
    assert_eq!(owned.declaration("focused").unwrap().items().len(), 2);
}

#[test]
fn converts_a_leaf_declaration_into_direct_list_children() {
    let source = closed_focus_leaf_source();
    let (parsed, owner) = parse_owner(&source);
    let edit = set_owned_declaration(
        &parsed,
        owner,
        OwnedDeclaration::list("focused", [FOCUS_CLOSED, FOCUS_OPEN]),
    )
    .unwrap()
    .expect("conversion edit");
    let edited = apply_text_edits(source.clone(), vec![edit]).unwrap();
    assert_eq!(
        edited,
        format!(
            "`- Implement parser\n `+ task\n `@ write-parser\n `= focused\n\n  `- {FOCUS_CLOSED}\n  `- {FOCUS_OPEN}\n `= due 2026-09-21T09:00:00+08:00\n"
        )
    );
    let reparsed = parse(&edited);
    assert!(reparsed.is_valid(), "{:?}\n{edited}", reparsed.diagnostics);
    assert_eq!(
        owned_declaration_at(
            &reparsed,
            reparsed.syntax.blocks[0].range().clone(),
            "focused"
        )
        .unwrap(),
        Some(OwnedDeclaration::list("focused", [FOCUS_CLOSED, FOCUS_OPEN]))
    );
}

#[test]
fn converts_list_children_back_into_a_leaf_declaration() {
    let source = focused_list_source();
    let (parsed, owner) = parse_owner(&source);
    let edit = set_owned_declaration(
        &parsed,
        owner,
        OwnedDeclaration::scalar("focused", FOCUS_CLOSED),
    )
    .unwrap()
    .expect("conversion edit");
    let edited = apply_text_edits(source.clone(), vec![edit]).unwrap();
    assert_eq!(
        edited,
        format!(
            "`- Implement parser\n `+ task\n `@ write-parser\n `= focused {FOCUS_CLOSED}\n `= due 2026-09-21T09:00:00+08:00\n"
        )
    );
    let reparsed = parse(&edited);
    assert!(reparsed.is_valid(), "{:?}\n{edited}", reparsed.diagnostics);
    assert_eq!(
        owned_declaration_at(
            &reparsed,
            reparsed.syntax.blocks[0].range().clone(),
            "focused"
        )
        .unwrap(),
        Some(OwnedDeclaration::scalar("focused", FOCUS_CLOSED))
    );
}

#[test]
fn appends_to_an_existing_list_without_touching_its_items() {
    let source = focused_list_source();
    let (parsed, owner) = parse_owner(&source);
    let edit = append_owned_declaration_item(&parsed, owner, "focused", FOCUS_OPEN)
        .unwrap()
        .expect("append edit");
    let edited = apply_text_edits(source.clone(), vec![edit]).unwrap();
    assert!(
        edited.contains(&format!("  `- {FOCUS_CLOSED}\n  `- {FOCUS_OPEN}\n")),
        "{edited}"
    );
    assert!(edited.contains("`= due 2026-09-21T09:00:00+08:00\n"), "{edited}");
    let reparsed = parse(&edited);
    assert!(reparsed.is_valid(), "{:?}\n{edited}", reparsed.diagnostics);
    assert_eq!(
        owned_declaration_at(
            &reparsed,
            reparsed.syntax.blocks[0].range().clone(),
            "focused"
        )
        .unwrap(),
        Some(OwnedDeclaration::list(
            "focused",
            [FOCUS_CLOSED, FOCUS_OPEN, FOCUS_OPEN]
        ))
    );
}

#[test]
fn appending_to_a_scalar_promotes_it_to_a_list() {
    let source = closed_focus_leaf_source();
    let (parsed, owner) = parse_owner(&source);
    let edit = append_owned_declaration_item(&parsed, owner, "focused", FOCUS_OPEN)
        .unwrap()
        .expect("append edit");
    let edited = apply_text_edits(source.clone(), vec![edit]).unwrap();
    let reparsed = parse(&edited);
    assert!(reparsed.is_valid(), "{:?}\n{edited}", reparsed.diagnostics);
    assert_eq!(
        owned_declaration_at(
            &reparsed,
            reparsed.syntax.blocks[0].range().clone(),
            "focused"
        )
        .unwrap(),
        Some(OwnedDeclaration::list("focused", [FOCUS_CLOSED, FOCUS_OPEN]))
    );
}

#[test]
fn removes_a_child_bearing_declaration_and_preserves_everything_else() {
    let source = format!(
        "`- Implement parser\n `+ task\n `@ write-parser\n `= created 2026-09-02T09:00:00+08:00\n\n `= focused\n\n  `- {FOCUS_CLOSED}\n  `- {FOCUS_OPEN}\n\n `note Details kept\n\n `- Subtask kept\n  `+ task\n"
    );
    let (parsed, owner) = parse_owner(&source);
    let edit = remove_owned_declaration(&parsed, owner, "focused")
        .unwrap()
        .expect("removal edit");
    let edited = apply_text_edits(source.clone(), vec![edit]).unwrap();
    assert_eq!(
        edited,
        "`- Implement parser\n `+ task\n `@ write-parser\n `= created 2026-09-02T09:00:00+08:00\n\n `note Details kept\n\n `- Subtask kept\n  `+ task\n"
    );
    let reparsed = parse(&edited);
    assert!(reparsed.is_valid(), "{:?}\n{edited}", reparsed.diagnostics);
    assert_eq!(
        owned_declaration_at(
            &reparsed,
            reparsed.syntax.blocks[0].range().clone(),
            "focused"
        )
        .unwrap(),
        None
    );
}

#[test]
fn declaration_removal_consumes_a_preceding_blank_separator_only() {
    let source = focused_list_source();
    let (parsed, owner) = parse_owner(&source);
    let edit = remove_owned_declaration(&parsed, owner, "focused")
        .unwrap()
        .expect("removal edit");
    let edited = apply_text_edits(source.clone(), vec![edit]).unwrap();
    assert_eq!(
        edited,
        "`- Implement parser\n `+ task\n `@ write-parser\n `= due 2026-09-21T09:00:00+08:00\n"
    );
}

#[test]
fn setting_the_same_declaration_value_is_a_stable_no_op() {
    let source = closed_focus_leaf_source();
    let (parsed, owner) = parse_owner(&source);
    assert_eq!(
        set_owned_declaration(
            &parsed,
            owner.clone(),
            OwnedDeclaration::scalar("focused", FOCUS_CLOSED)
        )
        .unwrap(),
        None
    );
    assert_eq!(remove_owned_declaration(&parsed, owner, "missing").unwrap(), None);
    // An absent declaration is written as the single-item scalar form, and
    // repeating that value is then a stable no-op.
    let inserted = append_owned_declaration_item(
        &parsed,
        parsed.syntax.blocks[0].range().clone(),
        "missing",
        FOCUS_OPEN,
    )
    .unwrap()
    .expect("insert edit");
    let inserted_source = apply_text_edits(source.clone(), vec![inserted]).unwrap();
    assert!(
        inserted_source.contains(&format!("`= missing {FOCUS_OPEN}\n")),
        "{inserted_source}"
    );
    let (inserted_parsed, inserted_owner) = parse_owner(&inserted_source);
    assert_eq!(
        set_owned_declaration(
            &inserted_parsed,
            inserted_owner,
            OwnedDeclaration::scalar("missing", FOCUS_OPEN)
        )
        .unwrap(),
        None
    );

    let list = focused_list_source();
    let (parsed, owner) = parse_owner(&list);
    assert_eq!(
        set_owned_declaration(
            &parsed,
            owner.clone(),
            OwnedDeclaration::list("focused", [FOCUS_CLOSED, FOCUS_OPEN])
        )
        .unwrap(),
        None
    );

    // Re-rendering an already converted declaration is byte-stable.
    let edit = set_owned_declaration(
        &parsed,
        owner,
        OwnedDeclaration::list("focused", [FOCUS_CLOSED, FOCUS_OPEN, "2026-09-21T09:00:00+08:00--"]),
    )
    .unwrap()
    .expect("append edit");
    let once = apply_text_edits(list.clone(), vec![edit]).unwrap();
    let (reparsed, reowner) = parse_owner(&once);
    assert_eq!(
        set_owned_declaration(
            &reparsed,
            reowner,
            OwnedDeclaration::list("focused", [FOCUS_CLOSED, FOCUS_OPEN, "2026-09-21T09:00:00+08:00--"])
        )
        .unwrap(),
        None
    );
}

#[test]
fn previous_sibling_content_survives_a_declaration_edit_verbatim() {
    let source = format!(
        "Prelude kept\n\n`- Implement parser\n `+ task\n `= focused {FOCUS_CLOSED}\n `note Body kept `!{{strong}} and `\"raw kept\"\n\n `- Subtask title\n  `+ task\n\nTail kept\n"
    );
    let (parsed, owner) = parse_owner(&source);
    let edit = set_owned_declaration(
        &parsed,
        owner,
        OwnedDeclaration::list("focused", [FOCUS_CLOSED, FOCUS_OPEN]),
    )
    .unwrap()
    .expect("conversion edit");
    let edited = apply_text_edits(source.clone(), vec![edit]).unwrap();
    for verbatim in [
        "Prelude kept\n",
        " `note Body kept `!{strong} and `\"raw kept\"\n",
        " `- Subtask title\n  `+ task\n",
        "Tail kept\n",
    ] {
        assert!(edited.contains(verbatim), "missing {verbatim:?} in {edited}");
    }
    assert!(parse(&edited).is_valid(), "{:?}\n{edited}", parse(&edited).diagnostics);
}

#[test]
fn owned_declaration_mutation_matches_green_and_materialized_edits() {
    let source = closed_focus_leaf_source();
    let (parsed, owner) = parse_owner(&source);
    let green = GreenDocument::parse(source.clone());
    let declaration = OwnedDeclaration::list("focused", [FOCUS_CLOSED, FOCUS_OPEN]);
    assert_eq!(
        set_green_declaration(&green, owner.clone(), declaration.clone()).unwrap(),
        set_owned_declaration(&parsed, owner.clone(), declaration.clone()).unwrap()
    );
    assert_eq!(
        append_green_declaration_item(&green, owner.clone(), "focused", FOCUS_OPEN).unwrap(),
        append_owned_declaration_item(&parsed, owner.clone(), "focused", FOCUS_OPEN).unwrap()
    );
    assert_eq!(
        remove_green_declaration(&green, owner.clone(), "focused").unwrap(),
        remove_owned_declaration(&parsed, owner.clone(), "focused").unwrap()
    );
    assert_eq!(
        green_declaration_at(&green, owner, "focused").unwrap(),
        Some(OwnedDeclaration::scalar("focused", FOCUS_CLOSED))
    );
}

#[test]
fn empty_declaration_values_are_rejected_instead_of_rendered() {
    let mut owned = OwnedBlock::marked("-", "Task");
    assert_eq!(
        owned.set_declaration(OwnedDeclaration::list("focused", Vec::<String>::new())),
        Err(EditError::GeneratedInvalid)
    );
    assert_eq!(
        owned.set_declaration(OwnedDeclaration::scalar("focused", "")),
        Err(EditError::GeneratedInvalid)
    );
    assert_eq!(
        owned.append_declaration_item("focused", ""),
        Err(EditError::GeneratedInvalid)
    );
    assert_eq!(
        owned.set_declaration(OwnedDeclaration::scalar("", "value")),
        Err(EditError::GeneratedInvalid)
    );
}

#[test]
fn owned_set_declaration_inserts_after_the_last_declaration() {
    let source = "`- Task\n `+ task\n `@ id\n `= due 2026-09-21T09:00:00+08:00\n";
    let parsed = parse(source);
    assert!(parsed.is_valid(), "{:?}", parsed.diagnostics);
    let mut owned = OwnedBlock::from_syntax(source, &parsed.syntax.blocks[0]);
    assert!(owned
        .set_declaration(OwnedDeclaration::scalar("focused", FOCUS_CLOSED))
        .unwrap());
    assert_eq!(
        owned.declaration("focused"),
        Some(OwnedDeclaration::scalar("focused", FOCUS_CLOSED))
    );
    assert!(!owned
        .set_declaration(OwnedDeclaration::scalar("focused", FOCUS_CLOSED))
        .unwrap());
    let formatted = owned.format().unwrap();
    assert_eq!(
        formatted,
        "`- Task\n\n `+ task\n\n `@ id\n\n `= due 2026-09-21T09:00:00+08:00\n `= focused 2026-09-20T09:00:00+08:00--2026-09-20T11:00:00+08:00\n"
    );
    let reparsed = parse(&formatted);
    assert!(reparsed.is_valid(), "{:?}\n{formatted}", reparsed.diagnostics);

    assert_eq!(
        set_owned_declaration(
            &parsed,
            parsed.syntax.blocks[0].range().clone(),
            OwnedDeclaration::scalar("focused", FOCUS_CLOSED)
        )
        .unwrap()
        .map(|edit| apply_text_edits(source.to_string(), vec![edit]).unwrap()),
        Some(
            "`- Task\n `+ task\n `@ id\n `= due 2026-09-21T09:00:00+08:00\n `= focused 2026-09-20T09:00:00+08:00--2026-09-20T11:00:00+08:00\n".to_string()
        )
    );
}

#[test]
fn inserting_a_new_declaration_uses_the_anchor_separator_and_indent() {
    // The last declaration is a childless `=` leaf, so a new `=` declaration
    // stays on the compact single-newline run.
    let compact = "`- Task\n `+ task\n `= due 2026-09-21T09:00:00+08:00\n";
    let parsed = parse(compact);
    assert!(parsed.is_valid(), "{:?}", parsed.diagnostics);
    let edit = set_owned_declaration(
        &parsed,
        parsed.syntax.blocks[0].range().clone(),
        OwnedDeclaration::scalar("focused", FOCUS_CLOSED),
    )
    .unwrap()
    .expect("insert edit");
    assert_eq!(
        apply_text_edits(compact.to_string(), vec![edit]).unwrap(),
        "`- Task\n `+ task\n `= due 2026-09-21T09:00:00+08:00\n `= focused 2026-09-20T09:00:00+08:00--2026-09-20T11:00:00+08:00\n"
    );

    // A different-marker anchor keeps its blank separator and gains one
    // before the inserted declaration.
    let spaced = "`- Task\n `+ task\n `@ id\n\n `note body\n";
    let parsed = parse(spaced);
    assert!(parsed.is_valid(), "{:?}", parsed.diagnostics);
    let edit = set_owned_declaration(
        &parsed,
        parsed.syntax.blocks[0].range().clone(),
        OwnedDeclaration::list("focused", [FOCUS_CLOSED, FOCUS_OPEN]),
    )
    .unwrap()
    .expect("insert edit");
    let edited = apply_text_edits(spaced.to_string(), vec![edit]).unwrap();
    assert_eq!(
        edited,
        format!(
            "`- Task\n `+ task\n `@ id\n\n `= focused\n\n  `- {FOCUS_CLOSED}\n  `- {FOCUS_OPEN}\n\n `note body\n"
        )
    );
    assert!(parse(&edited).is_valid(), "{:?}\n{edited}", parse(&edited).diagnostics);
}

#[test]
fn refuses_to_rewrite_a_declaration_whose_children_are_not_value_items() {
    // `= focused` with a non-`-` child is not a representable scalar/list
    // shape: setting it fails explicitly instead of discarding the child,
    // while removal stays well defined.
    let source = "`- Task\n `+ task\n `= focused\n\n  `note body\n";
    let parsed = parse(source);
    assert!(parsed.is_valid(), "{:?}", parsed.diagnostics);
    let owner = parsed.syntax.blocks[0].range().clone();
    assert_eq!(owned_declaration_at(&parsed, owner.clone(), "focused").unwrap(), None);
    assert_eq!(
        set_owned_declaration(
            &parsed,
            owner.clone(),
            OwnedDeclaration::scalar("focused", FOCUS_CLOSED)
        ),
        Err(EditError::GeneratedInvalid)
    );
    let edit = remove_owned_declaration(&parsed, owner, "focused")
        .unwrap()
        .expect("removal edit");
    let edited = apply_text_edits(source.to_string(), vec![edit]).unwrap();
    assert_eq!(edited, "`- Task\n `+ task\n");
    assert!(parse(&edited).is_valid(), "{:?}\n{edited}", parse(&edited).diagnostics);
}

#[test]
fn aligns_all_argument_columns_by_unicode_display_width() {
    let source = "`row 名 一 x\n`row alphabet 二二 yy\n";
    let parsed = parse(source);
    let edits = crate::align_block_arguments(&parsed, source.find('名').unwrap()).unwrap();
    let aligned = apply_text_edits(source.to_string(), edits).unwrap();
    assert_eq!(aligned, "`row 名       一   x\n`row alphabet 二二 yy\n");
    assert!(
        crate::align_block_arguments(&parse(&aligned), aligned.find('名').unwrap())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn alignment_uses_combining_width_and_stays_within_the_maximal_sibling_run() {
    let source =
        "`outer\n `row e\u{301} x\n `row 界 yy\n\n `other break run\n\n `row a z\n `row aa zz\n";
    let parsed = parse(source);
    let edits = crate::align_block_arguments(&parsed, source.find("e\u{301}").unwrap()).unwrap();
    let aligned = apply_text_edits(source.to_string(), edits).unwrap();
    assert!(aligned.contains(" `row e\u{301}  x\n `row 界 yy\n"));
    assert!(aligned.contains(" `row a z\n `row aa zz\n"));
}

#[test]
fn alignment_is_unavailable_for_ineligible_or_already_aligned_runs() {
    for source in [
        "`row a  b\n`row aa b\n",
        "`row a b\n`other aa b\n",
        "`row a b\n`row aa b\n\n `child detail\n",
        "`row a b\n\n`() aa b\n\n `row\"\n  payload\n",
    ] {
        let parsed = parse(source);
        assert!(parsed.is_valid(), "{source:?}: {:?}", parsed.diagnostics);
        assert!(crate::align_block_arguments(&parsed, source.find("row").unwrap())
            .unwrap()
            .is_empty());
    }
}

#[test]
fn alignment_preserves_empty_arguments_and_escaped_boundary_spaces() {
    let source =
        "`row {} x {} z\n`row long yy q z\n\n`other break run\n\n`row {a} x\n`row longer y\n";
    let parsed = parse(source);
    let before = parsed.syntax.blocks[..2]
        .iter()
        .map(|block| match block {
            Block::Parsed(block) => block
                .content
                .positional_elements()
                .map(|inline| {
                    plumb_syntax::InlineContent::from_items(
                        plumb_syntax::inline_range(inline).clone(),
                        vec![inline.clone()],
                    )
                    .plain_text()
                })
                .collect::<Vec<_>>(),
            Block::Verbatim(_) => unreachable!(),
        })
        .collect::<Vec<_>>();
    let edits = crate::align_block_arguments(&parsed, source.find("{} x {} z\n").unwrap()).unwrap();
    let aligned = apply_text_edits(source.to_string(), edits).unwrap();
    let reparsed = parse(&aligned);
    let after = reparsed.syntax.blocks[..2]
        .iter()
        .map(|block| match block {
            Block::Parsed(block) => block
                .content
                .positional_elements()
                .map(|inline| {
                    plumb_syntax::InlineContent::from_items(
                        plumb_syntax::inline_range(inline).clone(),
                        vec![inline.clone()],
                    )
                    .plain_text()
                })
                .collect::<Vec<_>>(),
            Block::Verbatim(_) => unreachable!(),
        })
        .collect::<Vec<_>>();
    assert_eq!(after, before);

    let escaped = aligned.find("{a}").unwrap();
    let escaped_edits = crate::align_block_arguments(&reparsed, escaped).unwrap();
    let escaped_aligned = apply_text_edits(aligned, escaped_edits).unwrap();
    assert!(parse(&escaped_aligned).is_valid(), "{escaped_aligned:?}");
    assert!(crate::align_block_arguments(&parse(&escaped_aligned), escaped)
        .unwrap()
        .is_empty());
}

#[test]
fn creates_aligned_first_rest_associations() {
    let metadata = metadata_associations(
        &[
            ("title", "Project Guide"),
            ("created", "2026-08-26T00:00:00+08:00"),
        ],
        DeclarationEditOptions::default(),
    );
    let formatted = plumb_edit::OwnedDocument { blocks: metadata }.format().unwrap();
    assert_eq!(
        formatted,
        "`= title   Project Guide\n`= created 2026-08-26T00:00:00+08:00\n"
    );
}

#[test]
fn aligns_first_rest_associations_with_multiword_values() {
    let source = "`= title My Note\n`= created 2026-08-26T00:00:00+08:00\n";
    let parsed = plumb_syntax::parse(source);
    let offset = source.find("title").unwrap();
    let edits = crate::align_block_arguments(&parsed, offset).unwrap();
    let aligned = apply_text_edits(source.to_string(), edits).unwrap();
    assert_eq!(
        aligned,
        "`= title   My Note\n`= created 2026-08-26T00:00:00+08:00\n"
    );
}

#[test]
fn groups_multi_element_association_keys_but_not_first_rest_values() {
    let association = association("project title", "Project Guide");
    assert_eq!(
        association.format().unwrap(),
        "`= {project title} Project Guide\n"
    );
}

#[test]
fn property_mutations_align_only_the_affected_direct_runs() {
    let source =
        "`- Task\n\n `+ task\n\n `@ task-id\n\n `= due      tomorrow\n `= priority 20\n\n `note Keep\n";
    let parsed = parse(source);
    let mut owned = OwnedBlock::from_syntax(source, &parsed.syntax.blocks[0]);
    owned.insert_declaration(OwnedAttribute::quoted("created", "now"));
    let formatted = owned.format().unwrap();
    assert!(
        formatted.contains(" `= due      tomorrow\n `= priority 20\n `= created  now\n"),
        "{formatted:?}"
    );
    assert!(formatted.contains(" `note Keep\n"));

    owned.retain_attributes(
        |attribute| !matches!(attribute, OwnedAttribute::Pair { key, .. } if key == "priority"),
    );
    let removed = owned.format().unwrap();
    assert!(
        removed.contains(" `= due     tomorrow\n `= created now\n"),
        "{removed:?}"
    );
}

#[test]
fn non_property_mutations_do_not_align_existing_runs() {
    let source = "`- Task\n\n `= due tomorrow\n `= priority 20\n";
    let parsed = parse(source);
    let mut owned = OwnedBlock::from_syntax(source, &parsed.syntax.blocks[0]);
    owned.insert_declaration(OwnedAttribute::id("task-id"));
    assert!(owned
        .format()
        .unwrap()
        .contains(" `= due tomorrow\n `= priority 20\n"));
    owned.insert_declaration(OwnedAttribute::class("task"));
    assert!(owned
        .format()
        .unwrap()
        .contains(" `= due tomorrow\n `= priority 20\n"));

    let fresh = OwnedBlock::marked("-", "Task").with_aligned_attributes(vec![
        OwnedAttribute::bare("due", "tomorrow"),
        OwnedAttribute::bare("priority", "20"),
    ]);
    assert!(fresh
        .format()
        .unwrap()
        .contains(" `= due      tomorrow\n `= priority 20\n"));
}

#[test]
fn property_removal_does_not_align_a_separate_opaque_run() {
    let source = "`- Event\n\n `= date 2026-08-30\n `= timezone +08:00\n\n `@ split\n\n `= uid opaque\n `= when legacy\n";
    let parsed = parse(source);
    let mut owned = OwnedBlock::from_syntax(source, &parsed.syntax.blocks[0]);
    owned.retain_attributes(
        |attribute| !matches!(attribute, OwnedAttribute::Pair { key, .. } if key == "date"),
    );
    let formatted = owned.format().unwrap();
    assert!(formatted.contains(" `= timezone +08:00\n"), "{formatted:?}");
    assert!(
        formatted.contains(" `= uid opaque\n `= when legacy\n"),
        "{formatted:?}"
    );
}

#[test]
fn inserts_owned_metadata_and_replaces_or_removes_complete_blocks() {
    let source = "`# Existing\n";
    let parsed = parse(source);
    let metadata = [
        association("title", "Example"),
        association("created", "2026-08-26T00:00:00+08:00"),
    ];
    let mut insert = EditSession::new(&parsed, 0..0).unwrap();
    insert.insert_blocks(0, &metadata).unwrap();
    let edit = insert.finish().unwrap();
    assert_eq!(edit.range, 0..0);
    assert_eq!(
        edit.new_text,
        "`= title Example\n`= created 2026-08-26T00:00:00+08:00\n\n"
    );

    let first = parsed.syntax.blocks[0].range().clone();
    let replacement = replace_owned_block(
        &parsed,
        first.clone(),
        &OwnedBlock::marked("heading", "Replacement"),
    )
    .unwrap();
    assert_eq!(replacement.new_text, "`heading Replacement\n");
    let removal = remove_block(&parsed, first.clone()).unwrap();
    assert_eq!(removal.range, first);
    assert!(removal.new_text.is_empty());
    assert_eq!(remove_block(&parsed, 0..2), Err(EditError::InvalidRange));
}

#[test]
fn structured_multi_element_arguments_remain_recognizable_properties() {
    let mut block = OwnedBlock::marked("=", "");
    block.set_head_text_arguments(["title", "Project Guide"]);
    assert_eq!(
        crate::declarations::owned_declaration(&block),
        Some(OwnedAttribute::bare("title", "Project Guide"))
    );
    assert_eq!(block.format().unwrap(), "`= title {Project Guide}\n");
}

#[test]
fn list_fragment_owns_escaping_indentation_and_strict_validation() {
    let source = render_authored_declaration(OwnedDeclaration::list(
        "tags",
        ["中文 标签", "a{b}", "tick`"],
    ))
    .unwrap();
    let parsed = plumb_syntax::parse(&source);
    assert!(parsed.is_valid());
    let OwnedDeclarationValue::List(values) = OwnedBlock::marked("-", "Item")
        .with_children(vec![OwnedBlock::from_syntax(
            &source,
            &parsed.syntax.blocks[0],
        )])
        .declaration("tags")
        .unwrap()
        .value
    else {
        panic!("list")
    };
    assert_eq!(values, ["中文 标签", "a{b}", "tick`"]);
    assert!(
        render_authored_declaration(OwnedDeclaration::list("tags", [""]))
            .is_err()
    );
}

#[test]
fn owned_insertion_keeps_id_facet_property_order() {
    let source = "`- Item\n\n `@ item\n\n Body\n";
    let parsed = parse(source);
    let mut owned = OwnedBlock::from_syntax(source, &parsed.syntax.blocks[0]);
    owned.insert_declaration(OwnedAttribute::class("task"));
    owned.insert_declaration(OwnedAttribute::quoted("created", "now"));
    assert_eq!(markers(&owned), ["@ item", "+ task", "= created"]);
    let formatted = owned.format().unwrap();
    assert!(
        formatted.starts_with("`- Item\n\n `@ item\n\n `+ task\n\n `= created now\n\n Body"),
        "{formatted:?}"
    );

    owned.insert_declaration(OwnedAttribute::id("replaced"));
    assert_eq!(markers(&owned)[..2], ["@ replaced", "+ task"]);
}

#[test]
fn owned_insertion_never_moves_existing_disorder() {
    let source = "`- Item\n\n `= created now\n\n `@ item\n";
    let parsed = parse(source);
    let mut owned = OwnedBlock::from_syntax(source, &parsed.syntax.blocks[0]);
    owned.insert_declaration(OwnedAttribute::class("task"));
    owned.insert_declaration(OwnedAttribute::quoted("due", "later"));
    assert_eq!(markers(&owned), ["+ task", "= created", "@ item", "= due"]);
}

#[test]
fn built_blocks_write_declarations_in_authoring_order() {
    let owned = OwnedBlock::marked("-", "Item").with_attributes(vec![
        OwnedAttribute::quoted("created", "now"),
        OwnedAttribute::class("task"),
        OwnedAttribute::id("item"),
        OwnedAttribute::class("custom"),
    ]);
    assert_eq!(
        markers(&owned),
        ["@ item", "+ task", "+ custom", "= created"]
    );
}

#[test]
fn source_insertion_places_only_new_bytes_at_the_slot() {
    for newline in ["\n", "\r\n"] {
        let source = "`- Item\n\n `+ task\n\n `= created  now\n `= due      later\n\n Body\n"
            .replace('\n', newline);
        let green = GreenDocument::parse(&source);
        let id = insert_green_block_attribute(&green, 0..source.len(), OwnedAttribute::id("item"))
            .unwrap();
        assert!(id.range.is_empty());
        let edited = apply_text_edits(source.clone(), vec![id]).unwrap();
        assert_eq!(
            edited,
            "`- Item\n\n `@ item\n\n `+ task\n\n `= created  now\n `= due      later\n\n Body\n"
                .replace('\n', newline)
        );
        assert!(format_green(&GreenDocument::parse(&edited)).unwrap().is_empty());

        let facet = insert_green_block_attribute(
            &green,
            0..source.len(),
            OwnedAttribute::class("event"),
        )
        .unwrap();
        let edited = apply_text_edits(source.clone(), vec![facet]).unwrap();
        assert_eq!(
            edited,
            "`- Item\n\n `+ task\n `+ event\n\n `= created  now\n `= due      later\n\n Body\n"
                .replace('\n', newline)
        );
        assert!(format_green(&GreenDocument::parse(&edited)).unwrap().is_empty());

        let property = set_green_declaration(
            &green,
            0..source.len(),
            OwnedDeclaration::scalar("wait", "soon"),
        )
        .unwrap()
        .unwrap();
        assert!(property.range.is_empty());
        let edited = apply_text_edits(source.clone(), vec![property]).unwrap();
        assert!(edited.contains(&" `= due      later\n `= wait soon\n\n Body".replace('\n', newline)));
    }
}

fn transaction(
    source: &str,
    owner: DeclarationOwner,
    intents: &[DeclarationEdit],
    options: DeclarationEditOptions,
) -> String {
    let green = GreenDocument::parse(source);
    let edits = edit_green_declarations(&green, owner, intents, options).unwrap();
    assert!(edits.windows(2).all(|pair| pair[0].range.end <= pair[1].range.start));
    let edited = apply_text_edits(source.to_string(), edits).unwrap();
    assert!(parse(&edited).is_valid(), "{edited:?}");
    edited
}

fn first_block(source: &str) -> DeclarationOwner {
    DeclarationOwner::Block(parse(source).syntax.blocks[0].range().clone())
}

fn root() -> DeclarationOwner {
    DeclarationOwner::Root { cursor: None }
}

#[test]
fn property_alignment_is_identical_for_owned_block_and_root_owners() {
    let insert = [DeclarationEdit::property("created", "now")];
    let block = "`- Task\n `+ task\n `= due tomorrow\n `= p 1\n";
    let expected_rows = "`= due     tomorrow\n `= p       1\n `= created now\n";
    let edited = transaction(block, first_block(block), &insert, ALIGN);
    assert!(edited.contains(expected_rows), "{edited:?}");

    let mut owned = OwnedBlock::from_syntax(block, &parse(block).syntax.blocks[0]);
    assert!(edit_owned_declarations(&mut owned, &insert, ALIGN).unwrap());
    assert!(owned.format().unwrap().contains(expected_rows), "{:?}", owned.format());

    let document = "`= due tomorrow\n`= p 1\n\nBody\n";
    let edited = transaction(document, root(), &insert, ALIGN);
    assert_eq!(edited, "`= due     tomorrow\n`= p       1\n`= created now\n\nBody\n");
}

#[test]
fn property_removal_shrinks_alignment_for_every_owner() {
    let remove = [DeclarationEdit::remove_property("created")];
    let block = "`- Task\n `= due     tomorrow\n `= created now\n `= p       1\n";
    assert_eq!(
        transaction(block, first_block(block), &remove, DeclarationEditOptions::default()),
        "`- Task\n `= due tomorrow\n `= p   1\n"
    );
    let document = "`= due     tomorrow\n`= created now\n`= p       1\n\nBody\n";
    assert_eq!(
        transaction(document, root(), &remove, DeclarationEditOptions::default()),
        "`= due tomorrow\n`= p   1\n\nBody\n"
    );
}

#[test]
fn disabled_alignment_preserves_existing_padding_and_writes_one_space() {
    let block = "`- Task\n `= due     tomorrow\n `= created now\n";
    let options = DeclarationEditOptions {
        property_alignment: crate::PropertyAlignment::Never,
    };
    assert_eq!(
        transaction(block, first_block(block), &[DeclarationEdit::property("priority", "2")], options),
        "`- Task\n `= due     tomorrow\n `= created now\n `= priority 2\n"
    );
    assert_eq!(
        transaction(block, first_block(block), &[DeclarationEdit::remove_property("created")], options),
        "`- Task\n `= due     tomorrow\n"
    );
    let document = "`= title  Plan\n`= owner  me\n\nBody\n";
    assert_eq!(
        transaction(document, root(), &[DeclarationEdit::property("done", "now")], options),
        "`= title  Plan\n`= owner  me\n`= done now\n\nBody\n"
    );
    let metadata = metadata_associations(&[("title", "Plan"), ("created", "now")], options);
    assert_eq!(
        OwnedDocument { blocks: metadata }.format().unwrap(),
        "`= title Plan\n`= created now\n"
    );
}

#[test]
fn aligned_transactions_are_fixed_points_of_align_arguments() {
    for (source, owner, cursor_text) in [
        (
            "`- Task\n\n `= title My Note\n `= p 1\n",
            first_block("`- Task\n\n `= title My Note\n `= p 1\n"),
            "p ",
        ),
        ("`= title My Note\n`= p 1\n\nBody\n", root(), "p "),
    ] {
        let edited = transaction(
            source,
            owner,
            &[DeclarationEdit::property("created", "2026-08-26T00:00:00+08:00")],
            ALIGN,
        );
        assert!(edited.contains("title   My Note"), "{edited:?}");
        let parsed = parse(&edited);
        let offset = edited.find(cursor_text).unwrap();
        assert!(crate::align_block_arguments(&parsed, offset).unwrap().is_empty(), "{edited:?}");
        let formatted = format_green(&GreenDocument::parse(&edited)).unwrap();
        assert!(formatted.is_empty(), "{edited:?} {formatted:?}");
    }
}

#[test]
fn id_and_facet_changes_never_align_properties() {
    let block = "`- Task\n `= due tomorrow\n `= priority 1\n";
    assert_eq!(
        transaction(
            block,
            first_block(block),
            &[DeclarationEdit::id("task"), DeclarationEdit::facet("task")],
            DeclarationEditOptions::default()
        ),
        "`- Task\n `@ task\n\n `+ task\n\n `= due tomorrow\n `= priority 1\n"
    );
    let document = "`= due tomorrow\n`= priority 1\n\nBody\n";
    assert_eq!(
        transaction(document, root(), &[DeclarationEdit::facet("task")], DeclarationEditOptions::default()),
        "`= due tomorrow\n`= priority 1\n\n`+ task\n\nBody\n"
    );
}

#[test]
fn body_blocks_and_facets_break_root_and_block_runs() {
    let document = "`= a 1\n`= longer 2\n\nBody\n\n`= x 1\n`= y 2\n";
    assert_eq!(
        transaction(document, root(), &[DeclarationEdit::property("ab", "3")], ALIGN),
        "`= a      1\n`= longer 2\n`= ab     3\n\nBody\n\n`= x 1\n`= y 2\n"
    );
    let block = "`- Task\n `= a 1\n\n `note body\n\n `= x 1\n `= longer 2\n";
    let edited = transaction(
        block,
        first_block(block),
        &[DeclarationEdit::remove_property("longer")],
        ALIGN,
    );
    assert_eq!(edited, "`- Task\n `= a 1\n\n `note body\n\n `= x 1\n");
}

#[test]
fn transaction_matching_rules_are_shared_by_all_owners() {
    for owner_source in ["`- Task\n `= due one\n\n `note x\n\n `= due two\n", "`= due one\n\nx\n\n`= due two\n"] {
        let green = GreenDocument::parse(owner_source);
        let owner = if owner_source.starts_with("`- ") {
            first_block(owner_source)
        } else {
            root()
        };
        assert_eq!(
            edit_green_declarations(&green, owner.clone(), &[DeclarationEdit::property("due", "x")], KEEP),
            Err(EditError::GeneratedInvalid)
        );
        let removed = edit_green_declarations(&green, owner, &[DeclarationEdit::remove_property("due")], KEEP)
            .unwrap();
        let edited = apply_text_edits(owner_source.to_string(), removed).unwrap();
        assert!(!edited.contains("due"), "{edited:?}");
    }
    let document = GreenDocument::parse("`= title Plan\n");
    assert_eq!(
        edit_green_declarations(&document, root(), &[DeclarationEdit::id("x")], KEEP),
        Err(EditError::GeneratedInvalid)
    );
}

#[test]
fn preserve_aligns_single_equal_width_and_padded_runs_but_not_ragged_runs() {
    use crate::PropertyAlignment::{Always, Never, Preserve};
    for (before, preserved, always, never) in [
        ("`= a one\n", "`= a    one\n", "`= a    one\n", "`= a one\n"),
        ("`= a one\n`= b two\n", "`= a    one\n`= b    two\n", "`= a    one\n`= b    two\n", "`= a one\n`= b two\n"),
        ("`= 界  one\n`= abc two\n", "`= 界   one\n`= abc  two\n", "`= 界   one\n`= abc  two\n", "`= 界  one\n`= abc two\n"),
        ("`= a one\n`= abc two\n", "`= a one\n`= abc two\n", "`= a    one\n`= abc  two\n", "`= a one\n`= abc two\n"),
    ] {
        for (mode, expected) in [(Preserve, preserved), (Always, always), (Never, never)] {
            let options = DeclarationEditOptions { property_alignment: mode };
            let intents = [DeclarationEdit::property("long", "three")];
            let expected = format!("{expected}`= long three\n");
            assert_eq!(transaction(before, root(), &intents, options), expected);
            let nest = |rows: &str| format!("`- Item\n\n{}", rows.lines().map(|line| format!(" {line}\n")).collect::<String>());
            let source = nest(before);
            assert_eq!(transaction(&source, first_block(&source), &intents, options), nest(&expected));
            let mut owned = OwnedBlock::from_syntax(&source, &parse(&source).syntax.blocks[0]);
            edit_owned_declarations(&mut owned, &intents, options).unwrap();
            assert_eq!(owned.format().unwrap(), nest(&expected));
        }
    }
}

#[test]
fn preserve_uses_original_run_when_removing_the_longest_key() {
    let options = DeclarationEditOptions::default();
    let remove = [DeclarationEdit::remove_property("long")];
    for (before, expected) in [
        ("`= a    one\n`= long two\n", "`= a one\n"),
        ("`= a  one\n`= long two\n", "`= a  one\n"),
    ] {
        assert_eq!(transaction(before, root(), &remove, options), expected);
    }
}

#[test]
fn preserve_realigns_both_sides_when_a_scalar_becomes_a_list() {
    let before = "`= a    one\n`= long two\n`= bb   three\n";
    let edit = [DeclarationEdit::SetProperty(OwnedDeclaration::list("long", ["two"]))];
    let edited = transaction(before, root(), &edit, DeclarationEditOptions::default());
    assert!(edited.starts_with("`= a one\n`= long\n"), "{edited}");
    assert!(edited.ends_with("`= bb three\n"), "{edited}");
}
