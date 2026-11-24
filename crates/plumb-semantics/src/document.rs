use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;
use std::sync::{Arc, OnceLock};

use plumb_syntax::{Block, Diagnostic, DiagnosticSeverity, Document, Inline, InlineContent, ValidDocument, ValidGreenDocument};
use crate::declarations::{AttrItem, Attributes};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::headings::{heading_topology_eq, reduce_heading_outputs};
use crate::lists::{ListGroupSegment, ReducedListGroup};
use crate::records::{DiagnosticSegment, RecordSegment};
use crate::{
    analyze_citations, analyze_events, analyze_headings, analyze_inline_styles, analyze_lists,
    analyze_math, analyze_quotes, analyze_tables, CitationOutput, EventOutput, HeadingOutput,
    InlineStyleOutput, ListGroups, ListKind, ListOutput, MathOutput, MetadataOutput, MetadataValue,
    QuoteOutput, RelativeSemanticRecord, SemanticDiagnostics, SemanticRecords, TableOutput,
    TaskOutput,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceBacked<T> {
    pub value: T,
    pub raw: String,
    pub range: Range<usize>,
    decoded_boundaries: Vec<usize>,
}

impl SourceBacked<String> {
    pub(crate) fn decoded_offset(&self, source_offset: usize) -> usize {
        self.decoded_boundaries
            .partition_point(|boundary| *boundary <= source_offset)
            .saturating_sub(1)
    }

    pub fn source_range(&self, decoded: Range<usize>) -> Option<Range<usize>> {
        Some(
            *self.decoded_boundaries.get(decoded.start)?
                ..*self.decoded_boundaries.get(decoded.end)?,
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AnchorKind {
    Heading,
    Block,
    Inline,
    VerbatimBlock,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnchorRecord {
    pub category: crate::Category,
    pub item: bool,
    pub id: SourceBacked<String>,
    pub kind: AnchorKind,
    pub range: Range<usize>,
    pub selection_range: Range<usize>,
}

impl RelativeSemanticRecord for AnchorRecord {
    fn start(&self) -> usize {
        self.range.start
    }

    fn shift(&mut self, delta: isize) {
        self.category.shift(delta);
        shift_source_backed(&mut self.id, delta);
        shift_range(&mut self.range, delta);
        shift_range(&mut self.selection_range, delta);
    }
}

impl<'a> crate::SemanticRecordView<'a, AnchorRecord> {
    pub fn category_declaration_ranges(self) -> impl Iterator<Item = Range<usize>> + 'a {
        let offset = self.offset;
        self.record
            .category
            .declarations
            .iter()
            .map(move |range| shifted_range(range, offset))
    }

    /// Accounting target eligibility and category validity affect task totals.
    pub fn duration_inputs_equal(self, other: Self) -> bool {
        self.record.item == other.record.item
            && self.record.category == other.record.category
    }

    /// Reference identity and declaration lens position; navigation spans may differ.
    pub fn reference_inputs_equal(self, other: Self) -> bool {
        self.id_value() == other.id_value()
            && self.kind() == other.kind()
            && if self.kind() == AnchorKind::Inline {
                self.id_range() == other.id_range()
            } else {
                self.owner_range().start == other.owner_range().start
            }
    }

    pub fn kind(self) -> AnchorKind {
        self.record.kind
    }

    pub fn owner_range(self) -> Range<usize> {
        shifted_range(&self.record.range, self.offset)
    }

    pub fn id_range(self) -> Range<usize> {
        shifted_range(&self.record.id.range, self.offset)
    }

    pub fn id_value(self) -> &'a str {
        &self.record.id.value
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LinkTarget {
    Anchor {
        path: Option<String>,
        fragment: String,
    },
    Document {
        path: String,
    },
    External,
    File {
        path: String,
    },
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LinkSpelling {
    Positional,
    Verbatim {
        envelope: Range<usize>,
        quote_count: usize,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkRecord {
    pub range: Range<usize>,
    pub selection_range: Range<usize>,
    pub target: SourceBacked<String>,
    pub target_kind: LinkTarget,
    pub spelling: LinkSpelling,
    pub target_range: Range<usize>,
    pub target_element_count: usize,
    pub target_declaration_ranges: Vec<Range<usize>>,
    pub path_range: Option<Range<usize>>,
    pub fragment_range: Option<Range<usize>>,
}

pub type LinkRecordView<'a> = crate::SemanticRecordView<'a, LinkRecord>;

impl<'a> LinkRecordView<'a> {
    /// Resolution, containment, locations and deduplication, excluding editing-only spelling.
    pub fn reference_inputs_equal(self, other: Self) -> bool {
        self.range() == other.range()
            && self.selection_range() == other.selection_range()
            && self.target_value() == other.target_value()
            && self.target_kind() == other.target_kind()
            && self.target_source_range() == other.target_source_range()
            && self
                .record
                .path_range
                .as_ref()
                .map(|range| shifted_range(range, self.offset))
                == other
                    .record
                    .path_range
                    .as_ref()
                    .map(|range| shifted_range(range, other.offset))
            && self
                .record
                .fragment_range
                .as_ref()
                .map(|range| shifted_range(range, self.offset))
                == other
                    .record
                    .fragment_range
                    .as_ref()
                    .map(|range| shifted_range(range, other.offset))
    }

    pub fn selection_range(self) -> Range<usize> {
        shifted_range(&self.record.selection_range, self.offset)
    }

    pub fn target_source_range(self) -> Range<usize> {
        shifted_range(&self.record.target.range, self.offset)
    }

    pub fn target_kind(self) -> &'a LinkTarget {
        &self.record.target_kind
    }

    pub fn range(self) -> Range<usize> {
        shifted_range(&self.record.range, self.offset)
    }

    pub fn target_value(self) -> &'a str {
        &self.record.target.value
    }

    pub fn spelling(self) -> &'a LinkSpelling {
        &self.record.spelling
    }
}

impl RelativeSemanticRecord for LinkRecord {
    fn start(&self) -> usize {
        self.range.start
    }

    fn shift(&mut self, delta: isize) {
        shift_range(&mut self.range, delta);
        shift_range(&mut self.selection_range, delta);
        shift_source_backed(&mut self.target, delta);
        if let LinkSpelling::Verbatim { envelope, .. } = &mut self.spelling {
            shift_range(envelope, delta);
        }
        shift_range(&mut self.target_range, delta);
        for range in &mut self.target_declaration_ranges {
            shift_range(range, delta);
        }
        for range in [&mut self.path_range, &mut self.fragment_range]
            .into_iter()
            .flatten()
        {
            shift_range(range, delta);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum EmbedTarget {
    External,
    File { path: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbedRecord {
    pub range: Range<usize>,
    pub selection_range: Range<usize>,
    pub source: SourceBacked<String>,
    pub target_kind: EmbedTarget,
    pub media: Option<crate::MediaType>,
}

pub type EmbedRecordView<'a> = crate::SemanticRecordView<'a, EmbedRecord>;

impl<'a> EmbedRecordView<'a> {
    pub fn range(self) -> Range<usize> {
        shifted_range(&self.record.range, self.offset)
    }

    pub fn media(self) -> Option<&'a crate::MediaType> {
        self.record.media.as_ref()
    }

    pub fn source_value(self) -> &'a str {
        &self.record.source.value
    }
}

impl RelativeSemanticRecord for EmbedRecord {
    fn start(&self) -> usize {
        self.range.start
    }

    fn shift(&mut self, delta: isize) {
        shift_range(&mut self.range, delta);
        shift_range(&mut self.selection_range, delta);
        shift_source_backed(&mut self.source, delta);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventLinkRange {
    pub event_start: usize,
    pub links: Range<usize>,
}

#[derive(Debug, Clone)]
pub struct DocumentOutput {
    root: Arc<SemanticRoot>,
}

#[derive(Debug, Clone, Copy)]
pub struct ExportedSemanticSummary<'a> {
    output: &'a DocumentOutput,
}

mod delta;
pub use delta::{
    ExportedSemanticChangeKinds, ExportedSemanticDelta, SemanticRecordAddress,
    SemanticRecordChange, SemanticRecordEntry,
};

impl PartialEq for ExportedSemanticSummary<'_> {
    fn eq(&self, other: &Self) -> bool {
        document_title_fact(self.output.metadata()) == document_title_fact(other.output.metadata())
            && self.output.document_category() == other.output.document_category()
            && self.output.anchors().absolute_eq(other.output.anchors())
            && self.output.links().absolute_eq(other.output.links())
            && self
                .output
                .tasks()
                .tasks
                .absolute_eq(&other.output.tasks().tasks)
            && self
                .output
                .events()
                .events
                .absolute_eq(&other.output.events().events)
    }
}

impl Eq for ExportedSemanticSummary<'_> {}

#[derive(Debug, Clone)]
pub struct SemanticRoot {
    document_category: OnceLock<crate::Category>,
    anchor_index: Arc<OnceLock<HashMap<String, Vec<(usize, usize)>>>>,
    tree: Arc<SemanticTree>,
    document_declaration_end: usize,
    heading_nodes: Arc<[usize]>,
    pub(crate) headings: Arc<HeadingOutput>,
    pub(crate) metadata: Arc<MetadataOutput>,
    pub(crate) definitions: crate::DefinitionOutput,
    pub(crate) citations: CitationOutput,
    pub(crate) inline_styles: InlineStyleOutput,
    pub(crate) lists: ListOutput,
    pub(crate) math: MathOutput,
    pub(crate) quotes: QuoteOutput,
    pub(crate) tasks: TaskOutput,
    pub(crate) events: EventOutput,
    pub(crate) tables: TableOutput,
    pub(crate) anchors: SemanticRecords<AnchorRecord>,
    pub(crate) links: SemanticRecords<LinkRecord>,
    first_link_start: Option<usize>,
    pub(crate) embeds: SemanticRecords<EmbedRecord>,
    pub(crate) diagnostics: SemanticDiagnostics,
}

#[derive(Debug, Clone)]
pub struct SemanticTree {
    syntax: Arc<plumb_syntax::GreenDocument>,
    nodes: Vec<SemanticNode>,
    cache_hits: usize,
    semantic_equal_hits: usize,
    document_reducers_reused: bool,
}

impl SemanticTree {
    pub(crate) fn definition_nodes(
        &self,
    ) -> impl Iterator<Item = (usize, crate::definitions::RootRole, usize)> + '_ {
        self.nodes.iter().enumerate().map(|(index, node)| {
            (
                index,
                crate::definitions::root_role(&node.syntax),
                node.output.definitions.groups.len(),
            )
        })
    }

    pub(crate) fn definition_group_segment(
        &self,
        node: usize,
        group: usize,
    ) -> (isize, &crate::DefinitionList) {
        let node = &self.nodes[node];
        (
            node.offset as isize,
            node.output.definitions.groups.owned(group),
        )
    }

    pub(crate) fn node_offset(&self, node_index: usize) -> usize {
        self.nodes[node_index].offset
    }

    pub(crate) fn record_node(&self, node_index: usize) -> (isize, &SemanticNodeOutput) {
        let node = &self.nodes[node_index];
        (node.offset as isize, &node.output)
    }

    pub(crate) fn list_group_segment(
        &self,
        node_index: usize,
        group_index: usize,
    ) -> (isize, &crate::ListGroup) {
        let node = &self.nodes[node_index];
        (
            node.offset as isize,
            node.output
                .lists
                .groups
                .owned_group(group_index)
                .expect("a reduced list segment references local owned storage"),
        )
    }
}

#[derive(Debug, Clone)]
struct SemanticNode {
    syntax: Arc<plumb_syntax::GreenShard>,
    offset: usize,
    output: Arc<SemanticNodeOutput>,
}

/// Immutable local facts with a current-revision range projection.
/// Cloning this handle never clones or extracts individual records.
#[derive(Debug, Clone)]
pub struct SemanticNodeSnapshot {
    id: plumb_syntax::GreenShardId,
    offset: usize,
    output: Arc<SemanticNodeOutput>,
}

impl SemanticNodeSnapshot {
    pub fn id(&self) -> plumb_syntax::GreenShardId {
        self.id
    }
    pub fn offset(&self) -> usize {
        self.offset
    }
    pub fn same_facts(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.output, &other.output)
    }
    pub fn event_count(&self) -> usize {
        self.output.events.events.len()
    }
    pub fn events(&self) -> impl Iterator<Item = crate::EventRecord> + '_ {
        self.output.events.events.iter().map(|mut event| {
            event.shift(self.offset as isize);
            event
        })
    }
}

impl DocumentOutput {
    pub fn semantic_nodes(&self) -> impl ExactSizeIterator<Item = SemanticNodeSnapshot> + '_ {
        self.root
            .tree
            .nodes
            .iter()
            .map(|node| SemanticNodeSnapshot {
                id: node.syntax.id(),
                offset: node.offset,
                output: Arc::clone(&node.output),
            })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SemanticNodeOutput {
    tags: crate::tags::TagOutput,
    headings: HeadingOutput,
    definitions: crate::DefinitionOutput,
    citations: CitationOutput,
    inline_styles: InlineStyleOutput,
    math: MathOutput,
    quotes: QuoteOutput,
    tasks: TaskOutput,
    events: EventOutput,
    lists: ListOutput,
    tables: TableOutput,
    records: RecordOutput,
    root_diagnostics: SemanticDiagnostics,
}

#[derive(Default)]
struct RecordProjectionIndex {
    spans: Vec<Range<usize>>,
    len: usize,
}

#[derive(Default)]
struct DiagnosticProjectionIndex {
    spans: Vec<Range<usize>>,
    len: usize,
}

#[derive(Default)]
struct RootProjectionIndex {
    citations: RecordProjectionIndex,
    inline_styles: RecordProjectionIndex,
    math: RecordProjectionIndex,
    quotes: RecordProjectionIndex,
    tasks: RecordProjectionIndex,
    events: RecordProjectionIndex,
    tables: RecordProjectionIndex,
    anchors: RecordProjectionIndex,
    links: RecordProjectionIndex,
    embeds: RecordProjectionIndex,
    citation_diagnostics: DiagnosticProjectionIndex,
    math_diagnostics: DiagnosticProjectionIndex,
    task_diagnostics: DiagnosticProjectionIndex,
    event_diagnostics: DiagnosticProjectionIndex,
    table_diagnostics: DiagnosticProjectionIndex,
    root_diagnostics: DiagnosticProjectionIndex,
}

impl Default for SemanticRoot {
    fn default() -> Self {
        Self {
            document_category: OnceLock::new(),
            anchor_index: Arc::new(OnceLock::new()),
            tree: Arc::new(SemanticTree::empty()),
            document_declaration_end: 0,
            heading_nodes: Arc::from([]),
            headings: Arc::new(HeadingOutput::default()),
            metadata: Arc::new(MetadataOutput::default()),
            definitions: crate::DefinitionOutput::default(),
            citations: CitationOutput::default(),
            inline_styles: InlineStyleOutput::default(),
            lists: ListOutput::default(),
            math: MathOutput::default(),
            quotes: QuoteOutput::default(),
            tasks: TaskOutput::default(),
            events: EventOutput::default(),
            tables: TableOutput::default(),
            anchors: SemanticRecords::default(),
            links: SemanticRecords::default(),
            first_link_start: None,
            embeds: SemanticRecords::default(),
            diagnostics: SemanticDiagnostics::default(),
        }
    }
}

impl SemanticTree {
    fn empty() -> Self {
        Self {
            syntax: Arc::new(plumb_syntax::GreenDocument::parse(String::new())),
            nodes: Vec::new(),
            cache_hits: 0,
            semantic_equal_hits: 0,
            document_reducers_reused: false,
        }
    }
}

impl PartialEq for DocumentOutput {
    fn eq(&self, other: &Self) -> bool {
        self.headings() == other.headings()
            && self.metadata() == other.metadata()
            && self.definitions() == other.definitions()
            && self.citations() == other.citations()
            && self.inline_styles() == other.inline_styles()
            && self.lists() == other.lists()
            && self.math() == other.math()
            && self.quotes() == other.quotes()
            && self.tasks() == other.tasks()
            && self.events() == other.events()
            && self.tables() == other.tables()
            && self.anchors() == other.anchors()
            && self.links() == other.links()
            && self.tagged_owners() == other.tagged_owners()
            && self.embeds() == other.embeds()
            && self.diagnostics() == other.diagnostics()
    }
}

impl Eq for DocumentOutput {}

impl Default for DocumentOutput {
    fn default() -> Self {
        Self {
            root: Arc::new(SemanticRoot::default()),
        }
    }
}

impl std::ops::Deref for DocumentOutput {
    type Target = SemanticRoot;

    fn deref(&self) -> &Self::Target {
        &self.root
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct RecordOutput {
    anchors: SemanticRecords<AnchorRecord>,
    links: SemanticRecords<LinkRecord>,
    embeds: SemanticRecords<EmbedRecord>,
    diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentChange {
    pub old_range: Range<usize>,
    pub new_range: Range<usize>,
}

impl DocumentOutput {
    /// Root category from this immutable revision, reduced at most once.
    pub fn document_category(&self) -> crate::Category {
        self.root
            .document_category
            .get_or_init(|| crate::Category::from_green_document(self.syntax()))
            .clone()
    }

    /// Distinct valid categories declared by the document and every item.
    pub fn event_category_values(&self) -> Vec<String> {
        fn collect(
            blocks: &[plumb_syntax::Block],
            values: &mut std::collections::BTreeSet<String>,
        ) {
            for block in blocks {
                if let plumb_syntax::Block::Parsed(block) = block {
                    if block
                        .mark
                        .as_ref()
                        .is_some_and(|mark| matches!(mark.marker.as_str(), "-" | "." | "#"))
                    {
                        let category = crate::Category::from_blocks(&block.children);
                        if !category.invalid {
                            values.extend(category.values);
                        }
                    }
                    collect(&block.children, values);
                }
            }
        }
        let mut values = std::collections::BTreeSet::new();
        let category = self.document_category();
        if !category.invalid {
            values.extend(category.values);
        }
        for shard in self.syntax().shards() {
            collect(
                &shard.shard().semantic_regions().syntax().blocks,
                &mut values,
            );
        }
        values.into_iter().collect()
    }

    pub fn syntax(&self) -> &plumb_syntax::GreenDocument {
        &self.root.tree.syntax
    }

    pub fn exported_semantic_summary(&self) -> ExportedSemanticSummary<'_> {
        ExportedSemanticSummary { output: self }
    }

    pub fn headings(&self) -> &HeadingOutput {
        &self.root.headings
    }

    /// Explicit owners only. Aggregation never changes their tag sets.
    pub fn tagged_owners(&self) -> Vec<crate::TaggedOwner> {
        let mut owners = Vec::new();
        if !self.metadata().tags.values.is_empty() {
            owners.push(crate::TaggedOwner {
                owner: crate::TagOwner::Document,
                range: 0..self.syntax().source().len(),
                selection_range: self.metadata().tags.declarations[0].clone(),
                title: self.metadata().document_title().unwrap_or_default(),
                id: None,
                tags: self.metadata().tags.clone(),
            });
        }
        for node in &self.root.tree.nodes {
            owners.extend(node.output.tags.owners.iter().cloned().map(|mut owner| {
                owner.shift(node.offset as isize);
                owner
            }));
        }
        owners
    }

    pub fn metadata(&self) -> &MetadataOutput {
        &self.root.metadata
    }

    pub fn definitions(&self) -> &crate::DefinitionOutput {
        &self.root.definitions
    }

    pub fn citations(&self) -> &CitationOutput {
        &self.root.citations
    }

    pub fn inline_styles(&self) -> &InlineStyleOutput {
        &self.root.inline_styles
    }

    pub fn lists(&self) -> &ListOutput {
        &self.root.lists
    }

    pub fn math(&self) -> &MathOutput {
        &self.root.math
    }

    pub fn quotes(&self) -> &QuoteOutput {
        &self.root.quotes
    }

    pub fn tasks(&self) -> &TaskOutput {
        &self.root.tasks
    }

    pub fn events(&self) -> &EventOutput {
        &self.root.events
    }

    pub fn tables(&self) -> &TableOutput {
        &self.root.tables
    }

    pub fn anchors(&self) -> &SemanticRecords<AnchorRecord> {
        &self.root.anchors
    }

    pub fn anchors_named(&self, id: &str) -> Vec<AnchorRecord> {
        let index = self.root.anchor_index.get_or_init(|| {
            let mut index = HashMap::<String, Vec<(usize, usize)>>::new();
            for (node_index, node) in self.root.tree.nodes.iter().enumerate() {
                for (local_index, anchor) in node.output.records.anchors.views().enumerate() {
                    index
                        .entry(anchor.id_value().to_owned())
                        .or_default()
                        .push((node_index, local_index));
                }
            }
            index
        });
        index
            .get(id)
            .into_iter()
            .flatten()
            .map(|&(node_index, local_index)| {
                let (offset, node) = self.root.tree.record_node(node_index);
                let mut anchor = node
                    .records
                    .anchors
                    .get(local_index)
                    .expect("indexed local anchor exists");
                anchor.shift(offset);
                anchor
            })
            .collect()
    }

    pub fn links(&self) -> &SemanticRecords<LinkRecord> {
        &self.root.links
    }

    pub fn event_link_ranges(&self) -> Vec<EventLinkRange> {
        build_event_link_ranges(&self.root.events.events, &self.root.links)
    }

    pub fn embeds(&self) -> &SemanticRecords<EmbedRecord> {
        &self.root.embeds
    }

    pub fn diagnostics(&self) -> &SemanticDiagnostics {
        &self.root.diagnostics
    }

    pub fn semantic_node_count(&self) -> usize {
        self.root.tree.nodes.len()
    }

    pub fn reused_semantic_node_count(&self) -> usize {
        self.root.tree.cache_hits
    }

    pub fn semantic_equal_node_count(&self) -> usize {
        self.root.tree.semantic_equal_hits
    }

    pub fn reused_document_reducers(&self) -> bool {
        self.root.tree.document_reducers_reused
    }

    pub fn link_at_node_start(&self, start: usize) -> Option<LinkRecordView<'_>> {
        self.links.view_at_start(start)
    }

    pub fn embed_at_node_start(&self, start: usize) -> Option<EmbedRecordView<'_>> {
        self.embeds.view_at_start(start)
    }

    pub fn links_contained_by_event(&self, event_start: usize) -> Option<Vec<LinkRecord>> {
        let node_index = self
            .root
            .tree
            .nodes
            .partition_point(|node| node.offset <= event_start)
            .checked_sub(1)?;
        let node = &self.root.tree.nodes[node_index];
        let local_start = event_start.checked_sub(node.offset)?;
        let event = node
            .output
            .events
            .events
            .iter()
            .find(|event| event.range.start == local_start)?;
        self.links_contained_by_range(
            &(event.range.start + node.offset..event.range.end + node.offset),
        )
    }

    pub fn links_contained_by_range(&self, event: &Range<usize>) -> Option<Vec<LinkRecord>> {
        let node_index = self
            .root
            .tree
            .nodes
            .partition_point(|node| node.offset <= event.start)
            .checked_sub(1)?;
        let node = &self.root.tree.nodes[node_index];
        let local = event.start.checked_sub(node.offset)?..event.end.checked_sub(node.offset)?;
        if local.end > node.syntax.parsed().source.len() {
            return None;
        }
        if self
            .root
            .first_link_start
            .is_none_or(|first| event.end <= first)
        {
            return Some(Vec::new());
        }
        Some(
            node.output
                .records
                .links
                .iter()
                .filter(|link| local.start <= link.range.start && link.range.end <= local.end)
                .map(|mut link| {
                    link.shift(node.offset as isize);
                    link
                })
                .collect(),
        )
    }

    pub fn links_contained_by_record(&self, event: &crate::EventRecord) -> Vec<LinkRecord> {
        if self
            .root
            .first_link_start
            .is_none_or(|first| event.range.end <= first)
        {
            return Vec::new();
        }
        self.links_contained_by_range(&event.range)
            .unwrap_or_default()
    }
}

fn document_title_fact(metadata: &MetadataOutput) -> Option<(String, Range<usize>)> {
    metadata
        .metadata
        .as_ref()?
        .entries
        .iter()
        .find(|entry| entry.key == "title")
        .and_then(|entry| match &entry.value {
            MetadataValue::Scalar { content, .. } if !content.plain_text().is_empty() => {
                Some((content.plain_text(), content.range.clone()))
            }
            _ => None,
        })
}

pub fn analyze_document(valid: ValidDocument<'_>) -> DocumentOutput {
    let syntax = Arc::new(plumb_syntax::GreenDocument::parse(
        valid.source().to_string(),
    ));
    analyze_semantic_tree(syntax, None, None)
        .expect("a valid document produces a valid semantic tree")
}

pub fn analyze_green_document(
    valid: ValidGreenDocument<'_>,
    syntax: Arc<plumb_syntax::GreenDocument>,
) -> Option<DocumentOutput> {
    std::ptr::eq(valid.syntax(), syntax.as_ref())
        .then(|| analyze_semantic_tree(syntax, None, None))?
}

pub fn analyze_document_incremental(
    valid: ValidDocument<'_>,
    previous: &DocumentOutput,
    change: &DocumentChange,
) -> DocumentOutput {
    let revision = previous.root.tree.syntax.reparse_from_change(
        valid.source().to_string(),
        plumb_syntax::SourceChange {
            old_range: change.old_range.clone(),
            new_range: change.new_range.clone(),
        },
    );
    let tree_change = DocumentChange {
        old_range: revision.old_reparsed_range,
        new_range: revision.reparsed_range,
    };
    let syntax = Arc::new(revision.document);
    analyze_semantic_tree(syntax, Some(previous), Some(&tree_change))
        .expect("a valid document produces a valid semantic tree")
}

pub fn analyze_green_document_incremental(
    valid: ValidGreenDocument<'_>,
    syntax: Arc<plumb_syntax::GreenDocument>,
    previous: &DocumentOutput,
    change: &DocumentChange,
) -> Option<DocumentOutput> {
    std::ptr::eq(valid.syntax(), syntax.as_ref())
        .then(|| analyze_semantic_tree(syntax, Some(previous), Some(change)))?
}

/// Analyze only validated regions of the current recovered revision.
/// This output does not grant permission to export or mutate invalid source.
pub fn analyze_green_regions(
    syntax: Arc<plumb_syntax::GreenDocument>,
    previous: Option<(&DocumentOutput, &DocumentChange)>,
) -> DocumentOutput {
    analyze_semantic_tree(
        syntax,
        previous.map(|(output, _)| output),
        previous.map(|(_, change)| change),
    )
    .expect("every recovered revision has a validated region forest")
}

fn analyze_semantic_tree(
    syntax: Arc<plumb_syntax::GreenDocument>,
    previous: Option<&DocumentOutput>,
    change: Option<&DocumentChange>,
) -> Option<DocumentOutput> {
    analyze_semantic_tree_observed(syntax, previous, change, &mut ())
}

#[cfg(feature = "profile-semantic-stages")]
pub mod profiling;

trait SemanticStageObserver {
    fn metadata_complete(&mut self) {}
    fn local_complete(&mut self) {}
}

impl SemanticStageObserver for () {}

fn analyze_semantic_tree_observed(
    syntax: Arc<plumb_syntax::GreenDocument>,
    previous: Option<&DocumentOutput>,
    change: Option<&DocumentChange>,
    observer: &mut impl SemanticStageObserver,
) -> Option<DocumentOutput> {
    let reusable_metadata =
        previous.filter(|previous| can_reuse_metadata(previous, &syntax, change));
    let metadata = reusable_metadata
        .map(|previous| Arc::clone(&previous.root.metadata))
        .unwrap_or_else(|| Arc::new(crate::metadata::analyze_green_metadata_regions(&syntax)));
    let has_document_task = metadata.invalid_properties.is_empty()
        && metadata.facets.iter().any(|facet| facet.name == "task");
    let had_document_task =
        previous.is_some_and(|previous| previous.tasks().document_task().is_some());
    let document_declaration_end = reusable_metadata.map_or_else(
        || document_declaration_end(&syntax),
        |previous| previous.root.document_declaration_end,
    );
    let reusable = previous.filter(|previous| {
        has_document_task == had_document_task
            && (Arc::ptr_eq(&previous.root.metadata, &metadata)
                || crate::events::same_document_context(previous.metadata(), &metadata))
    });
    observer.metadata_complete();
    let reusable_nodes = reusable_node_indices(previous, &syntax, change);
    let previous_nodes = previous.map(|previous| previous.root.tree.nodes.as_slice());
    let same_node_count = previous_nodes.is_some_and(|nodes| nodes.len() == reusable_nodes.len());
    let mut records_rebindable = same_node_count;
    let mut diagnostics_rebindable = same_node_count;
    let mut root_diagnostics_rebindable = same_node_count;
    let mut anchor_ids_rebindable = same_node_count
        && previous.is_some_and(|previous| {
            !previous
                .diagnostics()
                .iter()
                .any(|diagnostic| diagnostic.code == "anchor.duplicate-id")
        });
    let mut lists_rebindable = same_node_count;
    let mut definitions_rebindable = same_node_count;
    let mut heading_topology_rebindable = same_node_count;
    let mut cache_hits = 0;
    let mut semantic_equal_hits = 0;
    let mut all_local_summaries_equal = same_node_count
        && previous.is_some_and(|previous| {
            Arc::ptr_eq(&previous.root.metadata, &metadata)
                || previous.metadata() == metadata.as_ref()
        });
    let mut all_node_geometry_equal = same_node_count
        && previous.is_some_and(|previous| {
            previous.root.document_declaration_end == document_declaration_end
                && previous.root.tree.syntax.source().len() == syntax.source().len()
        });
    let nodes = syntax
        .shards()
        .enumerate()
        .map(|(node_index, view)| {
            let node_syntax = Arc::clone(view.shard());
            let mut output = reusable_nodes[node_index]
                .filter(|_| reusable.is_some())
                .map(|previous_index| {
                    Arc::clone(
                        &reusable
                            .expect("reusable node index requires a previous tree")
                            .root
                            .tree
                            .nodes[previous_index]
                            .output,
                    )
                })
                .map(|output| {
                    cache_hits += 1;
                    output
                })
                .unwrap_or_else(|| {
                    let local = node_syntax.semantic_regions();
                    let barriers = declaration_barriers(&node_syntax);
                    let local_headings = analyze_headings(local);
                    let tables = analyze_tables(local);
                    let root_category = crate::Category::from_blocks(&local.syntax().blocks);
                    let (mut records, tasks, events) = local.without_owners(&barriers, |local| {
                        (
                            collect_document_records(
                                local.source(),
                                local.syntax(),
                                &local_headings,
                                &root_category,
                            ),
                            crate::tasks::analyze_list_tasks(local, usize::from(has_document_task)),
                            analyze_events(local, &metadata),
                        )
                    });
                    let tags = local.without_owners(&barriers, crate::tags::analyze_blocks);
                    let record_diagnostics = std::mem::take(&mut records.diagnostics);
                    let mut association_diagnostics = association_arity_diagnostics(local.syntax());
                    association_diagnostics.extend(crate::category::owner_diagnostics(local));
                    association_diagnostics.extend(tags.diagnostics.clone());
                    let root_diagnostics = local_root_diagnostics(
                        &record_diagnostics,
                        &association_diagnostics,
                        &tables.diagnostics,
                    );
                    Arc::new(SemanticNodeOutput {
                        tags,
                        headings: local_headings.clone(),
                        definitions: reusable_nodes[node_index]
                            .map(|index| {
                                previous
                                    .expect("reused syntax has previous output")
                                    .root
                                    .tree
                                    .nodes[index]
                                    .output
                                    .definitions
                                    .clone()
                            })
                            .unwrap_or_else(|| crate::analyze_definitions(local)),
                        citations: analyze_citations(local),
                        inline_styles: analyze_inline_styles(local),
                        math: analyze_math(local),
                        quotes: analyze_quotes(local),
                        tasks,
                        events,
                        lists: analyze_lists(local),
                        tables,
                        records,
                        root_diagnostics,
                    })
                });
            if let Some(previous_node) = previous_nodes.and_then(|nodes| nodes.get(node_index)) {
                let exact_reuse =
                    reusable.is_some() && reusable_nodes[node_index] == Some(node_index);
                let same_root_role = exact_reuse
                    || root_list_role(&previous_node.syntax) == root_list_role(&node_syntax);
                let same_definition_role = exact_reuse
                    || crate::definitions::root_role(&previous_node.syntax)
                        == crate::definitions::root_role(&node_syntax);
                definitions_rebindable &= same_definition_role
                    && previous_node.output.definitions.groups.len()
                        == output.definitions.groups.len();
                let semantic_equal =
                    exact_reuse || previous_node.output.as_ref() == output.as_ref();
                if !exact_reuse && semantic_equal && same_root_role {
                    output = Arc::clone(&previous_node.output);
                    semantic_equal_hits += 1;
                }
                let semantic_reuse = Arc::ptr_eq(&previous_node.output, &output);
                all_local_summaries_equal &=
                    semantic_reuse && same_root_role && same_definition_role;
                all_node_geometry_equal &= previous_node.offset == view.offset()
                    && (exact_reuse
                        || previous_node.syntax.parsed().source.len()
                            == node_syntax.parsed().source.len());
                records_rebindable &=
                    semantic_reuse || same_record_counts(&previous_node.output, &output);
                diagnostics_rebindable &=
                    semantic_reuse || same_diagnostic_counts(&previous_node.output, &output);
                root_diagnostics_rebindable &= semantic_reuse
                    || previous_node.output.root_diagnostics.len() == output.root_diagnostics.len();
                anchor_ids_rebindable &= semantic_reuse
                    || previous_node
                        .output
                        .records
                        .anchors
                        .iter()
                        .map(|anchor| anchor.id.value)
                        .eq(output.records.anchors.iter().map(|anchor| anchor.id.value));
                lists_rebindable &= semantic_reuse
                    || (list_topology_eq(&previous_node.output.lists, &output.lists)
                        && same_root_role);
                heading_topology_rebindable &= semantic_reuse
                    || heading_topology_eq(&previous_node.output.headings, &output.headings);
            } else {
                records_rebindable = false;
                diagnostics_rebindable = false;
                root_diagnostics_rebindable = false;
                anchor_ids_rebindable = false;
                lists_rebindable = false;
                definitions_rebindable = false;
                heading_topology_rebindable = false;
                all_local_summaries_equal = false;
                all_node_geometry_equal = false;
            }
            SemanticNode {
                syntax: node_syntax,
                offset: view.offset(),
                output,
            }
        })
        .collect::<Vec<_>>();
    observer.local_complete();
    let tree = Arc::new(SemanticTree {
        syntax,
        nodes,
        cache_hits,
        semantic_equal_hits,
        document_reducers_reused: all_local_summaries_equal
            && all_node_geometry_equal
            && !has_document_task
            && !had_document_task,
    });
    if tree.document_reducers_reused {
        return rebind_unchanged_document(
            previous.expect("reused reducers require a previous document"),
            tree,
            metadata,
            document_declaration_end,
        );
    }
    let heading_nodes = previous
        .filter(|_| heading_topology_rebindable)
        .map(|previous| Arc::clone(&previous.root.heading_nodes))
        .unwrap_or_else(|| {
            tree.nodes
                .iter()
                .enumerate()
                .filter_map(|(index, node)| {
                    (!node.output.headings.headings.is_empty()).then_some(index)
                })
                .collect::<Vec<_>>()
                .into()
        });
    let headings = Arc::new(reduce_heading_outputs(
        heading_nodes.iter().map(|index| {
            (
                tree.nodes[*index].offset,
                &tree.nodes[*index].output.headings,
            )
        }),
        tree.syntax.source().len(),
    ));
    let record_projection_source = previous.filter(|_| records_rebindable);
    let diagnostic_projection_source = previous.filter(|_| diagnostics_rebindable);
    let root_diagnostic_projection_source = previous.filter(|previous| {
        root_diagnostics_rebindable && previous.root.diagnostics.is_tree_rebindable()
    });
    let mut projections = if records_rebindable
        && !has_document_task
        && !had_document_task
        && diagnostics_rebindable
        && root_diagnostic_projection_source.is_some()
    {
        RootProjectionIndex::default()
    } else {
        RootProjectionIndex::build(&tree.nodes)
    };

    let citations = CitationOutput {
        citations: projected_records(
            &tree,
            record_projection_source.map(|previous| &previous.root.citations.citations),
            std::mem::take(&mut projections.citations),
            |output| &output.citations.citations,
        ),
        diagnostics: projected_diagnostics(
            &tree,
            diagnostic_projection_source.map(|previous| &previous.root.citations.diagnostics),
            std::mem::take(&mut projections.citation_diagnostics),
            |output| &output.citations.diagnostics,
        ),
    };
    let inline_styles = InlineStyleOutput {
        styles: projected_records(
            &tree,
            record_projection_source.map(|previous| &previous.root.inline_styles.styles),
            std::mem::take(&mut projections.inline_styles),
            |output| &output.inline_styles.styles,
        ),
    };
    let math = MathOutput {
        records: projected_records(
            &tree,
            record_projection_source.map(|previous| &previous.root.math.records),
            std::mem::take(&mut projections.math),
            |output| &output.math.records,
        ),
        diagnostics: projected_diagnostics(
            &tree,
            diagnostic_projection_source.map(|previous| &previous.root.math.diagnostics),
            std::mem::take(&mut projections.math_diagnostics),
            |output| &output.math.diagnostics,
        ),
    };
    let quotes = QuoteOutput {
        quotes: projected_records(
            &tree,
            record_projection_source.map(|previous| &previous.root.quotes.quotes),
            std::mem::take(&mut projections.quotes),
            |output| &output.quotes.quotes,
        ),
    };
    let mut tasks = TaskOutput {
        tasks: projected_records(
            &tree,
            record_projection_source
                .filter(|_| !had_document_task)
                .map(|previous| &previous.root.tasks.tasks),
            std::mem::take(&mut projections.tasks),
            |output| &output.tasks.tasks,
        ),
        diagnostics: projected_diagnostics(
            &tree,
            diagnostic_projection_source
                .filter(|_| !had_document_task)
                .map(|previous| &previous.root.tasks.diagnostics),
            std::mem::take(&mut projections.task_diagnostics),
            |output| &output.tasks.diagnostics,
        ),
    };
    crate::tasks::prepend_document_task(
        crate::tasks::green_document_task_record_regions(&tree.syntax, &metadata),
        &mut tasks,
    );
    let events = EventOutput {
        events: projected_records(
            &tree,
            record_projection_source.map(|previous| &previous.root.events.events),
            std::mem::take(&mut projections.events),
            |output| &output.events.events,
        ),
        diagnostics: projected_diagnostics(
            &tree,
            diagnostic_projection_source.map(|previous| &previous.root.events.diagnostics),
            std::mem::take(&mut projections.event_diagnostics),
            |output| &output.events.diagnostics,
        ),
    };
    let tables = TableOutput {
        tables: projected_records(
            &tree,
            record_projection_source.map(|previous| &previous.root.tables.tables),
            std::mem::take(&mut projections.tables),
            |output| &output.tables.tables,
        ),
        diagnostics: projected_diagnostics(
            &tree,
            diagnostic_projection_source.map(|previous| &previous.root.tables.diagnostics),
            std::mem::take(&mut projections.table_diagnostics),
            |output| &output.tables.diagnostics,
        ),
    };
    let anchors = projected_records(
        &tree,
        record_projection_source.map(|previous| &previous.root.anchors),
        std::mem::take(&mut projections.anchors),
        |output| &output.records.anchors,
    );
    let links = projected_records(
        &tree,
        record_projection_source.map(|previous| &previous.root.links),
        std::mem::take(&mut projections.links),
        |output| &output.records.links,
    );
    let embeds = projected_records(
        &tree,
        record_projection_source.map(|previous| &previous.root.embeds),
        std::mem::take(&mut projections.embeds),
        |output| &output.records.embeds,
    );
    let first_link_start = links.first().map(|link| link.range.start);
    let local_root_diagnostics = projected_diagnostics(
        &tree,
        root_diagnostic_projection_source.map(|previous| &previous.root.diagnostics),
        std::mem::take(&mut projections.root_diagnostics),
        |output| &output.root_diagnostics,
    );
    let mut duplicate_anchor_diagnostics = Vec::new();
    if !anchor_ids_rebindable {
        let absolute_anchors = anchors.iter().collect::<Vec<_>>();
        append_duplicate_anchor_diagnostics(&absolute_anchors, &mut duplicate_anchor_diagnostics);
    }
    let lists = previous
        .filter(|_| lists_rebindable)
        .and_then(|previous| rebind_lists(previous.lists(), &tree))
        .unwrap_or_else(|| reduce_lists(&tree));
    let definitions = crate::DefinitionOutput {
        groups: if definitions_rebindable {
            previous
                .expect("rebind requires previous output")
                .definitions()
                .groups
                .rebind(Arc::clone(&tree))
        } else {
            crate::DefinitionGroups::reduce(Arc::clone(&tree))
        },
    };
    let diagnostics = if duplicate_anchor_diagnostics.is_empty() {
        local_root_diagnostics
    } else {
        let mut diagnostics = local_root_diagnostics.to_vec();
        diagnostics.append(&mut duplicate_anchor_diagnostics);
        diagnostics.sort_by_key(|diagnostic| {
            (
                diagnostic.range.start,
                diagnostic.range.end,
                diagnostic.code,
            )
        });
        SemanticDiagnostics::from_owned(diagnostics)
    };

    Some(DocumentOutput {
        root: Arc::new(SemanticRoot {
            document_category: OnceLock::new(),
            anchor_index: previous
                .filter(|_| anchor_ids_rebindable)
                .map(|previous| Arc::clone(&previous.root.anchor_index))
                .unwrap_or_default(),
            tree,
            document_declaration_end,
            heading_nodes,
            headings,
            metadata,
            definitions,
            citations,
            inline_styles,
            lists,
            math,
            quotes,
            tasks,
            events,
            tables,
            anchors,
            links,
            first_link_start,
            embeds,
            diagnostics,
        }),
    })
}

fn rebind_unchanged_document(
    previous: &DocumentOutput,
    tree: Arc<SemanticTree>,
    metadata: Arc<MetadataOutput>,
    document_declaration_end: usize,
) -> Option<DocumentOutput> {
    let citations = CitationOutput {
        citations: previous
            .root
            .citations
            .citations
            .rebind_tree(Arc::clone(&tree))?,
        diagnostics: previous
            .root
            .citations
            .diagnostics
            .rebind_tree(Arc::clone(&tree))?,
    };
    let inline_styles = InlineStyleOutput {
        styles: previous
            .root
            .inline_styles
            .styles
            .rebind_tree(Arc::clone(&tree))?,
    };
    let math = MathOutput {
        records: previous.root.math.records.rebind_tree(Arc::clone(&tree))?,
        diagnostics: previous
            .root
            .math
            .diagnostics
            .rebind_tree(Arc::clone(&tree))?,
    };
    let quotes = QuoteOutput {
        quotes: previous.root.quotes.quotes.rebind_tree(Arc::clone(&tree))?,
    };
    let tasks = TaskOutput {
        tasks: previous.root.tasks.tasks.rebind_tree(Arc::clone(&tree))?,
        diagnostics: previous
            .root
            .tasks
            .diagnostics
            .rebind_tree(Arc::clone(&tree))?,
    };
    let events = EventOutput {
        events: previous.root.events.events.rebind_tree(Arc::clone(&tree))?,
        diagnostics: previous
            .root
            .events
            .diagnostics
            .rebind_tree(Arc::clone(&tree))?,
    };
    let tables = TableOutput {
        tables: previous.root.tables.tables.rebind_tree(Arc::clone(&tree))?,
        diagnostics: previous
            .root
            .tables
            .diagnostics
            .rebind_tree(Arc::clone(&tree))?,
    };
    let anchors = previous.root.anchors.rebind_tree(Arc::clone(&tree))?;
    let links = previous.root.links.rebind_tree(Arc::clone(&tree))?;
    let embeds = previous.root.embeds.rebind_tree(Arc::clone(&tree))?;
    let lists = previous.root.lists.clone();
    let definitions = crate::DefinitionOutput {
        groups: previous.definitions().groups.rebind(Arc::clone(&tree)),
    };
    let diagnostics = previous
        .root
        .diagnostics
        .rebind_tree(Arc::clone(&tree))
        .unwrap_or_else(|| previous.root.diagnostics.clone());

    Some(DocumentOutput {
        root: Arc::new(SemanticRoot {
            document_category: OnceLock::new(),
            anchor_index: Arc::clone(&previous.root.anchor_index),
            tree,
            document_declaration_end,
            heading_nodes: Arc::clone(&previous.root.heading_nodes),
            headings: Arc::clone(&previous.root.headings),
            metadata,
            definitions,
            citations,
            inline_styles,
            lists,
            math,
            quotes,
            tasks,
            events,
            tables,
            anchors,
            links,
            first_link_start: previous.root.first_link_start,
            embeds,
            diagnostics,
        }),
    })
}

fn reusable_node_indices(
    previous: Option<&DocumentOutput>,
    syntax: &plumb_syntax::GreenDocument,
    change: Option<&DocumentChange>,
) -> Vec<Option<usize>> {
    let node_count = syntax.shards().len();
    let (Some(previous), Some(_)) = (previous, change) else {
        return vec![None; node_count];
    };
    let old = &previous.root.tree.nodes;
    let ids = syntax
        .shards()
        .map(|view| view.shard().id())
        .collect::<Vec<_>>();
    let prefix = old
        .iter()
        .zip(&ids)
        .take_while(|(node, id)| node.syntax.id() == **id)
        .count();
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(ids[prefix..].iter().rev())
        .take_while(|(node, id)| node.syntax.id() == **id)
        .count();
    (0..node_count)
        .map(|index| {
            if index < prefix {
                Some(index)
            } else if index >= node_count - suffix {
                Some(old.len() - (node_count - index))
            } else {
                None
            }
        })
        .collect()
}

fn document_declaration_end(syntax: &plumb_syntax::GreenDocument) -> usize {
    syntax
        .shards()
        .filter(|view| {
            view.shard()
                .parsed()
                .syntax
                .blocks
                .first()
                .is_some_and(crate::is_document_declaration)
        })
        .map(|view| view.range().end)
        .max()
        .unwrap_or(0)
}

fn can_reuse_metadata(
    previous: &DocumentOutput,
    syntax: &plumb_syntax::GreenDocument,
    change: Option<&DocumentChange>,
) -> bool {
    let Some(change) = change else {
        return false;
    };
    if change.old_range.start < previous.root.document_declaration_end {
        return false;
    }
    !changed_green_blocks(syntax, Some(change)).any(crate::is_document_declaration)
}

fn changed_green_blocks<'a>(
    syntax: &'a plumb_syntax::GreenDocument,
    change: Option<&DocumentChange>,
) -> impl Iterator<Item = &'a Block> {
    let range = change
        .map(|change| change.new_range.clone())
        .unwrap_or(0..syntax.source().len());
    syntax
        .shards()
        .filter(move |view| view.range().start < range.end && range.start < view.range().end)
        .filter_map(|view| view.shard().semantic_regions().syntax().blocks.first())
}

impl RecordProjectionIndex {
    fn add(&mut self, node_index: usize, records: usize) {
        if records == 0 {
            return;
        }
        self.len += records;
        match self.spans.last_mut() {
            Some(span) if span.end == node_index => span.end += 1,
            _ => self.spans.push(node_index..node_index + 1),
        }
    }
}

impl DiagnosticProjectionIndex {
    fn add(&mut self, node_index: usize, diagnostics: usize) {
        if diagnostics == 0 {
            return;
        }
        self.len += diagnostics;
        match self.spans.last_mut() {
            Some(span) if span.end == node_index => span.end += 1,
            _ => self.spans.push(node_index..node_index + 1),
        }
    }
}

fn same_record_counts(previous: &SemanticNodeOutput, current: &SemanticNodeOutput) -> bool {
    previous.citations.citations.len() == current.citations.citations.len()
        && previous.inline_styles.styles.len() == current.inline_styles.styles.len()
        && previous.math.records.len() == current.math.records.len()
        && previous.quotes.quotes.len() == current.quotes.quotes.len()
        && previous.tasks.tasks.len() == current.tasks.tasks.len()
        && previous.events.events.len() == current.events.events.len()
        && previous.tables.tables.len() == current.tables.tables.len()
        && previous.records.anchors.len() == current.records.anchors.len()
        && previous.records.links.len() == current.records.links.len()
        && previous.records.embeds.len() == current.records.embeds.len()
}

fn same_diagnostic_counts(previous: &SemanticNodeOutput, current: &SemanticNodeOutput) -> bool {
    previous.citations.diagnostics.len() == current.citations.diagnostics.len()
        && previous.math.diagnostics.len() == current.math.diagnostics.len()
        && previous.tasks.diagnostics.len() == current.tasks.diagnostics.len()
        && previous.events.diagnostics.len() == current.events.diagnostics.len()
        && previous.tables.diagnostics.len() == current.tables.diagnostics.len()
}

impl RootProjectionIndex {
    fn build(nodes: &[SemanticNode]) -> Self {
        let mut output = Self::default();
        for (index, node) in nodes.iter().enumerate() {
            let local = &node.output;
            output.citations.add(index, local.citations.citations.len());
            output
                .inline_styles
                .add(index, local.inline_styles.styles.len());
            output.math.add(index, local.math.records.len());
            output.quotes.add(index, local.quotes.quotes.len());
            output.tasks.add(index, local.tasks.tasks.len());
            output.events.add(index, local.events.events.len());
            output.tables.add(index, local.tables.tables.len());
            output.anchors.add(index, local.records.anchors.len());
            output.links.add(index, local.records.links.len());
            output.embeds.add(index, local.records.embeds.len());
            output
                .citation_diagnostics
                .add(index, local.citations.diagnostics.len());
            output
                .math_diagnostics
                .add(index, local.math.diagnostics.len());
            output
                .task_diagnostics
                .add(index, local.tasks.diagnostics.len());
            output
                .event_diagnostics
                .add(index, local.events.diagnostics.len());
            output
                .table_diagnostics
                .add(index, local.tables.diagnostics.len());
            output
                .root_diagnostics
                .add(index, local.root_diagnostics.len());
        }
        output
    }
}

fn projected_records<T: RelativeSemanticRecord>(
    tree: &Arc<SemanticTree>,
    previous: Option<&SemanticRecords<T>>,
    index: RecordProjectionIndex,
    records: fn(&SemanticNodeOutput) -> &SemanticRecords<T>,
) -> SemanticRecords<T> {
    if let Some(previous) = previous.and_then(|previous| previous.rebind_tree(Arc::clone(tree))) {
        return previous;
    }
    let segments = index
        .spans
        .iter()
        .flat_map(|span| span.clone())
        .map(|node_index| {
            debug_assert!(records(&tree.nodes[node_index].output)
                .owned_arc()
                .is_some());
            RecordSegment { node_index }
        })
        .collect();
    SemanticRecords::from_segments(Arc::clone(tree), segments, records, index.len)
}

fn projected_diagnostics(
    tree: &Arc<SemanticTree>,
    previous: Option<&SemanticDiagnostics>,
    index: DiagnosticProjectionIndex,
    diagnostics: fn(&SemanticNodeOutput) -> &SemanticDiagnostics,
) -> SemanticDiagnostics {
    if let Some(previous) = previous.and_then(|previous| previous.rebind_tree(Arc::clone(tree))) {
        return previous;
    }
    let segments = index
        .spans
        .iter()
        .flat_map(|span| span.clone())
        .map(|node_index| DiagnosticSegment { node_index })
        .collect();
    SemanticDiagnostics::from_segments(Arc::clone(tree), segments, diagnostics, index.len)
}

fn reduce_lists(tree: &Arc<SemanticTree>) -> ListOutput {
    let mut groups = Vec::new();
    let mut pending: Option<ReducedListGroup> = None;
    for (node_index, node) in tree.nodes.iter().enumerate() {
        let local_storage = node.output.lists.groups.owned_groups();
        match root_list_role(&node.syntax) {
            RootListRole::Transparent => {
                append_local_list_groups(&mut groups, tree, node_index, node, local_storage, None)
            }
            RootListRole::List(kind) => {
                let root_start = node.offset
                    + node
                        .syntax
                        .semantic_regions()
                        .syntax()
                        .blocks
                        .first()
                        .expect("list role has a root block")
                        .range()
                        .start;
                let storage =
                    local_storage.expect("top-level list item produces local list storage");
                let root_index = storage
                    .iter()
                    .position(|group| group.range.start + node.offset == root_start)
                    .expect("top-level list item produces a root group");
                let root = &storage[root_index];
                let segment = ListGroupSegment {
                    nodes: node_index..node_index + 1,
                    group_index: root_index,
                };
                match &mut pending {
                    Some(current) if current.kind == kind => {
                        current.range.end = root.range.end + node.offset;
                        if let Some(last) = current.segments.last_mut().filter(|last| {
                            last.group_index == root_index && last.nodes.end == node_index
                        }) {
                            last.nodes.end += 1;
                        } else {
                            current.segments.push(segment);
                        }
                    }
                    Some(_) => {
                        groups.push(pending.take().expect("pending group exists"));
                        pending = Some(reduced_list_group(
                            tree, node_index, node, storage, root_index,
                        ));
                    }
                    None => {
                        pending = Some(reduced_list_group(
                            tree, node_index, node, storage, root_index,
                        ))
                    }
                }
                append_local_list_groups(
                    &mut groups,
                    tree,
                    node_index,
                    node,
                    Some(storage),
                    Some(root_index),
                );
            }
            RootListRole::Other => {
                if let Some(group) = pending.take() {
                    groups.push(group);
                }
                append_local_list_groups(&mut groups, tree, node_index, node, local_storage, None);
            }
        }
    }
    if let Some(group) = pending {
        groups.push(group);
    }
    groups.sort_by_key(|group| group.range.start);
    ListOutput {
        groups: ListGroups::from_reduced(groups),
    }
}

fn list_topology_eq(previous: &ListOutput, current: &ListOutput) -> bool {
    previous.groups.len() == current.groups.len()
        && previous
            .groups
            .iter()
            .zip(current.groups.iter())
            .all(|(previous, current)| {
                previous.kind == current.kind && previous.items.len() == current.items.len()
            })
}

fn rebind_lists(previous: &ListOutput, tree: &Arc<SemanticTree>) -> Option<ListOutput> {
    let groups = previous.groups.reduced_groups()?;
    let groups = groups
        .iter()
        .map(|group| {
            let first = group.segments.first()?;
            let last = group.segments.last()?;
            let first_node = first.nodes.start;
            let last_node = last.nodes.end.checked_sub(1)?;
            let (first_offset, first_group) =
                tree.list_group_segment(first_node, first.group_index);
            let (last_offset, last_group) = tree.list_group_segment(last_node, last.group_index);
            Some(ReducedListGroup {
                range: first_group.range.start.checked_add_signed(first_offset)?
                    ..last_group.range.end.checked_add_signed(last_offset)?,
                kind: group.kind,
                tree: Arc::clone(tree),
                segments: group.segments.clone(),
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(ListOutput {
        groups: ListGroups::from_reduced(groups),
    })
}

fn append_local_list_groups(
    output: &mut Vec<ReducedListGroup>,
    tree: &Arc<SemanticTree>,
    node_index: usize,
    node: &SemanticNode,
    storage: Option<&[crate::ListGroup]>,
    excluded: Option<usize>,
) {
    let Some(storage) = storage else {
        return;
    };
    output.extend(
        (0..storage.len())
            .filter(|index| Some(*index) != excluded)
            .map(|index| reduced_list_group(tree, node_index, node, storage, index)),
    );
}

fn reduced_list_group(
    tree: &Arc<SemanticTree>,
    node_index: usize,
    node: &SemanticNode,
    storage: &[crate::ListGroup],
    index: usize,
) -> ReducedListGroup {
    let group = &storage[index];
    ReducedListGroup {
        range: group.range.start + node.offset..group.range.end + node.offset,
        kind: group.kind,
        tree: Arc::clone(tree),
        segments: vec![ListGroupSegment {
            nodes: node_index..node_index + 1,
            group_index: index,
        }],
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RootListRole {
    Transparent,
    List(ListKind),
    Other,
}

fn root_list_role(shard: &plumb_syntax::GreenShard) -> RootListRole {
    let Some(block) = shard.semantic_regions().syntax().blocks.first() else {
        return RootListRole::Transparent;
    };
    if crate::is_document_declaration(block) {
        return RootListRole::Transparent;
    }
    let Block::Parsed(block) = block else {
        return RootListRole::Other;
    };
    if crate::is_section(block) {
        return RootListRole::Other;
    }
    match block.mark.as_ref().map(|mark| mark.marker.as_str()) {
        Some("-") => RootListRole::List(ListKind::Bullet),
        Some(".") => RootListRole::List(ListKind::Ordered),
        _ => RootListRole::Other,
    }
}

fn collect_document_records(
    source: &str,
    document: &Document,
    headings: &HeadingOutput,
    root_category: &crate::Category,
) -> RecordOutput {
    let mut output = RecordOutput::default();
    let mut first_ids: HashMap<String, Range<usize>> = HashMap::new();
    let table_parts = crate::table_part_starts(&document.blocks);
    collect_blocks(
        source,
        &document.blocks,
        headings,
        &table_parts,
        &root_category,
        &mut first_ids,
        &mut output,
    );
    output.diagnostics.sort_by_key(|diagnostic| {
        (
            diagnostic.range.start,
            diagnostic.range.end,
            diagnostic.code,
        )
    });
    output
}

fn local_root_diagnostics(
    record_diagnostics: &[Diagnostic],
    association_diagnostics: &[Diagnostic],
    table_diagnostics: &SemanticDiagnostics,
) -> SemanticDiagnostics {
    let mut diagnostics = association_diagnostics.to_vec();
    diagnostics.extend(
        record_diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code != "anchor.duplicate-id")
            .cloned(),
    );
    diagnostics.extend(table_diagnostics.iter());
    diagnostics.sort_by_key(|diagnostic| {
        (
            diagnostic.range.start,
            diagnostic.range.end,
            diagnostic.code,
        )
    });
    SemanticDiagnostics::from_owned(diagnostics)
}

fn append_duplicate_anchor_diagnostics(
    anchors: &[AnchorRecord],
    diagnostics: &mut Vec<Diagnostic>,
) {
    let mut first_ids: HashMap<String, Range<usize>> = HashMap::new();
    for anchor in anchors {
        if let Some(first) = first_ids.get(&anchor.id.value) {
            diagnostics.push(Diagnostic {
                code: "anchor.duplicate-id",
                severity: DiagnosticSeverity::Warning,
                message: format!("duplicate explicit anchor id '{}'", anchor.id.value),
                range: anchor.id.range.clone(),
                related: vec![first.clone()],
            });
        } else {
            first_ids.insert(anchor.id.value.clone(), anchor.id.range.clone());
        }
    }
}

fn shift_source_backed(value: &mut SourceBacked<String>, delta: isize) {
    shift_range(&mut value.range, delta);
    for boundary in &mut value.decoded_boundaries {
        *boundary = boundary.checked_add_signed(delta).unwrap();
    }
}

fn shift_range(range: &mut Range<usize>, delta: isize) {
    range.start = range.start.checked_add_signed(delta).unwrap();
    range.end = range.end.checked_add_signed(delta).unwrap();
}

fn shifted_range(range: &Range<usize>, delta: isize) -> Range<usize> {
    range.start.checked_add_signed(delta).unwrap()..range.end.checked_add_signed(delta).unwrap()
}

fn build_event_link_ranges(
    events: &crate::EventRecords,
    links: &SemanticRecords<LinkRecord>,
) -> Vec<EventLinkRange> {
    let links = links.iter().collect::<Vec<_>>();
    let event_ranges = events.ranges().collect::<Vec<_>>();
    debug_assert!(event_ranges
        .windows(2)
        .all(|events| events[0].start <= events[1].start));
    debug_assert!(links
        .windows(2)
        .all(|links| links[0].range.start <= links[1].range.start));
    event_ranges
        .into_iter()
        .map(|event| {
            let start = links.partition_point(|link| link.range.start < event.start);
            let end = links.partition_point(|link| link.range.start < event.end);
            debug_assert!(links[start..end]
                .iter()
                .all(|link| link.range.end <= event.end));
            EventLinkRange {
                event_start: event.start,
                links: start..end,
            }
        })
        .collect()
}

fn association_arity_diagnostics(document: &Document) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let mut blocks = document.blocks.iter().collect::<Vec<_>>();
    let mut contents = Vec::new();
    let mut inlines = Vec::new();
    while !blocks.is_empty() || !contents.is_empty() || !inlines.is_empty() {
        if let Some(block) = blocks.pop() {
            match block {
                Block::Parsed(block) => {
                    contents.push(&block.content);
                    blocks.extend(crate::body_children(block));
                }
                Block::Verbatim(_) => {}
            }
            continue;
        }
        if let Some(content) = contents.pop() {
            inlines.extend(content.items.iter().rev());
            continue;
        }
        while let Some(inline) = inlines.pop() {
            match inline {
                Inline::Group {
                    range,
                    mark,
                    content,
                } => {
                    let argument_count = crate::positional_elements(content).len();
                    if mark.as_ref().is_some_and(|mark| mark.marker == "=") && argument_count < 2 {
                        diagnostics.push(Diagnostic {
                            code: "association.invalid-arity",
                            severity: DiagnosticSeverity::Warning,
                            message: "inline '=' association requires a key and value".to_string(),
                            range: range.clone(),
                            related: Vec::new(),
                        });
                    }
                    contents.push(content);
                }
                Inline::Verbatim { .. } => {}
                Inline::Text { .. } | Inline::Space { .. } | Inline::SoftBreak { .. } => {}
            }
        }
    }
    diagnostics.sort_by_key(|diagnostic| diagnostic.range.start);
    diagnostics
}

fn collect_blocks(
    source: &str,
    blocks: &[Block],
    headings: &HeadingOutput,
    table_parts: &std::collections::HashSet<usize>,
    inherited_category: &crate::Category,
    first_ids: &mut HashMap<String, Range<usize>>,
    output: &mut RecordOutput,
) {
    for block in blocks {
        match block {
            Block::Parsed(parsed) => {
                let declared_category = crate::Category::from_blocks(&parsed.children);
                let effective_category = if declared_category.declarations.is_empty() {
                    inherited_category.clone()
                } else {
                    declared_category
                };
                if parsed.mark.is_some() {
                    let kind = if headings.heading_at_node_start(parsed.range.start).is_some() {
                        AnchorKind::Heading
                    } else {
                        AnchorKind::Block
                    };
                    collect_anchor(
                        source,
                        Some(parsed),
                        crate::is_item(parsed, table_parts),
                        &effective_category,
                        &crate::block_declarations(parsed),
                        kind,
                        parsed.range.clone(),
                        crate::inline_selection_range(&parsed.content),
                        first_ids,
                        output,
                    );
                }
                collect_inlines(source, &parsed.content, first_ids, output);
                for child in crate::body_children(parsed) {
                    collect_blocks(
                        source,
                        std::slice::from_ref(child),
                        headings,
                        table_parts,
                        &effective_category,
                        first_ids,
                        output,
                    );
                }
            }
            Block::Verbatim(block) => {
                if block.mark.is_some() {
                    collect_anchor(
                        source,
                        None,
                            false,
                        &crate::Category::default(),
                        &Attributes::default(),
                        AnchorKind::VerbatimBlock,
                        block.range.clone(),
                        block.range.clone(),
                        first_ids,
                        output,
                    );
                }
            }
        }
    }
}

fn collect_inlines(
    source: &str,
    content: &InlineContent,
    first_ids: &mut HashMap<String, Range<usize>>,
    output: &mut RecordOutput,
) {
    for inline in &content.items {
        match inline {
            Inline::Group {
                range,
                mark,
                content,
            } => {
                let selection_range = crate::positional_elements(content)
                    .first()
                    .map_or_else(|| range.clone(), |element| element.range.clone());
                if mark.is_some() {
                        collect_anchor(
                            source,
                            None,
                            false,
                            &crate::Category::default(),
                            &crate::declarations::inline_declarations(content),
                        AnchorKind::Inline,
                        range.clone(),
                        selection_range.clone(),
                        first_ids,
                        output,
                    );
                }
                if crate::has_embed_facet(content) {
                    let attrs = crate::declarations::inline_declarations(content);
                    if mark.is_none() {
                        collect_anchor(
                            source,
                            None,
                            false,
                            &crate::Category::default(),
                            &attrs,
                            AnchorKind::Inline,
                            range.clone(),
                            selection_range.clone(),
                            first_ids,
                            output,
                        );
                    }
                    let invalid_owner = !mark
                        .as_ref()
                        .is_some_and(|mark| resource_owner_kind_is_valid(&mark.marker));
                    if invalid_owner {
                        output.diagnostics.push(Diagnostic {
                            code: "resource.invalid-owner",
                            severity: DiagnosticSeverity::Warning,
                            message: "embed requires a parsed -> link".into(),
                            range: mark
                                .as_ref()
                                .map_or_else(|| range.clone(), |mark| mark.marker_range.clone()),
                            related: Vec::new(),
                        });
                    } else if let Some(AttrItem::Pair {
                        range: property_range,
                        ..
                    }) = attrs
                        .items
                        .iter()
                        .find(|item| matches!(item, AttrItem::Pair { key, .. } if key == "src"))
                    {
                        output.diagnostics.push(Diagnostic {
                            code: "resource.unexpected-source",
                            severity: DiagnosticSeverity::Warning,
                            message:
                                "resource target is positional; 'src' is not a second target source"
                                    .into(),
                            range: property_range.clone(),
                            related: Vec::new(),
                        });
                    } else {
                        collect_embed(source, range.clone(), selection_range, content, output);
                    }
                } else if mark.as_ref().is_some_and(|mark| mark.marker == "->") {
                    collect_link(source, range.clone(), content, output);
                }
                collect_inlines(source, content, first_ids, output);
            }
            Inline::Verbatim {
                range,
                mark,
                text,
                text_range,
                quote_count,
                ..
            } => {
                if let Some(mark) = mark {
                    collect_anchor(
                        source,
                        None,
                            false,
                        &crate::Category::default(),
                        &Attributes::default(),
                        AnchorKind::Inline,
                        range.clone(),
                        range.clone(),
                        first_ids,
                        output,
                    );
                    if mark.marker == "->" {
                        collect_verbatim_link(
                            source,
                            VerbatimLink {
                                range: range.clone(),
                                kind_range: mark.marker_range.clone(),
                                text,
                                text_range: text_range.clone(),
                                quote_count: *quote_count,
                                attrs: &Attributes::default(),
                            },
                            output,
                        );
                    }
                }
            }
            Inline::Text { .. } | Inline::Space { .. } | Inline::SoftBreak { .. } => {}
        }
    }
}

struct VerbatimLink<'a> {
    range: Range<usize>,
    kind_range: Range<usize>,
    text: &'a str,
    text_range: Range<usize>,
    quote_count: usize,
    attrs: &'a Attributes,
}

fn collect_verbatim_link(source: &str, input: VerbatimLink<'_>, output: &mut RecordOutput) {
    let VerbatimLink {
        range,
        kind_range,
        text,
        text_range,
        quote_count,
        attrs,
    } = input;
    if let Some(conflict) = attrs.items.iter().find_map(|item| match item {
        AttrItem::Pair { key, range, .. } if key == "to" => Some(range.clone()),
        _ => None,
    }) {
        output.diagnostics.push(Diagnostic {
            code: "link.conflicting-property",
            severity: DiagnosticSeverity::Warning,
            message: "the '->' inline verbatim kind cannot be combined with a 'to' property"
                .to_string(),
            range: conflict,
            related: vec![kind_range],
        });
        return;
    }
    if !valid_derived_link_target(text) {
        output.diagnostics.push(Diagnostic {
            code: "link.invalid-target",
            severity: DiagnosticSeverity::Warning,
            message: "link target must be a nonempty absolute URI or raw relative path".to_string(),
            range: text_range,
            related: Vec::new(),
        });
        return;
    }
    let envelope = range.start..attrs.range.as_ref().map_or(range.end, |range| range.start);
    let target_range = text_range.clone();
    push_link(
        range,
        text_range.clone(),
        direct_source_backed(source, text.to_string(), text_range),
        LinkSourceProjection {
            spelling: LinkSpelling::Verbatim {
                envelope,
                quote_count,
            },
            target_range,
            target_element_count: 1,
            target_declaration_ranges: Vec::new(),
        },
        classify_raw_target(text),
        output,
    );
}

fn valid_uri_reference(target: &str) -> bool {
    if target.is_empty()
        || target.chars().any(|character| {
            character.is_whitespace() || character.is_control() || character == '\\'
        })
    {
        return false;
    }
    let bytes = target.as_bytes();
    let mut cursor = 0;
    while cursor < bytes.len() {
        if bytes[cursor] == b'%' {
            if cursor + 2 >= bytes.len()
                || !bytes[cursor + 1].is_ascii_hexdigit()
                || !bytes[cursor + 2].is_ascii_hexdigit()
            {
                return false;
            }
            cursor += 3;
        } else {
            cursor += 1;
        }
    }
    let base = Url::parse("https://plumb.invalid/").expect("static base URL is valid");
    Url::parse(target).is_ok() || base.join(target).is_ok()
}

fn valid_derived_link_target(target: &str) -> bool {
    if target.is_empty()
        || target
            .chars()
            .any(|character| character.is_control() || character == '\\')
    {
        return false;
    }
    if has_uri_scheme(target) || target.starts_with("//") {
        return valid_uri_reference(target);
    }
    if target
        .split_once('#')
        .is_some_and(|(_, fragment)| fragment.is_empty() || fragment.contains('#'))
    {
        return false;
    }
    if target.chars().any(char::is_whitespace) {
        let path_end = target.find('#').unwrap_or(target.len());
        if target
            .chars()
            .any(|character| character != ' ' && character.is_whitespace())
            || target[path_end..].contains(' ')
        {
            return false;
        }
    }
    true
}

pub fn resource_owner_kind_is_valid(kind: &str) -> bool {
    kind == "->"
}

pub fn resource_target_is_valid(target: &str) -> bool {
    if has_uri_scheme(target) || target.starts_with("//") {
        valid_uri_reference(target)
    } else {
        valid_relative_file_path(target)
    }
}

fn valid_relative_file_path(target: &str) -> bool {
    !target.is_empty()
        && !Path::new(target).is_absolute()
        && !target
            .chars()
            .any(|character| character.is_control() || character == '\\')
}

fn collect_embed(
    source: &str,
    range: Range<usize>,
    selection_range: Range<usize>,
    content: &InlineContent,
    output: &mut RecordOutput,
) {
    let Some(source_value) =
        resource_source(source, content, &range, "embed.missing-source", output)
    else {
        return;
    };
    let target_kind = if has_uri_scheme(&source_value.value) || source_value.value.starts_with("//")
    {
        if !valid_uri_reference(&source_value.value) {
            output.diagnostics.push(Diagnostic {
                code: "embed.invalid-source",
                severity: DiagnosticSeverity::Warning,
                message: "absolute embed target must be a valid URI reference".to_string(),
                range: source_value.range,
                related: Vec::new(),
            });
            return;
        }
        EmbedTarget::External
    } else {
        if !valid_relative_file_path(&source_value.value) {
            output.diagnostics.push(Diagnostic {
                code: "embed.invalid-source",
                severity: DiagnosticSeverity::Warning,
                message: "relative embed target must be a valid raw file path".to_string(),
                range: source_value.range,
                related: Vec::new(),
            });
            return;
        }
        EmbedTarget::File {
            path: source_value.value.clone(),
        }
    };
    let attrs = crate::declarations::inline_declarations(content);
    let explicit = attrs.items.iter().find_map(|item| match item {
        AttrItem::Pair { key, value, .. } if key == "type" => Some(value.decoded.as_str()),
        _ => None,
    });
    let media = crate::embed_media_type(&source_value.value, explicit);
    output.embeds.push(EmbedRecord {
        media,
        range,
        selection_range,
        source: source_value,
        target_kind,
    });
}

fn resource_source(
    source: &str,
    content: &InlineContent,
    range: &Range<usize>,
    code: &'static str,
    output: &mut RecordOutput,
) -> Option<SourceBacked<String>> {
    let view = crate::owner_semantic_view(content);
    let arguments = view.split_first();
    let missing_range = arguments.as_ref().map_or_else(
        || range.clone(),
        |arguments| {
            arguments
                .rest_range()
                .unwrap_or_else(|| arguments.first.range.clone())
        },
    );
    let target = arguments.and_then(|arguments| {
        let content = if arguments.rest.is_empty() {
            Some(arguments.first.clone())
        } else {
            arguments.rest_content()
        }?;
        stringify_target(source, &content)
    });
    if target.is_none() {
        output.diagnostics.push(Diagnostic {
            code,
            severity: DiagnosticSeverity::Warning,
            message: "resource requires a nonempty positional target".into(),
            range: missing_range,
            related: Vec::new(),
        });
    }
    target
}

fn collect_anchor(
    source: &str,
    owner: Option<&plumb_syntax::ParsedBlock>,
    item: bool,
    effective_category: &crate::Category,
    attrs: &Attributes,
    kind: AnchorKind,
    range: Range<usize>,
    selection_range: Range<usize>,
    first_ids: &mut HashMap<String, Range<usize>>,
    output: &mut RecordOutput,
) {
    let Some((value, value_range)) = attrs.items.iter().find_map(|item| match item {
        AttrItem::Id {
            value, value_range, ..
        } => Some((value, value_range)),
        AttrItem::Class { .. } | AttrItem::Pair { .. } => None,
    }) else {
        return;
    };
    let id = direct_source_backed(source, value.clone(), value_range.clone());
    if let Some(first) = first_ids.get(value) {
        output.diagnostics.push(Diagnostic {
            code: "anchor.duplicate-id",
            severity: DiagnosticSeverity::Warning,
            message: format!("duplicate explicit anchor id '{value}'"),
            range: value_range.clone(),
            related: vec![first.clone()],
        });
    } else {
        first_ids.insert(value.clone(), value_range.clone());
    }
    output.anchors.push(AnchorRecord {
        category: if item {
            effective_category.clone()
        } else {
            owner.map(|o| crate::Category::from_blocks(&o.children)).unwrap_or_default()
        },
        item,
        id,
        kind,
        range,
        selection_range,
    });
}

fn collect_link(
    source: &str,
    range: Range<usize>,
    content: &InlineContent,
    output: &mut RecordOutput,
) {
    let view = crate::owner_semantic_view(content);
    let Some(arguments) = view.split_first() else {
        output.diagnostics.push(Diagnostic {
            code: "link.missing-target",
            severity: DiagnosticSeverity::Warning,
            message: "link requires at least one positional argument".to_string(),
            range,
            related: Vec::new(),
        });
        return;
    };
    let derived_label = arguments.rest.is_empty();
    let target_range = if derived_label {
        arguments.first.range.clone()
    } else {
        arguments
            .rest_range()
            .expect("explicit Link has target elements")
    };
    let target_element_count = if derived_label {
        1
    } else {
        arguments.rest.len()
    };
    let target_declaration_ranges = if derived_label {
        Vec::new()
    } else {
        arguments.rest_declaration_ranges()
    };
    let target_content = if derived_label {
        Some(arguments.first.clone())
    } else {
        arguments.rest_content()
    };
    let Some(target) = target_content
        .as_ref()
        .and_then(|content| stringify_target(source, content))
    else {
        output.diagnostics.push(Diagnostic {
            code: "link.invalid-target",
            severity: DiagnosticSeverity::Warning,
            message: "link target must stringify to a nonempty value".to_string(),
            range: arguments
                .rest_range()
                .unwrap_or_else(|| arguments.first.range.clone()),
            related: Vec::new(),
        });
        return;
    };
    if derived_label && !valid_derived_link_target(&target.value) {
        output.diagnostics.push(Diagnostic {
            code: "link.invalid-target",
            severity: DiagnosticSeverity::Warning,
            message: "link target must be a nonempty absolute URI or raw relative path".to_string(),
            range: target.range.clone(),
            related: Vec::new(),
        });
        return;
    }
    let classification = if derived_label {
        classify_raw_target(&target.value)
    } else {
        classify_target(&target.value)
    };
    push_link(
        range,
        crate::element_selection_range(arguments.first),
        target,
        LinkSourceProjection {
            spelling: LinkSpelling::Positional,
            target_range,
            target_element_count,
            target_declaration_ranges,
        },
        classification,
        output,
    );
}

pub(crate) fn stringify_target(
    source: &str,
    content: &InlineContent,
) -> Option<SourceBacked<String>> {
    let mut builder = StringifyBuilder::default();
    stringify_content(source, content, &mut builder);
    builder.finish(source)
}

fn stringify_content(source: &str, content: &InlineContent, output: &mut StringifyBuilder) {
    let view = crate::owner_semantic_view(content);
    if let Some(content) = view.visible_content() {
        for inline in &content.items {
            match inline {
                Inline::Text { text, range } => {
                    output.append_text(source, text, range.clone());
                }
                Inline::Space { range, .. } => {
                    output.append_text(source, &source[range.clone()], range.clone());
                }
                Inline::SoftBreak { range } => output.append_text(source, " ", range.clone()),
                Inline::Verbatim {
                    text, text_range, ..
                } => output.append_text(source, text, text_range.clone()),
                Inline::Group { content, .. } => stringify_content(source, content, output),
            }
        }
    }
}

#[derive(Default)]
struct StringifyBuilder {
    value: String,
    decoded_boundaries: Vec<usize>,
    range: Option<Range<usize>>,
}

impl StringifyBuilder {
    fn append_text(&mut self, source: &str, text: &str, source_range: Range<usize>) {
        if text.is_empty() {
            return;
        }
        if self.decoded_boundaries.is_empty() {
            self.decoded_boundaries.push(source_range.start);
            self.range = Some(source_range.clone());
        } else {
            *self.decoded_boundaries.last_mut().unwrap() = source_range.start;
            self.range.as_mut().unwrap().end = source_range.end;
        }
        let source_text = &source[source_range.clone()];
        let escaped_single = text.chars().count() == 1 && source_text.len() != text.len();
        for (offset, character) in text.char_indices() {
            self.value.push(character);
            for byte in 1..=character.len_utf8() {
                let decoded_end = offset + byte == text.len();
                self.decoded_boundaries.push(if decoded_end {
                    source_range.end
                } else if escaped_single {
                    source_range.start
                } else {
                    source_range.start + offset + byte
                });
            }
        }
    }

    fn finish(self, source: &str) -> Option<SourceBacked<String>> {
        let range = self.range?;
        (!self.value.is_empty()).then(|| SourceBacked {
            raw: source[range.clone()].to_string(),
            value: self.value,
            range,
            decoded_boundaries: self.decoded_boundaries,
        })
    }
}

struct LinkSourceProjection {
    spelling: LinkSpelling,
    target_range: Range<usize>,
    target_element_count: usize,
    target_declaration_ranges: Vec<Range<usize>>,
}

fn push_link(
    range: Range<usize>,
    selection_range: Range<usize>,
    target: SourceBacked<String>,
    source: LinkSourceProjection,
    classification: (LinkTarget, Option<Range<usize>>, Option<Range<usize>>),
    output: &mut RecordOutput,
) {
    let LinkSourceProjection {
        spelling,
        target_range,
        target_element_count,
        target_declaration_ranges,
    } = source;
    let (target_kind, path_decoded, fragment_decoded) = classification;
    let path_range = path_decoded.and_then(|decoded| target.source_range(decoded));
    let fragment_range = fragment_decoded.and_then(|decoded| target.source_range(decoded));
    output.links.push(LinkRecord {
        range,
        selection_range,
        target,
        target_kind,
        spelling,
        target_range,
        target_element_count,
        target_declaration_ranges,
        path_range,
        fragment_range,
    });
}

fn classify_target(target: &str) -> (LinkTarget, Option<Range<usize>>, Option<Range<usize>>) {
    if Url::parse(target).is_ok() || target.starts_with("//") {
        return (LinkTarget::External, None, None);
    }
    let (path, fragment) = match target.split_once('#') {
        Some(parts) => parts,
        None if is_plumb_path(target) => {
            return (
                LinkTarget::Document {
                    path: target.to_string(),
                },
                Some(0..target.len()),
                None,
            );
        }
        None => {
            let path = uri_reference_path(target);
            if path.is_empty() {
                return (LinkTarget::Other, None, None);
            }
            return (
                LinkTarget::File {
                    path: path.to_string(),
                },
                Some(0..path.len()),
                None,
            );
        }
    };
    if fragment.is_empty() {
        return (LinkTarget::Other, None, None);
    }
    if !path.is_empty() && !is_plumb_path(path) {
        let file_path = uri_reference_path(path);
        return (
            LinkTarget::File {
                path: file_path.to_string(),
            },
            Some(0..file_path.len()),
            None,
        );
    }
    let path_value = (!path.is_empty()).then(|| path.to_string());
    let path_range = (!path.is_empty()).then_some(0..path.len());
    let fragment_start = path.len() + 1;
    (
        LinkTarget::Anchor {
            path: path_value,
            fragment: fragment.to_string(),
        },
        path_range,
        Some(fragment_start..target.len()),
    )
}

fn classify_raw_target(target: &str) -> (LinkTarget, Option<Range<usize>>, Option<Range<usize>>) {
    if has_uri_scheme(target) || target.starts_with("//") {
        return (LinkTarget::External, None, None);
    }
    let (path, fragment) = match target.split_once('#') {
        Some(parts) => parts,
        None if is_plumb_path(target) => {
            return (
                LinkTarget::Document {
                    path: target.to_string(),
                },
                Some(0..target.len()),
                None,
            );
        }
        None => {
            return (
                LinkTarget::File {
                    path: target.to_string(),
                },
                Some(0..target.len()),
                None,
            );
        }
    };
    let path_value = (!path.is_empty()).then(|| path.to_string());
    let path_range = (!path.is_empty()).then_some(0..path.len());
    let fragment_start = path.len() + 1;
    (
        LinkTarget::Anchor {
            path: path_value,
            fragment: fragment.to_string(),
        },
        path_range,
        Some(fragment_start..target.len()),
    )
}

pub(crate) fn has_uri_scheme(target: &str) -> bool {
    let Some((scheme, _)) = target.split_once(':') else {
        return false;
    };
    let mut characters = scheme.chars();
    characters
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic())
        && characters.all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '+' | '-' | '.')
        })
}

fn uri_reference_path(target: &str) -> &str {
    let end = target.find(['?', '#']).unwrap_or(target.len());
    &target[..end]
}

fn is_plumb_path(value: &str) -> bool {
    value.ends_with(".plumb")
}

fn direct_source_backed(source: &str, value: String, range: Range<usize>) -> SourceBacked<String> {
    let decoded_boundaries = (range.start..=range.end).collect();
    SourceBacked {
        raw: source[range.clone()].to_string(),
        value,
        range,
        decoded_boundaries,
    }
}

#[cfg(test)]
mod tests {
    use plumb_syntax::{parse, parse_incremental};

    use super::*;

    #[test]
    fn green_fresh_analysis_matches_the_complete_profile() {
        let source = "`: first body\n`= date 2026-09-05\n`: second body\n`= timezone +08:00\n\n`# Main\n `@ duplicate\n\n`## Child\n `@ duplicate\n\n`- Task\n `+ task\n `= due 2026-09-06T09:00:00+08:00\n\n`- 10:00 Event\n `+ event\n\nParagraph `->{guide guide.plumb} with `cite{source} and `*{style}.\n\n`|\n `- name age\n  `+ header\n `- Alice 10\n";
        let parsed = parse(source);
        let valid = parsed.valid_syntax().unwrap();
        let headings = crate::analyze_headings(valid);
        let metadata = crate::analyze_metadata(valid);
        let citations = crate::analyze_citations(valid);
        let inline_styles = crate::analyze_inline_styles(valid);
        let lists = crate::analyze_lists(valid);
        let math = crate::analyze_math(valid);
        let quotes = crate::analyze_quotes(valid);
        let tasks = crate::analyze_tasks(valid);
        let events = crate::analyze_events(valid, &metadata);
        let tables = crate::analyze_tables(valid);
        let root_category = crate::Category::from_blocks(&valid.syntax().blocks);
        let records = collect_document_records(valid.source(), valid.syntax(), &headings, &root_category);
        let mut diagnostics = association_arity_diagnostics(valid.syntax());
        diagnostics.extend(records.diagnostics.iter().cloned());
        diagnostics.extend(tables.diagnostics.iter());
        diagnostics.sort_by_key(|diagnostic| {
            (
                diagnostic.range.start,
                diagnostic.range.end,
                diagnostic.code,
            )
        });

        let output = analyze_document(valid);
        assert_eq!(output.headings(), &headings);
        assert_eq!(output.metadata(), &metadata);
        assert_eq!(output.definitions(), &crate::analyze_definitions(valid));
        assert_eq!(output.citations(), &citations);
        assert_eq!(output.inline_styles(), &inline_styles);
        assert_eq!(output.lists(), &lists);
        assert_eq!(output.math(), &math);
        assert_eq!(output.quotes(), &quotes);
        assert_eq!(output.tasks(), &tasks);
        assert_eq!(output.events(), &events);
        assert_eq!(output.tables(), &tables);
        assert_eq!(output.anchors(), &records.anchors);
        assert_eq!(output.links(), &records.links);
        assert_eq!(output.embeds(), &records.embeds);
        assert_eq!(output.diagnostics().to_vec(), diagnostics);
    }

    #[test]
    fn incremental_event_analysis_matches_full_document_semantics() {
        let old = "`= date 2026-09-05\n`= timezone +08:00\n\n`- 09:00 First\n `+ event\n\n`- 10:00 Middle\n `+ event\n\n`- 11:00 Last\n `+ event\n";
        let new = old.replace("Middle", "Changed middle");
        let previous = parse(old);
        let previous_output = analyze_document(previous.valid_syntax().unwrap());
        let current = parse_incremental(&previous, new.clone());
        let change = DocumentChange {
            old_range: current.old_reparsed_range,
            new_range: current.reparsed_range,
        };
        let incremental = analyze_document_incremental(
            current.document.valid_syntax().unwrap(),
            &previous_output,
            &change,
        );
        let fresh = analyze_document(parse(new).valid_syntax().unwrap());
        assert_eq!(incremental, fresh);
        assert!(incremental
            .events()
            .events
            .shares_segment_topology(&previous_output.events().events));
    }

    #[test]
    fn event_category_ancestor_changes_and_shifted_ranges_match_fresh_analysis() {
        let old = "`= title Day\n`# Section\n `= event-category parent\n `- 2026-09-22T10:00:00Z First\n  `+ event\n  `- 2026-09-22T11:00:00Z Child\n   `+ event\n   `= event-category own\n `- 2026-09-22T12:00:00Z Sibling\n  `+ event\n`- 2026-09-22T13:00:00Z Outside\n `+ event\n";
        let previous = parse(old);
        let previous_output = analyze_document(previous.valid_syntax().unwrap());
        for new in [
            old.replace("parent", "changed"),
            old.replace("Day", "Longer day title"),
            old.replace("parent", ""),
        ] {
            let current = parse_incremental(&previous, new.clone());
            let change = DocumentChange {
                old_range: current.old_reparsed_range,
                new_range: current.reparsed_range,
            };
            let incremental = analyze_document_incremental(
                current.document.valid_syntax().unwrap(),
                &previous_output,
                &change,
            );
            let fresh = analyze_document(parse(&new).valid_syntax().unwrap());
            assert_eq!(incremental, fresh);
            let events = &incremental.events().events;
            let first = events.get(0).unwrap();
            assert_eq!(first.category, events.get(2).unwrap().category);
            assert_eq!(events.get(1).unwrap().category.values, ["own"]);
            assert!(events.get(3).unwrap().category.declarations.is_empty());
            assert!(new[first.category.declarations[0].clone()].starts_with("`= event-category"));
            assert_eq!(first.category.invalid, new.contains("event-category \n"));
        }
    }

    #[test]
    fn incremental_event_analysis_invalidates_changed_document_context() {
        let old = "`= date 2026-09-05\n`= timezone +08:00\n\n`- 09:00 Event\n `+ event\n";
        let new = old.replace("2026-09-05", "2026-09-06");
        let previous = parse(old);
        let previous_output = analyze_document(previous.valid_syntax().unwrap());
        let current = parse_incremental(&previous, new.clone());
        let change = DocumentChange {
            old_range: current.old_reparsed_range,
            new_range: current.reparsed_range,
        };
        let incremental = analyze_document_incremental(
            current.document.valid_syntax().unwrap(),
            &previous_output,
            &change,
        );
        let fresh = analyze_document(parse(new).valid_syntax().unwrap());
        assert_eq!(incremental, fresh);
        assert_eq!(
            incremental.events.events.get(0).unwrap().at.unwrap().value,
            "2026-09-06T09:00:00+08:00"
        );
    }

    #[test]
    fn incremental_document_records_rebase_suffix_and_rebuild_global_diagnostics() {
        let old = "`node First\n `@ same\n\nSee `->{one first.plumb#target}.\n\n`node Middle\n\n `->{old `\"old.png\" `+{embed}}\n\n`node Last\n `@ same\n\n `->{manual `\"docs/manual.pdf\" `+{embed}}\n";
        let new = old.replace(
            "`node Middle\n\n `->{old `\"old.png\" `+{embed}}",
            "`node Changed middle owner\n\n `->{new `\"embeds/new.png\" `+{embed}}",
        );
        let previous = parse(old);
        let previous_output = analyze_document(previous.valid_syntax().unwrap());
        let current = parse_incremental(&previous, new.clone());
        let change = DocumentChange {
            old_range: current.old_reparsed_range,
            new_range: current.reparsed_range,
        };
        let incremental = analyze_document_incremental(
            current.document.valid_syntax().unwrap(),
            &previous_output,
            &change,
        );
        let fresh = analyze_document(parse(new).valid_syntax().unwrap());
        assert_eq!(incremental, fresh);
        assert_eq!(
            incremental
                .diagnostics
                .iter()
                .filter(|diagnostic| diagnostic.code == "anchor.duplicate-id")
                .count(),
            1
        );
    }

    #[test]
    fn semantic_tree_reuses_relative_nodes_across_a_file_start_shift() {
        let old = "`# Heading\n `@ heading\n\n`- Task `->{guide guide.plumb}\n `+ task\n `@ task\n `->{icon `\"icon.png\" `+{embed}}\n\n`- 2026-09-05T09:00:00+08:00 Event\n `+ event\n\n`|\n `- name age\n\n`> Quote `cite{paper} `!{strong} `$\"x\"\n";
        let prefix = "Prelude\n\n";
        let new = format!("{prefix}{old}");
        let previous = parse(old);
        let previous_output = analyze_document(previous.valid_syntax().unwrap());
        let current = parse(&new);
        let incremental = analyze_document_incremental(
            current.valid_syntax().unwrap(),
            &previous_output,
            &DocumentChange {
                old_range: 0..0,
                new_range: 0..prefix.len(),
            },
        );
        let fresh = analyze_document(current.valid_syntax().unwrap());

        assert_eq!(incremental, fresh);
        assert_eq!(
            incremental.reused_semantic_node_count(),
            previous_output.semantic_node_count()
        );
        assert_eq!(
            incremental.tasks().tasks.get(0).unwrap().range.start,
            previous_output.tasks().tasks.get(0).unwrap().range.start + prefix.len()
        );
        assert!(!incremental.reused_document_reducers());
    }

    #[test]
    fn semantic_tree_context_change_rebuilds_all_nodes() {
        let old = "`= date 2026-09-05\n`= timezone +08:00\n\n`- 09:00 Event\n `+ event\n";
        let new = old.replace("2026-09-05", "2026-09-06");
        let previous = parse(old);
        let previous_output = analyze_document(previous.valid_syntax().unwrap());
        let current = parse(&new);
        let start = old.find("2026-09-05").unwrap();
        let incremental = analyze_document_incremental(
            current.valid_syntax().unwrap(),
            &previous_output,
            &DocumentChange {
                old_range: start..start + "2026-09-05".len(),
                new_range: start..start + "2026-09-06".len(),
            },
        );

        assert_eq!(incremental.reused_semantic_node_count(), 0);
        assert!(!incremental.reused_document_reducers());
        assert_eq!(
            incremental
                .events()
                .events
                .get(0)
                .unwrap()
                .at
                .unwrap()
                .value,
            "2026-09-06T09:00:00+08:00"
        );
    }

    #[test]
    fn semantic_tree_recomputes_metadata_and_empty_outline_fast_paths_when_introduced() {
        let old = "Body\n";
        let addition = "\n`= title Added\n\n`- Added heading\n `+ section\n";
        let new = format!("{old}{addition}");
        let previous = parse(old);
        let previous_output = analyze_document(previous.valid_syntax().unwrap());
        let current = parse(&new);
        let incremental = analyze_document_incremental(
            current.valid_syntax().unwrap(),
            &previous_output,
            &DocumentChange {
                old_range: old.len()..old.len(),
                new_range: old.len()..new.len(),
            },
        );
        let fresh = analyze_document(current.valid_syntax().unwrap());

        assert_eq!(incremental, fresh);
        assert_eq!(
            incremental.metadata().document_title().as_deref(),
            Some("Added")
        );
        assert_eq!(incremental.headings().headings.len(), 1);
    }

    #[test]
    fn semantic_tree_reuses_nonempty_heading_topology() {
        let old = "`- Heading\n `+ section\n\n Body\n\n Tail\n";
        let new = old.replace("Body", "Changed body");
        let previous = parse(old);
        let previous_output = analyze_document(previous.valid_syntax().unwrap());
        let current = parse(&new);
        let start = old.find("Body").unwrap();
        let incremental = analyze_document_incremental(
            current.valid_syntax().unwrap(),
            &previous_output,
            &DocumentChange {
                old_range: start..start + "Body".len(),
                new_range: start..start + "Changed body".len(),
            },
        );
        let fresh = analyze_document(current.valid_syntax().unwrap());

        assert_eq!(incremental, fresh);
        assert!(Arc::ptr_eq(
            &incremental.root.heading_nodes,
            &previous_output.root.heading_nodes
        ));
        assert_eq!(
            incremental.headings().headings[0].section_range.end,
            new.len()
        );
    }

    #[test]
    fn semantic_equal_local_change_reuses_document_reducers() {
        let old = "`- One\n `+ section\n\n Body one\n\n `- Two\n  `+ section\n\n  Body two\n\n`- Three\n `+ section\n";
        let new = old.replace("Body two", "Text two");
        let previous = parse(old);
        let previous_output = analyze_document(previous.valid_syntax().unwrap());
        let current = parse(&new);
        let start = old.find("Body two").unwrap();
        let incremental = analyze_document_incremental(
            current.valid_syntax().unwrap(),
            &previous_output,
            &DocumentChange {
                old_range: start..start + "Body two".len(),
                new_range: start..start + "Text two".len(),
            },
        );
        let fresh = analyze_document(current.valid_syntax().unwrap());

        assert_eq!(incremental, fresh);
        assert!(incremental.semantic_equal_node_count() >= 1);
        assert!(incremental.reused_document_reducers());
        assert!(Arc::ptr_eq(
            &incremental.root.headings,
            &previous_output.root.headings
        ));
    }

    #[test]
    fn semantic_equal_local_change_rebinds_nonempty_reducer_outputs() {
        let old = "`= date 2026-09-05\n`= timezone +08:00\n\n`node One\n `@ same\n\n`node Two\n `@ same\n\n`- Task\n `+ task\n `@ task\n\n`- 10:00 Event\n `+ event\n\n`|\n `- name 1\n  `+ header\n\nBody one\n";
        let new = old.replace("Body one", "Text one");
        let previous = parse(old);
        let previous_output = analyze_document(previous.valid_syntax().unwrap());
        let current = parse(&new);
        let start = old.find("Body one").unwrap();
        let incremental = analyze_document_incremental(
            current.valid_syntax().unwrap(),
            &previous_output,
            &DocumentChange {
                old_range: start..start + "Body one".len(),
                new_range: start..start + "Text one".len(),
            },
        );
        let fresh = analyze_document(current.valid_syntax().unwrap());

        assert_eq!(incremental, fresh);
        assert!(incremental.reused_document_reducers());
        assert_eq!(incremental.tasks().tasks.len(), 1);
        assert_eq!(incremental.events().events.len(), 1);
        assert_eq!(incremental.tables().tables.len(), 1);
        assert_eq!(
            incremental
                .diagnostics()
                .iter()
                .filter(|diagnostic| diagnostic.code == "anchor.duplicate-id")
                .count(),
            1
        );
    }

    #[test]
    fn definitions_and_metadata_have_independent_reuse_and_context_boundaries() {
        let source = "`= date 2026-09-05\n`= timezone +08:00\n\n`: first one\n`: second two\n\n`- 09:00 Event\n `+ event\n\nText\n";
        let old_syntax = Arc::new(plumb_syntax::GreenDocument::parse(source));
        let previous =
            analyze_green_document(old_syntax.valid_syntax().unwrap(), Arc::clone(&old_syntax))
                .unwrap();
        let old_definitions = previous.definitions().groups.iter().collect::<Vec<_>>();
        for (needle, replacement, metadata_changed, definitions_changed) in [
            ("Text", "Body", false, false),
            ("first one", "first new", false, true),
            ("2026-09-05", "2026-09-06", true, false),
        ] {
            let start = source.find(needle).unwrap();
            let changed = source.replacen(needle, replacement, 1);
            let green = old_syntax.reparse_from_change(
                &changed,
                plumb_syntax::SourceChange {
                    old_range: start..start + needle.len(),
                    new_range: start..start + replacement.len(),
                },
            );
            let change = DocumentChange {
                old_range: green.old_reparsed_range,
                new_range: green.reparsed_range,
            };
            let syntax = Arc::new(green.document);
            let current = analyze_green_document_incremental(
                syntax.valid_syntax().unwrap(),
                Arc::clone(&syntax),
                &previous,
                &change,
            )
            .unwrap();
            assert_eq!(
                current,
                analyze_document(parse(&changed).valid_syntax().unwrap())
            );
            assert_eq!(
                Arc::ptr_eq(&previous.root.metadata, &current.root.metadata),
                !metadata_changed,
                "edit={needle}, change={change:?}, declaration_end={}",
                previous.root.document_declaration_end
            );
            assert_eq!(
                previous.definitions() != current.definitions(),
                definitions_changed
            );
            assert!(previous
                .definitions()
                .groups
                .shares_storage(&current.definitions().groups));
            let old_event = previous
                .root
                .tree
                .nodes
                .iter()
                .find(|node| !node.output.events.events.is_empty())
                .unwrap();
            let new_event = current
                .root
                .tree
                .nodes
                .iter()
                .find(|node| !node.output.events.events.is_empty())
                .unwrap();
            assert_eq!(
                Arc::ptr_eq(&old_event.output, &new_event.output),
                !metadata_changed
            );
            if metadata_changed {
                for (old, new) in previous
                    .root
                    .tree
                    .nodes
                    .iter()
                    .zip(&current.root.tree.nodes)
                {
                    if !old.output.definitions.groups.is_empty() {
                        assert!(old
                            .output
                            .definitions
                            .groups
                            .shares_storage(&new.output.definitions.groups));
                    }
                }
                assert_ne!(previous.events(), current.events());
            }
            if !metadata_changed && !definitions_changed {
                assert!(current.reused_document_reducers());
            }
            assert_eq!(
                previous.definitions().groups.iter().collect::<Vec<_>>(),
                old_definitions
            );
        }
    }

    #[test]
    fn definition_tree_projection_matches_standalone_for_nested_and_shifted_groups() {
        let base = "`: first one\n`= title Example\n`: second\n\n body `*{rich}\n `: nested value\n\n`note separator\n\n`: third end\n";
        for ending in ["\n", "\r\n"] {
            let source = base.replace('\n', ending);
            let old_syntax = Arc::new(plumb_syntax::GreenDocument::parse(&source));
            let previous =
                analyze_green_document(old_syntax.valid_syntax().unwrap(), Arc::clone(&old_syntax))
                    .unwrap();
            assert_eq!(
                previous.definitions(),
                &crate::analyze_definitions(parse(&source).valid_syntax().unwrap())
            );
            assert_eq!(
                previous
                    .definitions()
                    .groups
                    .iter()
                    .map(|group| group.definitions.len())
                    .collect::<Vec<_>>(),
                vec![2, 1, 1]
            );
            for (needle, replacement) in [
                ("`note separator", "`= extra ignored"),
                ("value", "longer value"),
                ("", "Prelude 😀\n\n"),
            ] {
                let replacement = replacement.replace('\n', ending);
                let start = source.find(needle).unwrap();
                let changed = source.replacen(needle, &replacement, 1);
                let green = old_syntax.reparse_from_change(
                    &changed,
                    plumb_syntax::SourceChange {
                        old_range: start..start + needle.len(),
                        new_range: start..start + replacement.len(),
                    },
                );
                let change = DocumentChange {
                    old_range: green.old_reparsed_range,
                    new_range: green.reparsed_range,
                };
                let syntax = Arc::new(green.document);
                let current = analyze_green_document_incremental(
                    syntax.valid_syntax().unwrap(),
                    Arc::clone(&syntax),
                    &previous,
                    &change,
                )
                .unwrap();
                let parsed = parse(&changed);
                assert_eq!(
                    current.definitions(),
                    &crate::analyze_definitions(parsed.valid_syntax().unwrap())
                );
                assert_eq!(current, analyze_document(parsed.valid_syntax().unwrap()));
                for group in current.definitions().groups.iter() {
                    assert_eq!(
                        current.definitions().group_at_node_start(group.range.start),
                        Some(group)
                    );
                }
            }
        }
    }

    #[test]
    fn definition_reducer_handles_deletion_body_edits_and_adjacency_changes() {
        for ending in ["\n", "\r\n"] {
            for (name, source, needle, replacement, group_sizes, same_geometry) in [
                (
                    "delete middle",
                    "`: first one\n`: second two\n`: third three\n",
                    "`: second two\n",
                    "",
                    vec![2],
                    false,
                ),
                (
                    "delete last definition",
                    "`: first one\n",
                    "`: first one\n",
                    "",
                    vec![],
                    false,
                ),
                (
                    "split adjacency",
                    "`: first one\n`: second two\n",
                    "`: second",
                    "`note separator\n`: second",
                    vec![1, 1],
                    false,
                ),
                (
                    "merge adjacency",
                    "`: first one\n`note separator\n`: second two\n",
                    "`note separator\n",
                    "",
                    vec![2],
                    false,
                ),
                (
                    "equal-width merge",
                    "`: first one\n`! middle body\n`: third three\n",
                    "`!",
                    "`:",
                    vec![3],
                    true,
                ),
                (
                    "equal-width split",
                    "`: first one\n`: middle body\n`: third three\n",
                    "`: middle",
                    "`! middle",
                    vec![1, 1],
                    true,
                ),
                (
                    "equal-width body",
                    "`: first old\n`: second two\n",
                    "old",
                    "new",
                    vec![2],
                    true,
                ),
            ] {
                let source = format!("Prelude \u{1f600}\n\n{source}").replace('\n', ending);
                let needle = needle.replace('\n', ending);
                let replacement = replacement.replace('\n', ending);
                let start = source.find(&needle).unwrap();
                let mut changed = source.clone();
                changed.replace_range(start..start + needle.len(), &replacement);
                let old_syntax = Arc::new(plumb_syntax::GreenDocument::parse(&source));
                let previous = analyze_green_document(
                    old_syntax.valid_syntax().unwrap(),
                    Arc::clone(&old_syntax),
                )
                .unwrap();
                let green = old_syntax.reparse_from_change(
                    &changed,
                    plumb_syntax::SourceChange {
                        old_range: start..start + needle.len(),
                        new_range: start..start + replacement.len(),
                    },
                );
                let change = DocumentChange {
                    old_range: green.old_reparsed_range,
                    new_range: green.reparsed_range,
                };
                let current_syntax = Arc::new(green.document);
                let incremental = analyze_green_document_incremental(
                    current_syntax.valid_syntax().unwrap(),
                    Arc::clone(&current_syntax),
                    &previous,
                    &change,
                )
                .unwrap();
                let parsed = parse(&changed);
                let fresh = analyze_document(parsed.valid_syntax().unwrap());
                assert_eq!(incremental, fresh, "{name}, ending={ending:?}");
                assert!(
                    Arc::ptr_eq(&previous.root.metadata, &incremental.root.metadata),
                    "{name}"
                );
                assert_ne!(previous.definitions(), incremental.definitions(), "{name}");
                assert_eq!(
                    previous.exported_semantic_summary(),
                    incremental.exported_semantic_summary(),
                    "{name}"
                );
                assert!(!incremental.reused_document_reducers(), "{name}");
                assert_eq!(
                    incremental
                        .definitions()
                        .groups
                        .iter()
                        .map(|group| group.definitions.len())
                        .collect::<Vec<_>>(),
                    group_sizes,
                    "{name}"
                );
                if same_geometry {
                    assert_eq!(source.len(), changed.len());
                    assert_eq!(
                        old_syntax
                            .shards()
                            .map(|shard| shard.range())
                            .collect::<Vec<_>>(),
                        current_syntax
                            .shards()
                            .map(|shard| shard.range())
                            .collect::<Vec<_>>()
                    );
                    assert!(
                        previous
                            .root
                            .tree
                            .nodes
                            .iter()
                            .zip(&incremental.root.tree.nodes)
                            .any(|(old, new)| old.output.definitions != new.output.definitions),
                        "changed definition facts must participate in local equality for {name}"
                    );
                }
            }
        }
    }

    #[test]
    fn semantic_changes_with_stable_geometry_do_not_reuse_document_reducers() {
        for (old, new) in [
            ("`- Heading\n `+ section\n", "`- Heading\n `+ ignored\n"),
            ("`- One\n\n`- Two\n", "`- One\n\n`. Two\n"),
            ("`: Term body\n", "`: Word body\n"),
            (
                "`node\n `@ one\n\n`node\n `@ one\n",
                "`node\n `@ one\n\n`node\n `@ two\n",
            ),
            ("`- Task A\n `+ task\n", "`- Task B\n `+ task\n"),
            (
                "`- 10:00 Event\n `+ event\n `= date 2026-09-05\n `= timezone +08:00\n",
                "`- 10:00 Event\n `+ event\n `= date 2026-09-06\n `= timezone +08:00\n",
            ),
            (
                "`|\n `- name 1\n  `+ header\n",
                "`|\n `- name 1\n  `+ footer\n",
            ),
        ] {
            let previous = parse(old);
            let previous_output = analyze_document(previous.valid_syntax().unwrap());
            let current = parse(new);
            let incremental = analyze_document_incremental(
                current.valid_syntax().unwrap(),
                &previous_output,
                &DocumentChange {
                    old_range: 0..old.len(),
                    new_range: 0..new.len(),
                },
            );
            let fresh = analyze_document(current.valid_syntax().unwrap());

            assert_eq!(incremental, fresh, "incremental mismatch for {new:?}");
            assert!(
                !incremental.reused_document_reducers(),
                "semantic change incorrectly reused reducers for {new:?}"
            );
        }
    }

    #[test]
    fn semantic_tree_rebuilds_record_and_list_topology_when_counts_change() {
        let old = "`- One\n\n`- Two\n\nPlain\n";
        let replacement = "`. Two\n\n`->{guide.plumb}\n";
        let start = old.find("`- Two").unwrap();
        let new = format!("{}{replacement}", &old[..start]);
        let previous = parse(old);
        let previous_output = analyze_document(previous.valid_syntax().unwrap());
        let current = parse(&new);
        let incremental = analyze_document_incremental(
            current.valid_syntax().unwrap(),
            &previous_output,
            &DocumentChange {
                old_range: start..old.len(),
                new_range: start..new.len(),
            },
        );
        let fresh = analyze_document(current.valid_syntax().unwrap());

        assert_eq!(incremental, fresh);
        assert_eq!(incremental.lists().groups.len(), 2);
        assert_eq!(incremental.links().len(), 1);
    }

    #[test]
    fn exact_start_views_project_later_shard_ranges_without_ownership() {
        let source = "Prelude\n\n`> Quoted\n\nSee `!{strong}, `$\"x\", `cite{smith}, and `->{guide guide.plumb}.\n\n`->{status `\"status.png\" `+{embed}}\n\n`->{manual `\"manual.pdf\" `+{embed}}\n";
        let parsed = parse(source);
        let output = analyze_document(parsed.valid_syntax().unwrap());
        let quote_start = source.find("`> Quoted").unwrap();
        let style_start = source.find("`!{strong}").unwrap();
        let math_start = source.find("`$\"x\"").unwrap();
        let citation_start = source.find("`cite{smith}").unwrap();
        let link_start = source.find("`->{guide").unwrap();
        let image_start = source.find("`->{status").unwrap();
        let file_start = source.find("`->{manual").unwrap();

        assert_eq!(
            output
                .quotes()
                .quote_at_node_start(quote_start)
                .unwrap()
                .range()
                .start,
            quote_start
        );
        let style = output
            .inline_styles()
            .style_at_node_start(style_start)
            .unwrap();
        assert_eq!(style.range().start, style_start);
        assert_eq!(style.kind(), crate::InlineStyleKind::Strong);
        let math = output.math().math_at_node_start(math_start).unwrap();
        assert_eq!(math.range().start, math_start);
        assert_eq!(math.kind(), crate::MathKind::Inline);
        let citation = output
            .citations()
            .citation_at_node_start(citation_start)
            .unwrap();
        assert_eq!(citation.range().start, citation_start);
        assert_eq!(citation.id(), "smith");
        let link = output.link_at_node_start(link_start).unwrap();
        assert_eq!(link.range().start, link_start);
        assert_eq!(link.target_value(), "guide.plumb");
        let image = output.embed_at_node_start(image_start).unwrap();
        assert_eq!(image.range().start, image_start);
        assert_eq!(image.source_value(), "status.png");
        let file = output.embed_at_node_start(file_start).unwrap();
        assert_eq!(file.range().start, file_start);
        assert_eq!(file.source_value(), "manual.pdf");
    }

    #[test]
    fn exported_summary_excludes_local_facts_and_tracks_workspace_records() {
        let analyze = |source: &str| {
            let parsed = parse(source);
            assert!(parsed.is_valid(), "{:?}", parsed.diagnostics);
            analyze_document(parsed.valid_syntax().unwrap())
        };
        let local_a = analyze("`# Alpha\n\nParagraph `!{strong} and `cite{two words}.\n");
        let local_b = analyze("`# Bravo\n\nParagraph `$\"x\".\n");
        assert_eq!(
            local_a.exported_semantic_summary(),
            local_b.exported_semantic_summary()
        );

        for exported in [
            "`= title Note\n",
            "`# Heading\n `@ anchor\n",
            "See `->{target target.plumb}.\n",
            "`- Task\n `+ task\n",
            "`- 10:00 Event\n `+ event\n `= date 2026-09-05\n `= timezone +08:00\n",
        ] {
            let output = analyze(exported);
            assert_ne!(
                local_a.exported_semantic_summary(),
                output.exported_semantic_summary(),
                "exported facts from {exported:?} must invalidate workspace consumers"
            );
        }

        let anchored = analyze("`# Heading\n `@ anchor\n");
        let shifted = analyze("Prelude.\n\n`# Heading\n `@ anchor\n");
        assert_ne!(
            anchored.exported_semantic_summary(),
            shifted.exported_semantic_summary(),
            "observable source locations are exported facts"
        );
    }

    #[test]
    fn semantic_tree_rebuilds_diagnostic_projection_when_an_error_appears() {
        let old = "Plain\n";
        let new = "`->{}\n";
        let previous = parse(old);
        let previous_output = analyze_document(previous.valid_syntax().unwrap());
        let current = parse(new);
        let incremental = analyze_document_incremental(
            current.valid_syntax().unwrap(),
            &previous_output,
            &DocumentChange {
                old_range: 0..old.len(),
                new_range: 0..new.len(),
            },
        );
        let fresh = analyze_document(current.valid_syntax().unwrap());

        assert_eq!(incremental, fresh);
        assert!(!incremental.diagnostics().is_empty());
    }

    #[test]
    fn semantic_tree_reuses_stable_diagnostic_topology() {
        let old = "`- First\n `+ task\n `= priority invalid\n\n`- Second\n `+ task\n `= priority invalid\n";
        let new = old.replace("First", "Changed first");
        let previous = parse(old);
        let previous_output = analyze_document(previous.valid_syntax().unwrap());
        let current = parse(&new);
        let start = old.find("First").unwrap();
        let incremental = analyze_document_incremental(
            current.valid_syntax().unwrap(),
            &previous_output,
            &DocumentChange {
                old_range: start..start + "First".len(),
                new_range: start..start + "Changed first".len(),
            },
        );
        let fresh = analyze_document(current.valid_syntax().unwrap());

        assert_eq!(incremental, fresh);
        assert!(incremental
            .tasks()
            .diagnostics
            .shares_segment_topology(&previous_output.tasks().diagnostics));
        assert_eq!(incremental.tasks().diagnostics.len(), 2);
    }

    #[test]
    fn semantic_tree_reuses_stable_root_diagnostic_topology() {
        let old =
            "`->\"https://example.test/bad path\"\n\n`->\"https://example.test/other bad path\"\n";
        let new = old.replacen("bad path", "worse path", 1);
        let previous = parse(old);
        let previous_output = analyze_document(previous.valid_syntax().unwrap());
        let current = parse(&new);
        let start = old.find("bad path").unwrap();
        let incremental = analyze_document_incremental(
            current.valid_syntax().unwrap(),
            &previous_output,
            &DocumentChange {
                old_range: start..start + "bad path".len(),
                new_range: start..start + "worse path".len(),
            },
        );
        let fresh = analyze_document(current.valid_syntax().unwrap());

        assert_eq!(incremental, fresh);
        assert!(incremental
            .diagnostics()
            .shares_segment_topology(previous_output.diagnostics()));
        assert_eq!(incremental.diagnostics().len(), 2);
    }

    #[test]
    fn semantic_tree_rebuilds_duplicate_anchor_overlay_on_identity_changes() {
        let unique = "`node One\n `@ one\n\n`node Two\n `@ two\n";
        let duplicate = unique.replace("`@ two", "`@ one");
        let previous = parse(unique);
        let previous_output = analyze_document(previous.valid_syntax().unwrap());
        let current = parse(&duplicate);
        let start = unique.rfind("two").unwrap();
        let with_duplicate = analyze_document_incremental(
            current.valid_syntax().unwrap(),
            &previous_output,
            &DocumentChange {
                old_range: start..start + "two".len(),
                new_range: start..start + "one".len(),
            },
        );
        let fresh_duplicate = analyze_document(current.valid_syntax().unwrap());

        assert_eq!(with_duplicate, fresh_duplicate);
        assert_eq!(with_duplicate.diagnostics().len(), 1);
        assert_eq!(
            with_duplicate.diagnostics().get(0).unwrap().code,
            "anchor.duplicate-id"
        );

        let restored = parse(unique);
        let without_duplicate = analyze_document_incremental(
            restored.valid_syntax().unwrap(),
            &with_duplicate,
            &DocumentChange {
                old_range: start..start + "one".len(),
                new_range: start..start + "two".len(),
            },
        );
        let fresh_unique = analyze_document(restored.valid_syntax().unwrap());

        assert_eq!(without_duplicate, fresh_unique);
        assert!(without_duplicate.diagnostics().is_empty());
    }

    #[test]
    fn only_shorthand_ids_create_anchors() {
        let parsed =
            parse("`- Heading\n `+ section\n `@ intro\n\n`- Pair only\n `+ section\n `= id|pair\n");
        let output = analyze_document(
            parsed
                .valid_syntax()
                .expect("semantic analysis requires valid syntax"),
        );
        assert_eq!(output.anchors.len(), 1);
        assert_eq!(output.anchors.get(0).unwrap().id.value, "intro");
        assert_eq!(output.anchors.get(0).unwrap().kind, AnchorKind::Heading);
    }

    #[test]
    fn verbatim_wrappers_create_syntax_neutral_anchors() {
        let parsed = plumb_syntax::parse("`()\n `@ example\n `text\"\n  raw text\n");
        assert!(parsed.is_valid(), "{:?}", parsed.diagnostics);
        let output = analyze_document(
            parsed
                .valid_syntax()
                .expect("semantic analysis requires valid syntax"),
        );
        assert_eq!(output.anchors.len(), 1);
        assert_eq!(output.anchors.get(0).unwrap().kind, AnchorKind::Block);
    }

    #[test]
    fn recognizes_compact_and_expanded_positional_links() {
        let source = "`->{guide.plumb}\n`->{`!{styled.plumb}}\n`->{`\"Project Guide.plumb#intro\" `@{rich}}\n`->{guide target.plumb}\n`->{{guide page} `\"Project Guide.plumb#intro\"}\n`->{`*{external} https://example.test}\n";
        let parsed = plumb_syntax::parse(source);
        assert!(parsed.is_valid(), "{:?}", parsed.diagnostics);

        let output = analyze_document(
            parsed
                .valid_syntax()
                .expect("semantic analysis requires valid syntax"),
        );
        assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
        assert_eq!(output.links.len(), 6);
        assert!(output
            .links
            .iter()
            .all(|link| link.spelling == LinkSpelling::Positional));
        assert_eq!(output.links.get(0).unwrap().target.value, "guide.plumb");
        assert_eq!(output.links.get(1).unwrap().target.value, "styled.plumb");
        assert_eq!(
            &source[output.links.get(1).unwrap().path_range.clone().unwrap()],
            "styled.plumb"
        );
        assert_eq!(
            output.links.get(2).unwrap().target.value,
            "Project Guide.plumb#intro"
        );
        assert_eq!(
            &source[output.links.get(2).unwrap().fragment_range.clone().unwrap()],
            "intro"
        );
        assert_eq!(output.links.get(3).unwrap().target.value, "target.plumb");
        assert_eq!(
            output.links.get(3).unwrap().target_kind,
            LinkTarget::Document {
                path: "target.plumb".to_string()
            }
        );
        assert_eq!(
            &source[output.links.get(4).unwrap().selection_range.clone()],
            "guide page"
        );
        assert_eq!(
            output.links.get(4).unwrap().target.value,
            "Project Guide.plumb#intro"
        );
        assert_eq!(
            output.links.get(4).unwrap().target_kind,
            LinkTarget::Anchor {
                path: Some("Project Guide.plumb".to_string()),
                fragment: "intro".to_string()
            }
        );
        assert_eq!(
            &source[output.links.get(5).unwrap().selection_range.clone()],
            "`*{external}"
        );
        assert_eq!(
            output.links.get(5).unwrap().target_kind,
            LinkTarget::External
        );
    }

    #[test]
    fn indexes_overlapping_event_containment_without_copying_links() {
        let parsed = parse(
            "`->{Before before.plumb}\n\n`- 10:00 {Outer `->{Outer outer.plumb}}\n `+ event\n `- 11:00 {Nested `->{Nested nested.plumb}}\n  `+ event\n\n`->{After after.plumb}\n",
        );
        assert!(parsed.is_valid(), "{:?}", parsed.diagnostics);
        let output = analyze_document(parsed.valid_syntax().unwrap());
        assert_eq!(output.links.len(), 4);
        assert_eq!(output.event_link_ranges().len(), 2);

        let outer = output.events.events.get(0).unwrap();
        let nested = output.events.events.get(1).unwrap();
        assert_eq!(
            output
                .links_contained_by_event(outer.range.start)
                .unwrap()
                .iter()
                .map(|link| link.target.value.as_str())
                .collect::<Vec<_>>(),
            ["outer.plumb", "nested.plumb"]
        );
        assert_eq!(
            output
                .links_contained_by_event(nested.range.start)
                .unwrap()
                .iter()
                .map(|link| link.target.value.as_str())
                .collect::<Vec<_>>(),
            ["nested.plumb"]
        );
        assert!(output.links_contained_by_event(usize::MAX).is_none());
        assert_eq!(
            std::mem::size_of::<EventLinkRange>(),
            3 * std::mem::size_of::<usize>()
        );
    }

    #[test]
    fn positional_link_ranges_map_utf8_and_escaped_delimiters() {
        let source = "`->{目标 目录/项].plumb#章节}\n";
        let parsed = plumb_syntax::parse(source);
        assert!(parsed.is_valid(), "{:?}", parsed.diagnostics);

        let output = analyze_document(
            parsed
                .valid_syntax()
                .expect("semantic analysis requires valid syntax"),
        );
        assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
        let link = &output.links.get(0).unwrap();
        assert_eq!(link.target.raw, "目录/项].plumb#章节");
        assert_eq!(link.target.value, "目录/项].plumb#章节");
        assert_eq!(&source[link.path_range.clone().unwrap()], "目录/项].plumb");
        assert_eq!(&source[link.fragment_range.clone().unwrap()], "章节");
    }

    #[test]
    fn associations_bind_all_elements_after_the_key_as_value() {
        let source = "`span{value `={key value extra}}\n";
        let parsed = plumb_syntax::parse(source);
        assert!(parsed.is_valid(), "{:?}", parsed.diagnostics);

        let output = analyze_document(
            parsed
                .valid_syntax()
                .expect("semantic analysis requires valid syntax"),
        );
        assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
        let Block::Parsed(block) = &parsed.syntax.blocks[0] else {
            panic!("expected parsed block");
        };
        let Inline::Group {
            mark: Some(_),
            content,
            ..
        } = &block.content.items[0]
        else {
            panic!("expected marked inline group");
        };
        assert_eq!(
            crate::inline_declarations(content).value("key"),
            Some("value extra")
        );
    }

    #[test]
    fn link_kind_is_not_a_standard_link() {
        let parsed = plumb_syntax::parse("`link{generic `={to other.plumb#target}}\n");
        assert!(parsed.is_valid(), "{:?}", parsed.diagnostics);

        let output = analyze_document(
            parsed
                .valid_syntax()
                .expect("semantic analysis requires valid syntax"),
        );
        assert!(output.links.is_empty());
    }

    #[test]
    fn recognizes_inline_verbatim_links_without_normalizing_the_target() {
        let source = "Visit `->\"https://example.test/a%20b\" or `->\"https://[::1]/\".\n";
        let parsed = parse(source);
        assert!(parsed.is_valid(), "{:?}", parsed.diagnostics);

        let output = analyze_document(
            parsed
                .valid_syntax()
                .expect("semantic analysis requires valid syntax"),
        );
        assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
        assert_eq!(output.links.len(), 2);
        assert_eq!(
            output.links.get(0).unwrap().target.value,
            "https://example.test/a%20b"
        );
        assert_eq!(
            output.links.get(0).unwrap().target.raw,
            "https://example.test/a%20b"
        );
        assert_eq!(
            output.links.get(0).unwrap().target_kind,
            LinkTarget::External
        );
        assert_eq!(output.links.get(1).unwrap().target.value, "https://[::1]/");
    }

    #[test]
    fn recognizes_relative_verbatim_link_targets() {
        let source = "`->\"other.plumb\"\n`->\"other notes.plumb#section\"\n`->\"../assets/a b.pdf\"\n`->\"../assets/100% done?.pdf\"\n`->\"#local\"\n";
        let parsed = parse(source);
        assert!(parsed.is_valid(), "{:?}", parsed.diagnostics);

        let output = analyze_document(
            parsed
                .valid_syntax()
                .expect("semantic analysis requires valid syntax"),
        );
        assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
        assert_eq!(output.links.len(), 5);
        assert!(output
            .links
            .iter()
            .all(|link| matches!(link.spelling, LinkSpelling::Verbatim { .. })));
        assert_eq!(
            output.links.get(0).unwrap().target_kind,
            LinkTarget::Document {
                path: "other.plumb".to_string()
            }
        );
        assert_eq!(
            output.links.get(1).unwrap().target_kind,
            LinkTarget::Anchor {
                path: Some("other notes.plumb".to_string()),
                fragment: "section".to_string()
            }
        );
        assert_eq!(
            output.links.get(2).unwrap().target_kind,
            LinkTarget::File {
                path: "../assets/a b.pdf".to_string()
            }
        );
        assert_eq!(
            &parsed.source[output.links.get(1).unwrap().fragment_range.clone().unwrap()],
            "section"
        );
        assert_eq!(
            output.links.get(3).unwrap().target_kind,
            LinkTarget::File {
                path: "../assets/100% done?.pdf".to_string()
            }
        );
        assert_eq!(
            output.links.get(4).unwrap().target_kind,
            LinkTarget::Anchor {
                path: None,
                fragment: "local".to_string()
            }
        );
    }

    #[test]
    fn recognizes_standard_images_and_diagnoses_invalid_sources() {
        let source = "`->{{Alt `*{text}} `\"static/图 像(100%).png\" `@{figure} `+{wide} `={loading lazy} `+{embed}}\n`->{{} `\"https://example.test/a.png\" `+{embed}}\n`->{`+{embed}}\n`->{Empty `\"\" `+{embed}}\n`->{{Invalid URI} `\"https://example.test/bad path.png\" `+{embed}}\n`->{{Invalid path} `\"bad\\path.png\" `+{embed}}\n";
        let parsed = parse(source);
        assert!(parsed.is_valid(), "{:?}", parsed.diagnostics);

        let output = analyze_document(
            parsed
                .valid_syntax()
                .expect("semantic analysis requires valid syntax"),
        );
        assert_eq!(output.embeds.len(), 2);
        assert_eq!(
            output.embeds.get(0).unwrap().source.value,
            "static/图 像(100%).png"
        );
        assert_eq!(
            output.embeds.get(0).unwrap().target_kind,
            EmbedTarget::File {
                path: "static/图 像(100%).png".to_string()
            }
        );
        assert_eq!(
            output.embeds.get(1).unwrap().target_kind,
            EmbedTarget::External
        );
        assert_eq!(
            output
                .diagnostics
                .iter()
                .map(|diagnostic| diagnostic.code)
                .collect::<Vec<_>>(),
            [
                "embed.missing-source",
                "embed.missing-source",
                "embed.invalid-source",
                "embed.invalid-source"
            ]
        );
    }

    #[test]
    fn recognizes_video_embeds_and_diagnoses_invalid_sources() {
        let source = "`->{Demo `\"static/demo video.mp4\" `@{demo} `+{wide} `+{embed}}\n`->{Remote `\"https://example.test/demo.mp4\" `+{embed}}\n`->{`+{embed}}\n`->{Empty `\"\" `+{embed}}\n`->{{Invalid URI} `\"https://example.test/bad path.mp4\" `+{embed}}\n`->{{Invalid path} `\"bad\\path.mp4\" `+{embed}}\n";
        let parsed = parse(source);
        assert!(parsed.is_valid(), "{:?}", parsed.diagnostics);

        let output = analyze_document(
            parsed
                .valid_syntax()
                .expect("semantic analysis requires valid syntax"),
        );
        assert_eq!(output.embeds.len(), 2);
        assert_eq!(
            output.embeds.get(0).unwrap().source.value,
            "static/demo video.mp4"
        );
        assert_eq!(
            output.embeds.get(0).unwrap().target_kind,
            EmbedTarget::File {
                path: "static/demo video.mp4".to_string()
            }
        );
        assert_eq!(
            output.embeds.get(1).unwrap().target_kind,
            EmbedTarget::External
        );
        assert_eq!(
            output
                .diagnostics
                .iter()
                .map(|diagnostic| diagnostic.code)
                .collect::<Vec<_>>(),
            [
                "embed.missing-source",
                "embed.missing-source",
                "embed.invalid-source",
                "embed.invalid-source"
            ]
        );
    }

    #[test]
    fn diagnoses_invalid_derived_link_targets_and_ignores_arrow_facets() {
        let source = "`->\"\"\n`->\"https://example.test/bad path\"\n`->\"https://example.test/%zz\"\n`->\"doc.plumb#one#two\"\n`span{text `+{->}}\n\n`note head\n `+ ->\n\n`()\n `+ ->\n\n `\"\n  raw\n";
        let parsed = parse(source);
        assert!(parsed.is_valid(), "{:?}", parsed.diagnostics);

        let output = analyze_document(
            parsed
                .valid_syntax()
                .expect("semantic analysis requires valid syntax"),
        );
        assert!(output.links.is_empty());
        let codes = output
            .diagnostics
            .iter()
            .map(|diagnostic| diagnostic.code)
            .collect::<Vec<_>>();
        assert_eq!(
            codes,
            [
                "link.invalid-target",
                "link.invalid-target",
                "link.invalid-target",
                "link.invalid-target",
            ]
        );
    }

    #[test]
    fn incremental_anchor_index_shares_topology_but_projects_current_offsets() {
        let source = "`node First\n `@ first\n\n`node Second\n `@ second\n";
        let previous = parse(source);
        let old = analyze_document(previous.valid_syntax().unwrap());
        let old_second = old.anchors_named("second");
        let updated = source.replace("First", "Longer first title");
        let revision = parse_incremental(&previous, updated.clone());
        let output = analyze_document_incremental(
            revision.document.valid_syntax().unwrap(),
            &old,
            &DocumentChange {
                old_range: revision.old_reparsed_range,
                new_range: revision.reparsed_range,
            },
        );
        assert!(Arc::ptr_eq(
            &old.root.anchor_index,
            &output.root.anchor_index
        ));
        let fresh = analyze_document(parse(updated).valid_syntax().unwrap());
        assert_eq!(
            output.anchors_named("second"),
            fresh.anchors_named("second")
        );
        assert_ne!(output.anchors_named("second"), old_second);
        assert_eq!(old.anchors_named("second"), old_second);
    }

    #[test]
    fn incremental_anchor_index_keeps_old_snapshot_and_rebuilds_changed_ids() {
        let source = "`node First\n `@ old\n\n`node Second\n `@ tail\n";
        let previous = parse(source);
        let old_output = analyze_document(previous.valid_syntax().unwrap());
        let old_tail = old_output.anchors_named("tail");
        assert_eq!(old_output.anchors_named("old").len(), 1);
        let updated = source.replace("old", "new-long-id");
        let current = plumb_syntax::parse_incremental(&previous, updated.clone());
        let output = analyze_document_incremental(
            current.document.valid_syntax().unwrap(),
            &old_output,
            &DocumentChange {
                old_range: current.old_reparsed_range,
                new_range: current.reparsed_range,
            },
        );
        let fresh = analyze_document(parse(updated).valid_syntax().unwrap());
        assert!(output.root.anchor_index.get().is_none());
        for id in ["old", "new-long-id", "tail"] {
            assert_eq!(output.anchors_named(id), fresh.anchors_named(id));
        }
        assert_eq!(old_output.anchors_named("tail"), old_tail);
        assert_eq!(old_output.anchors_named("old").len(), 1);
        assert!(old_output.anchors_named("new-long-id").is_empty());
        assert!(output.anchors_named("tail")[0].range.start > old_tail[0].range.start);
    }

    #[test]
    fn anchor_id_index_preserves_duplicate_order_and_revision_ranges() {
        let body = "`node First\n `@ same\n\n`node Second\n `@ same\n\n`node Third\n `@ unique\n";
        for source in [body.to_owned(), format!("Prelude\n\n{body}")] {
            let parsed = parse(&source);
            let output = analyze_document(parsed.valid_syntax().unwrap());
            assert!(output.root.anchor_index.get().is_none());
            for id in ["same", "unique", "missing", "same"] {
                let expected = output
                    .anchors()
                    .iter()
                    .filter(|anchor| anchor.id.value == id)
                    .collect::<Vec<_>>();
                assert_eq!(output.anchors_named(id), expected);
            }
            assert_eq!(output.anchors_named("same").len(), 2);
            assert!(output.root.anchor_index.get().is_some());
        }
    }

    #[test]
    fn duplicate_ids_are_semantic_diagnostics() {
        let parsed = parse("`node One\n  `@ same\n\n`other Two\n  `@ same\n");
        assert!(parsed.is_valid());
        let output = analyze_document(
            parsed
                .valid_syntax()
                .expect("semantic analysis requires valid syntax"),
        );
        assert_eq!(
            output.diagnostics.get(0).unwrap().code,
            "anchor.duplicate-id"
        );
    }
}

/// A malformed declaration is an unavailable owner input, not an absent one.
fn declaration_barriers(shard: &plumb_syntax::GreenShard) -> Vec<Range<usize>> {
    let excluded = shard.excluded_regions();
    if excluded.is_empty() {
        return Vec::new();
    }
    let mut barriers = Vec::new();
    let mut blocks = shard.parsed().syntax.blocks.iter().collect::<Vec<_>>();
    while let Some(block) = blocks.pop() {
        if block.children().iter().any(|child| {
            crate::is_document_declaration(child)
                && excluded
                    .iter()
                    .any(|range| range.start < child.range().end && child.range().start < range.end)
        }) {
            barriers.push(block.range().clone());
        } else {
            blocks.extend(block.children());
        }
    }
    barriers.sort_by_key(|range| range.start);
    barriers
}

#[cfg(test)]
mod regional_tests {
    use super::*;

    fn regions(source: &str) -> DocumentOutput {
        analyze_green_regions(Arc::new(plumb_syntax::GreenDocument::parse(source)), None)
    }

    #[test]
    fn invalid_subtrees_do_not_hide_healthy_events_or_publish_recovered_arguments() {
        let source = "`= date 2026-10-03\n`= timezone +08:00\n`# Parent\n `- 09:00--10:00 中文项\n  `+ event\n `- 10:00--11:00 {broken\n  `+ event\n  `- 11:00--12:00 Hidden\n   `+ event\n `- 12:00--13:00 Healthy\n  `+ event\n";
        let output = regions(source);
        assert!(!output.syntax().is_valid());
        let events = output.events().events.iter().collect::<Vec<_>>();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].title, "中文项");
        assert_eq!(events[1].title, "Healthy");
        assert!(events.iter().all(|event| event.accounting_valid));
        assert!(output.syntax().valid_syntax().is_none());
    }

    #[test]
    fn malformed_declaration_blocks_owner_and_descendants_without_default_fallback() {
        let source = "`= date 2026-10-03\n`= timezone +08:00\n`# Parent\n `= timezone {broken\n `- 09:00--10:00 Hidden\n  `+ event\n`- 12:00--13:00 Healthy\n `+ event\n";
        let output = regions(source);
        let events = output.events().events.iter().collect::<Vec<_>>();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].title, "Healthy");
        assert!(events[0].accounting_valid);
    }

    #[test]
    fn malformed_root_context_does_not_hide_independent_absolute_events() {
        let source = "`= date {broken\n`= date 2026-10-03\n`= timezone +08:00\n`- 09:00--10:00 Invalid\n `+ event\n`- 2026-10-03T12:00:00Z--13:00 Independent\n `+ event\n";
        let output = regions(source);
        let events = output.events().events.iter().collect::<Vec<_>>();
        assert_eq!(events.len(), 2);
        assert!(!events[0].accounting_valid);
        assert!(events[1].accounting_valid);
        assert!(output
            .events()
            .diagnostics
            .iter()
            .any(|d| d.code == "event.invalid-date"));
    }

    #[test]
    fn invalid_title_has_diagnostics_and_cannot_contribute_time() {
        let output = regions("`- 2026-10-03T09:00:00Z--10:00 {}\n `+ event\n");
        assert!(!output.events().events.get(0).unwrap().accounting_valid);
        assert!(output
            .events()
            .diagnostics
            .iter()
            .any(|d| d.code == "event.missing-title"));
    }

    #[test]
    fn invalid_root_task_declaration_does_not_add_depth_to_healthy_tasks() {
        let output = regions("`+ task\n`= title {broken\n`- Healthy\n `+ task\n");
        assert!(output.tasks().document_task().is_none());
        assert_eq!(output.tasks().tasks.len(), 1);
        assert_eq!(output.tasks().tasks.get(0).unwrap().depth, 0);
    }

    #[test]
    fn invalid_categories_have_local_diagnostics_without_workspace_policy() {
        let output = regions("`= event-category {}\n`- 2026-10-03T09:00:00Z--10:00 Work\n `+ event\n `= event-category {}\n");
        assert_eq!(
            output
                .diagnostics()
                .iter()
                .filter(|d| d.code == "event.invalid-category")
                .count(),
            1
        );
        assert_eq!(
            output
                .metadata()
                .diagnostics
                .iter()
                .filter(|d| d.code == "event.invalid-category")
                .count(),
            1
        );
    }

    #[test]
    fn regional_incremental_analysis_matches_cold_and_reuses_healthy_shards() {
        let source = "`- 2026-10-03T09:00:00Z--10:00 First\n `+ event\n`- 2026-10-03T10:00:00Z--11:00 Second\n `+ event\n";
        let mut previous = regions(source);
        for replacement in ["{broken", "{different", "Fixed"] {
            let next = format!("{source}\n{replacement}\n");
            let parsed = previous.syntax().reparse(next.clone());
            let change = DocumentChange {
                old_range: parsed.old_reparsed_range,
                new_range: parsed.reparsed_range,
            };
            let incremental =
                analyze_green_regions(Arc::new(parsed.document), Some((&previous, &change)));
            assert_eq!(incremental, regions(&next));
            assert!(incremental.root.tree.cache_hits >= 1);
            previous = incremental;
        }
    }
}
