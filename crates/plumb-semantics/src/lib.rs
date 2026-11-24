mod tags;
pub use tags::{
    green_tag_completion_context, tag_completion_context, TagCompletionContext, TagOwner, TagSet,
    TaggedOwner,
};
mod category;
pub use category::Category;
mod citations;
mod declarations;
pub use declarations::{
    block_declarations, blocks_declarations, declared_id, has_facet, inline_declarations, is_facet, AttrItem,
    AttrValue, Attributes,
};
mod definitions;
mod document;
#[cfg(feature = "profile-semantic-stages")]
pub use document::profiling;
mod events;
mod headings;
pub use headings::is_section;
mod inline_styles;
mod lists;
mod math;
mod metadata;
mod queries;
mod quotes;
mod records;
mod tables;
mod tasks;
mod text;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ItemFacet {
    None,
    Task,
    Event,
    Conflict,
}

/// Whether `block` is an item (standard semantics 1.1): a `-`, `.` or `#`
/// owner in body position that is not a table row or cell.
pub(crate) fn is_item(
    block: &plumb_syntax::ParsedBlock,
    table_parts: &std::collections::HashSet<usize>,
) -> bool {
    block
        .mark
        .as_ref()
        .is_some_and(|mark| matches!(mark.marker.as_str(), "-" | "." | "#"))
        && !table_parts.contains(&block.range.start)
}

pub(crate) fn item_facet(block: &plumb_syntax::ParsedBlock) -> ItemFacet {
    let Some(mark) = &block.mark else {
        return ItemFacet::None;
    };
    if !matches!(mark.marker.as_str(), "-" | "." | "#") {
        return ItemFacet::None;
    }
    match (has_facet(block, "task"), has_facet(block, "event")) {
        (false, false) => ItemFacet::None,
        (true, false) => ItemFacet::Task,
        (false, true) => ItemFacet::Event,
        (true, true) => ItemFacet::Conflict,
    }
}

pub(crate) fn table_structural_item_starts(
    valid: plumb_syntax::SemanticDocument<'_>,
) -> std::collections::HashSet<usize> {
    table_part_starts(&valid.syntax().blocks)
}

/// Start offsets of table rows and cells (standard semantics 1.1): structural
/// parts that are not items even when spelled with an item marker.
pub(crate) fn table_part_starts(
    blocks: &[plumb_syntax::Block],
) -> std::collections::HashSet<usize> {
    let tables = tables::analyze_table_blocks(blocks);
    tables
        .tables
        .iter()
        .flat_map(|table| {
            table.rows.into_iter().flat_map(|row| {
                std::iter::once(row.range.start)
                    .chain(row.cells.into_iter().map(|cell| cell.range.start))
            })
        })
        .collect()
}

pub(crate) fn inline_selection_range(
    content: &plumb_syntax::InlineContent,
) -> std::ops::Range<usize> {
    let view = owner_semantic_view(content);
    let Some(first) = view.positional.first() else {
        return content.range.end..content.range.end;
    };
    let mut range = element_selection_range(first);
    if let Some(last) = view.positional.last() {
        range.end = element_selection_range(last).end;
    }
    range
}

pub(crate) fn element_selection_range(
    content: &plumb_syntax::InlineContent,
) -> std::ops::Range<usize> {
    match content.items.as_slice() {
        [plumb_syntax::Inline::Group {
            mark: None,
            content,
            ..
        }] => content.range.clone(),
        [plumb_syntax::Inline::Verbatim {
            mark: None,
            text_range,
            ..
        }] => text_range.clone(),
        _ => content.range.clone(),
    }
}

pub fn has_embed_facet(content: &plumb_syntax::InlineContent) -> bool {
    content.items.iter().any(|inline| {
        let plumb_syntax::Inline::Group {
            mark: Some(mark),
            content,
            ..
        } = inline
        else {
            return false;
        };
        if mark.marker != "+" {
            return false;
        }
        let view = owner_semantic_view(content);
        let Some(arguments) = view.split_first() else {
            return false;
        };
        arguments.rest.is_empty()
            && plumb_syntax::plain_scalar(arguments.first).as_deref() == Some("embed")
    })
}

mod media;
pub use media::{embed_media_type, MediaKind, MediaType};

