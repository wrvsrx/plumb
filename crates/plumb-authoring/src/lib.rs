//! Official semantic profile authoring.
//!
//! This crate translates the standard semantic profile's writing rules into
//! marker-opaque `plumb-edit` intents: declaration construction and value
//! shapes, declaration order, document root metadata regions, explicit id
//! targets, alignment column splits and legacy structure migrations.
mod declarations;
mod edit;
mod property_source;
pub use property_source::{green_property_source, replace_green_property_source, PropertySourceError};
mod root;
mod sections;
#[cfg(test)]
mod tests;

pub use declarations::{
    association, declaration_ranking, green_block_attribute_target, green_declaration_at,
    owned_declaration_at, render_authored_declaration, Declarations, GreenBlockAttributeTarget,
    OwnedAttribute, OwnedDeclaration, OwnedDeclarationValue, OwnedValue, DECLARATION_MARKERS,
    FACET, ID, LIST_ITEM, PROPERTY,
};
pub use edit::{
    edit_green_declarations, edit_owned_declarations, metadata_associations, with_declarations,
    DeclarationEdit, DeclarationEditOptions, DeclarationOwner, PropertyAlignment,
};
pub use root::{green_root_declaration, root_declaration_region};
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
