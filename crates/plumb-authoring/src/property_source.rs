use std::{collections::{HashMap, VecDeque}, fmt, ops::Range};

use plumb_edit::{
    edit_green_owner_children_preserving_unedited, green_owner_children, ChildEdit, EditError,
    GreenChild, OwnedBlock, OwnedDocument, TextEdit,
};
use plumb_syntax::{parse, Diagnostic, GreenDocument};

use crate::{declaration_ranking, root::root_property_key, PROPERTY};

#[derive(Debug, PartialEq, Eq)]
pub enum PropertySourceError {
    Syntax(Vec<Diagnostic>),
    NotProperty { start: usize },
    Edit(EditError),
}

impl fmt::Display for PropertySourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax(diagnostics) => {
                for (index, diagnostic) in diagnostics.iter().enumerate() {
                    if index != 0 { writeln!(f)?; }
                    write!(f, "{} (bytes {}–{}): {}", diagnostic.code, diagnostic.range.start,
                        diagnostic.range.end, diagnostic.message)?;
                }
                Ok(())
            }
            Self::NotProperty { start } => write!(f, "expected a property (`= key …) at byte {start}; IDs, facets and body blocks are not editable here"),
            Self::Edit(error) => write!(f, "cannot apply properties without changing the surrounding item: {error:?}"),
        }
    }
}

impl From<EditError> for PropertySourceError {
    fn from(error: EditError) -> Self { Self::Edit(error) }
}

fn direct_properties(document: &GreenDocument, owner: Range<usize>) -> Result<Vec<GreenChild>, EditError> {
    if !document.is_valid() { return Err(EditError::GeneratedInvalid); }
    let mut children = green_owner_children(document, owner, &[PROPERTY])?;
    children.retain(|child| is_property(&child.block));
    Ok(children)
}

fn is_property(block: &OwnedBlock) -> bool {
    matches!(block, OwnedBlock::Parsed { marker: Some(marker), raw: None, .. } if marker == PROPERTY)
}

fn project(children: impl IntoIterator<Item = OwnedBlock>) -> Result<String, EditError> {
    OwnedDocument { blocks: children.into_iter().collect() }.format()
}

/// Project only direct parsed properties, at column zero, with their full values.
pub fn green_property_source(document: &GreenDocument, owner: Range<usize>) -> Result<String, PropertySourceError> {
    Ok(project(direct_properties(document, owner)?.into_iter().map(|child| child.block))?)
}

/// Replace the projected property sequence using the shared child transaction.
pub fn replace_green_property_source(
    document: &GreenDocument,
    owner: Range<usize>,
    source: &str,
) -> Result<Vec<TextEdit>, PropertySourceError> {
    let old = direct_properties(document, owner.clone())?;
    if source.replace("\r\n", "\n") == project(old.iter().map(|child| child.block.clone()))?.replace("\r\n", "\n") {
        return Ok(Vec::new());
    }
    let parsed = parse(source);
    if !parsed.is_valid() { return Err(PropertySourceError::Syntax(parsed.diagnostics)); }
    let mut by_key = HashMap::<String, VecDeque<usize>>::new();
    for (index, child) in old.iter().enumerate() {
        if let Some(key) = root_property_key(&child.block) {
            by_key.entry(key).or_default().push_back(index);
        }
    }
    let mut retained = vec![false; old.len()];
    let mut changes = Vec::new();
    for block in &parsed.syntax.blocks {
        let owned = OwnedBlock::from_syntax(source, block);
        let key = is_property(&owned).then(|| root_property_key(&owned)).flatten()
            .ok_or_else(|| PropertySourceError::NotProperty { start: block.range().start })?;
        if let Some(index) = by_key.get_mut(&key).and_then(VecDeque::pop_front) {
            let child = &old[index];
            retained[index] = true;
            if child.block.format()?.replace("\r\n", "\n") != owned.format()?.replace("\r\n", "\n") {
                changes.push(ChildEdit::Replace { range: child.range.clone(), block: owned });
            }
        } else {
            changes.push(ChildEdit::Insert(owned));
        }
    }
    changes.extend(old.into_iter().zip(retained).filter_map(|(child, retained)| {
        (!retained).then_some(ChildEdit::Remove(child.range))
    }));
    Ok(edit_green_owner_children_preserving_unedited(document, owner, &changes, declaration_ranking())?)
}