pub struct OwnerSemanticView<'a> {
    content: &'a plumb_syntax::InlineContent,
    pub positional: Vec<plumb_syntax::InlineContent>,
    item_indices: Vec<usize>,
}

pub struct FirstRestView<'a> {
    pub first: &'a plumb_syntax::InlineContent,
    pub rest: &'a [plumb_syntax::InlineContent],
    content: &'a plumb_syntax::InlineContent,
    rest_indices: &'a [usize],
}

impl FirstRestView<'_> {
    pub fn rest_range(&self) -> Option<std::ops::Range<usize>> {
        Some(self.rest.first()?.range.start..self.rest.last()?.range.end)
    }

    pub fn rest_plain_text(&self) -> String {
        self.rest_content()
            .map_or_else(String::new, |content| text::plain_text(&content))
    }

    pub fn rest_content(&self) -> Option<plumb_syntax::InlineContent> {
        semantic_content_from_indices(self.content, self.rest_indices)
    }

    pub fn rest_has_declarations(&self) -> bool {
        let (Some(first), Some(last)) = (self.rest_indices.first(), self.rest_indices.last())
        else {
            return false;
        };
        self.content.items[*first..=*last]
            .iter()
            .any(is_inline_declaration)
    }

    pub fn rest_declaration_ranges(&self) -> Vec<std::ops::Range<usize>> {
        let (Some(first), Some(last)) = (self.rest_indices.first(), self.rest_indices.last())
        else {
            return Vec::new();
        };
        self.content.items[*first..=*last]
            .iter()
            .filter(|inline| is_inline_declaration(inline))
            .map(|inline| plumb_syntax::inline_range(inline).clone())
            .collect()
    }
}

impl OwnerSemanticView<'_> {
    pub fn split_first(&self) -> Option<FirstRestView<'_>> {
        let (first, rest) = self.positional.split_first()?;
        Some(FirstRestView {
            first,
            rest,
            content: self.content,
            rest_indices: self.item_indices.get(1..).unwrap_or_default(),
        })
    }

    pub fn visible_content(&self) -> Option<plumb_syntax::InlineContent> {
        semantic_content_from_indices(self.content, &self.item_indices)
    }
}

pub fn owner_semantic_view(content: &plumb_syntax::InlineContent) -> OwnerSemanticView<'_> {
    let mut positional = Vec::new();
    let mut item_indices = Vec::new();
    for (index, inline) in content.items.iter().enumerate() {
        if !inline.is_whitespace() && !is_inline_declaration(inline) {
            positional.push(plumb_syntax::InlineContent::from_items(
                plumb_syntax::inline_range(inline).clone(),
                vec![inline.clone()],
            ));
            item_indices.push(index);
        }
    }
    OwnerSemanticView {
        content,
        positional,
        item_indices,
    }
}

pub(crate) fn positional_elements(
    content: &plumb_syntax::InlineContent,
) -> Vec<plumb_syntax::InlineContent> {
    owner_semantic_view(content).positional
}

fn semantic_content_from_indices(
    content: &plumb_syntax::InlineContent,
    indices: &[usize],
) -> Option<plumb_syntax::InlineContent> {
    let (first, last) = (*indices.first()?, *indices.last()?);
    let mut items = Vec::new();
    for inline in &content.items[first..=last] {
        if is_inline_declaration(inline) {
            continue;
        }
        if inline.is_whitespace()
            && items
                .last()
                .is_some_and(plumb_syntax::Inline::is_whitespace)
        {
            continue;
        }
        items.push(inline.clone());
    }
    Some(plumb_syntax::InlineContent::from_items(
        plumb_syntax::inline_range(&content.items[first]).start
            ..plumb_syntax::inline_range(&content.items[last]).end,
        items,
    ))
}

fn is_inline_declaration(inline: &plumb_syntax::Inline) -> bool {
    matches!(
        inline,
        plumb_syntax::Inline::Group {
            mark: Some(mark),
            ..
        } if matches!(mark.marker.as_str(), "@" | "+" | "=")
    )
}

pub fn is_document_declaration(block: &plumb_syntax::Block) -> bool {
    let plumb_syntax::Block::Parsed(block) = block else {
        return false;
    };
    block
        .mark
        .as_ref()
        .is_some_and(|mark| matches!(mark.marker.as_str(), "=" | "+" | "@"))
}

