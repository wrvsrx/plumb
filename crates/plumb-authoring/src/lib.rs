//! Official semantic profile authoring.
//!
//! This crate translates the standard semantic profile's writing rules into
//! marker-opaque `plumb-edit` intents: declaration construction and value
//! shapes, declaration order, document root metadata regions, explicit id
//! targets, alignment column splits and legacy structure migrations.
mod declarations;
mod root;
mod sections;
#[cfg(test)]
mod tests;

pub use declarations::{
    aligned_associations, append_green_declaration_item, append_owned_declaration_item,
    association, declaration_ranking, green_block_attribute_target, green_declaration_at,
    insert_green_block_attribute, owned_declaration_at, remove_green_declaration,
    remove_owned_declaration, render_authored_declaration, set_green_declaration,
    set_owned_declaration, Declarations, GreenBlockAttributeTarget, OwnedAttribute,
    OwnedDeclaration, OwnedDeclarationValue, OwnedValue, DECLARATION_MARKERS, FACET, ID,
    LIST_ITEM, PROPERTY,
};
pub use root::{
    edit_green_root_declarations, edit_green_root_declarations_at, green_root_declaration,
    root_declaration_region, RootDeclarationEdit,
};
pub use sections::{
    canonicalize_structure_markers, migrate_hash_sections, sectionize_imported_headings,
};

use plumb_edit::{ColumnSplit, EditError, TextEdit};
use plumb_syntax::{GreenDocument, Inline, ParsedBlock, ParsedDocument};

/// Column split of the official profile for Align arguments: a property aligns
/// its key against the rest of its value; a row containing an inline
/// declaration member is not aligned; other rows align every element.
pub fn alignment_split(block: &ParsedBlock) -> Option<ColumnSplit> {
    if block.content.items.iter().any(|inline| {
        matches!(
            inline,
            Inline::Group { mark: Some(mark), .. } if DECLARATION_MARKERS.contains(&mark.marker.as_str())
        )
    }) {
        return None;
    }
    match block.mark.as_ref() {
        Some(mark) if mark.marker == PROPERTY => Some(ColumnSplit::FirstRest),
        _ => Some(ColumnSplit::Elements),
    }
}

/// Align the sibling run at `offset` using the official column split.
pub fn align_block_arguments(
    parsed: &ParsedDocument,
    offset: usize,
) -> Result<Vec<TextEdit>, EditError> {
    plumb_edit::align_block_arguments(parsed, offset, &alignment_split)
}

/// Align the sibling run at `offset` in a green revision using the official
/// column split.
pub fn align_green_block_arguments(
    document: &GreenDocument,
    offset: usize,
) -> Result<Vec<TextEdit>, EditError> {
    plumb_edit::align_green_block_arguments(document, offset, &alignment_split)
}