#[cfg(test)]
mod tests {
    use plumb_edit::apply_text_edits;
    use super::*;

    #[test]
    fn projects_and_edits_only_direct_properties_in_context() {
        let source = "`# Parent\r\n   `- Item\r\n    `@ kept\r\n    `= color   red\r\n    `+ task\r\n    `- Child\r\n     `= hidden yes\r\n    `= tags\r\n     `- old\r\n   `- Sibling\r\n";
        let document = GreenDocument::parse(source);
        let owner = plumb_edit::green_marked_owner_range(&document, source.find("`- Item").unwrap(), &["-"]).unwrap();
        let shown = green_property_source(&document, owner.clone()).unwrap();
        assert!(shown.starts_with("`= color   red\n"), "{shown:?}");
        assert!(shown.contains("`= tags\n") && shown.contains(" `- old") && !shown.contains("hidden") && !shown.contains("kept"));
        assert!(replace_green_property_source(&document, owner.clone(), &shown).unwrap().is_empty());
        let input = shown.replace("`- old", "`- new").replace("`= color   red", "`= color   blue") + "\n`= note extra\n";
        let updated = apply_text_edits(source.into(), replace_green_property_source(&document, owner.clone(), &input).unwrap()).unwrap();
        assert!(updated.contains("    `@ kept\r\n    `= color   blue\r\n    `+ task\r\n    `- Child\r\n     `= hidden yes\r\n"), "{updated:?}");
        let updated_document = GreenDocument::parse(&updated);
        let updated_owner = plumb_edit::green_marked_owner_range(&updated_document, owner.start, &["-"]).unwrap();
        let shown = green_property_source(&updated_document, updated_owner).unwrap();
        assert!(shown.contains(" `- new") && shown.contains("`= note extra"), "{shown:?}");
        let removed = apply_text_edits(source.into(), replace_green_property_source(&document, owner, "").unwrap()).unwrap();
        assert_eq!(removed, "`# Parent\r\n   `- Item\r\n    `@ kept\r\n    `+ task\r\n    `- Child\r\n     `= hidden yes\r\n   `- Sibling\r\n");
    }

    #[test]
    fn deleting_a_property_does_not_move_other_keys_across_body_children() {
        let source = "`- Item\n `= drop red\n `- Child\n `= keep   blue\n";
        let document = GreenDocument::parse(source);
        let owner = 0..source.len();
        let edits = replace_green_property_source(&document, owner, "`= keep   blue\n").unwrap();
        assert_eq!(edits.len(), 1);
        assert_eq!(apply_text_edits(source.into(), edits).unwrap(), "`- Item\n `- Child\n `= keep   blue\n");
    }

    #[test]
    fn rejects_nonproperties_and_syntax_errors() {
        let document = GreenDocument::parse("`- Item\n `@ kept\n `+ task\n\n Child body.\n");
        let owner = 0..document.source().len();
        for source in ["`@ new", "`+ event", "`- Child", "`= key yes\n`@ new", "`=", "`=   {}", "`= key {"] {
            assert!(replace_green_property_source(&document, owner.clone(), source).is_err(), "{source:?}");
        }
        assert!(green_property_source(&document, owner.clone()).unwrap().is_empty());
        let edit = replace_green_property_source(&document, owner, "`= custom first\n").unwrap();
        let updated = apply_text_edits(document.source().into(), edit).unwrap();
        assert!(updated.contains(" `@ kept\n `+ task\n") && updated.contains(" `= custom first\n") && updated.contains("\n\n Child body.\n"), "{updated:?}");
    }
}