pub fn is_block_declaration(
    _owner: &plumb_syntax::ParsedBlock,
    child: &plumb_syntax::Block,
) -> bool {
    let plumb_syntax::Block::Parsed(child) = child else {
        return false;
    };
    (child.children.is_empty() || tags::is_tags_property(child))
        && child
            .mark
            .as_ref()
            .is_some_and(|mark| matches!(mark.marker.as_str(), "@" | "+" | "="))
}

pub fn body_children(
    owner: &plumb_syntax::ParsedBlock,
) -> impl DoubleEndedIterator<Item = &plumb_syntax::Block> {
    let association_value = owner.mark.as_ref().is_some_and(|mark| mark.marker == "=");
    owner
        .children
        .iter()
        .filter(move |child| !association_value && !is_block_declaration(owner, child))
}

pub use citations::{analyze_citations, CitationOutput, CitationRecord, CitationRecordView};
pub use definitions::{
    analyze_definitions, DefinitionGroups, DefinitionList, DefinitionOutput, DefinitionRecord,
};
pub use document::{
    analyze_document, analyze_document_incremental, analyze_green_document,
    analyze_green_document_incremental, analyze_green_regions, resource_owner_kind_is_valid,
    resource_target_is_valid, AnchorKind, AnchorRecord, DocumentChange, DocumentOutput,
    EmbedRecord, EmbedRecordView, EmbedTarget, EventLinkRange, ExportedSemanticChangeKinds,
    ExportedSemanticDelta, ExportedSemanticSummary, LinkRecord, LinkRecordView, LinkSpelling,
    LinkTarget, SemanticNodeSnapshot, SemanticRecordAddress, SemanticRecordChange,
    SemanticRecordEntry, SemanticRoot, SourceBacked,
};
pub use events::{
    analyze_events, EventField, EventOutput, EventRecord, EventRecordView, EventRecords,
};
pub use headings::{analyze_headings, analyze_recovered_headings, Heading, HeadingOutput};
pub use inline_styles::{
    analyze_inline_styles, InlineStyleKind, InlineStyleOutput, InlineStyleRecord,
    InlineStyleRecordView,
};
pub use lists::{analyze_lists, ListGroup, ListGroups, ListItemRecord, ListKind, ListOutput};
pub use math::{analyze_math, MathKind, MathOutput, MathRecord, MathRecordView};
pub use metadata::{
    analyze_metadata, green_completion_document_title, green_recovered_bibliography_sources,
    recovered_bibliography_sources,
    BibliographySource, DocumentFacet, MetadataBlock, MetadataEntry, MetadataListItem,
    MetadataOutput, MetadataValue,
};
pub use queries::{
    event_category_completion_context, green_event_category_completion_context, EventCategoryCompletionContext,
    attribute_completion_context, citation_completion_context, construct_completion_context,
    embed_completion_context, event_title_completion_context, green_attribute_completion_context,
    green_citation_completion_context, green_construct_completion_context,
    green_embed_completion_context, green_event_title_completion_context,
    green_link_completion_context, green_task_dependency_completion_context,
    link_completion_context, task_dependency_completion_context, AttributeCompletion,
    AttributeCompletionContext, CitationCompletionContext, ConstructCompletionContext,
    EmbedCompletionContext, EventTitleCompletionContext, LinkCompletionContext,
    TaskDependencyCompletionContext,
};
pub use quotes::{analyze_quotes, QuoteOutput, QuoteRecord, QuoteRecordView};
pub use records::{
    RelativeSemanticRecord, SemanticDiagnostics, SemanticRecordView, SemanticRecords,
};
pub use tables::{analyze_tables, TableCellRecord, TableOutput, TableRecord, TableRowRecord};
pub use tasks::{
    analyze_green_document_task, analyze_green_tasks, analyze_tasks, next_task_datetime,
    parse_task_reference_target, valid_task_datetime, FocusInterval, FocusProblem,
    FocusProblemCode, TaskDependency, TaskField, TaskFocus, TaskOutput, TaskOwner, TaskRecord,
    TaskReferenceTarget, TaskState, TaskStatus,
};
pub use text::plain_text as semantic_plain_text;

mod ancestry;
pub use ancestry::{NodeAncestor, node_ancestors};
