use std::ops::Range;

use plumb_edit::render_authored_text_arguments;
use plumb_syntax::{Block, GreenDocument, Inline, InlineContent, ParsedBlock, ParsedDocument};
use crate::declarations::{AttrItem, AttrValue, Attributes};

use crate::document::has_uri_scheme;
use crate::{parse_task_reference_target, TaskReferenceTarget};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkCompletionContext {
    SingleArgumentPath {
        replace: Range<usize>,
        query: String,
        suffix: String,
    },
    Path {
        replace: Range<usize>,
        query: String,
        parsed: bool,
    },
    VerbatimPath {
        replace: Range<usize>,
        envelope: Range<usize>,
        quote_count: usize,
        suffix: String,
        query: String,
    },
    Anchor {
        path: String,
        replace: Range<usize>,
        query: String,
    },
    VerbatimAnchor {
        path: String,
        replace: Range<usize>,
        query: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbedCompletionContext {
    pub replace: Range<usize>,
    pub query: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskDependencyCompletionContext {
    pub id_replace: Option<Range<usize>>,
    pub replace: Range<usize>,
    pub query: String,
    pub task_range: Range<usize>,
    pub existing: Vec<TaskReferenceTarget>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventTitleCompletionContext {
    pub replace: Range<usize>,
    pub query: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CitationCompletionContext {
    pub replace: Range<usize>,
    pub query: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConstructCompletionContext {
    Citation { replace: Range<usize> },
    TaskEventLink { replace: Range<usize> },
    ParsedLink { replace: Range<usize> },
    VerbatimLink { replace: Range<usize> },
}

pub fn citation_completion_context(
    document: &ParsedDocument,
    offset: usize,
) -> Option<CitationCompletionContext> {
    if offset > document.source.len() || !document.source.is_char_boundary(offset) {
        return None;
    }
    let start = document.source[..offset].rfind("`cite{")? + "`cite{".len();
    if document.source[start..offset].contains(['}', '\n', '\r', '`']) {
        return None;
    }
    Some(CitationCompletionContext {
        replace: start..offset,
        query: document.source[start..offset].to_string(),
    })
}

pub fn green_citation_completion_context(
    document: &GreenDocument,
    offset: usize,
) -> Option<CitationCompletionContext> {
    green_completion_context(
        document,
        offset,
        citation_completion_context,
        |context, delta| {
            shift_range(&mut context.replace, delta);
        },
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttributeCompletion {
    pub label: &'static str,
    pub new_text: String,
    pub detail: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttributeCompletionContext {
    pub replace: Range<usize>,
    pub completions: Vec<AttributeCompletion>,
}

pub fn attribute_completion_context(
    document: &ParsedDocument,
    offset: usize,
) -> Option<AttributeCompletionContext> {
    let mut context = local_attribute_completion_context(document, offset)?;
    if let Some((_, prefix)) = root_category_context(&document.syntax.blocks, &document.source, offset) {
        push_document_task_completions(&mut context, prefix, document.syntax.blocks.iter().map(|block| (block, 0, document)));
    }
    Some(context)
}

fn local_attribute_completion_context(
    document: &ParsedDocument,
    offset: usize,
) -> Option<AttributeCompletionContext> {
    if offset > document.source.len() || !document.source.is_char_boundary(offset) {
        return None;
    }
    let mut context = root_category_context(&document.syntax.blocks, &document.source, offset)
        .map(|(context, _)| context)
        .or_else(|| attribute_context_in_blocks(&document.syntax.blocks, &document.source, offset));
    if let Some(tags) = crate::tags::attribute_context(document, offset) {
        if let Some(context) = &mut context {
            if context.replace == tags.replace {
                context.completions.extend(tags.completions);
            }
        } else {
            context = Some(tags);
        }
    }
    context
}

pub fn green_attribute_completion_context(
    document: &GreenDocument,
    offset: usize,
) -> Option<AttributeCompletionContext> {
    let mut context = green_completion_context(
        document,
        offset,
        local_attribute_completion_context,
        |context, delta| shift_range(&mut context.replace, delta),
    )?;
    let shard = document.shard_at(offset)?;
    let local = offset.checked_sub(shard.offset())?;
    if let Some((_, prefix)) = root_category_context(&shard.shard().parsed().syntax.blocks,
        &shard.shard().parsed().source, local)
    {
        push_document_task_completions(&mut context, prefix, document.shards().flat_map(|view| {
            let parsed = view.shard().parsed();
            let start = view.offset();
            parsed.syntax.blocks.iter().map(move |block| (block, start, parsed))
        }));
        let duplicate = document.shards().any(|view| {
            view.shard().parsed().syntax.blocks.iter().any(|block| {
                category_declaration(block) && match block {
                    Block::Parsed(block) => block.range.start + view.offset() != context.replace.start,
                    _ => false,
                }
            })
        });
        if duplicate {
            context
                .completions
                .retain(|item| item.label != "event-category");
        }
    }
    if shard.shard().parsed().syntax.blocks.iter().any(|block| block.range().start + shard.offset() == context.replace.start)
        && document.shards().any(|view| view.shard().parsed().syntax.blocks.iter().any(|block|
            matches!(block, Block::Parsed(b) if b.range.start + view.offset() != context.replace.start && crate::tags::is_tags_property(b)))) {
        context.completions.retain(|item| item.label != "tags");
    }
    Some(context)
}

fn category_declaration(block: &Block) -> bool {
    let Block::Parsed(block) = block else { return false; };
    block.mark.as_ref().is_some_and(|mark| mark.marker == "=")
        && crate::owner_semantic_view(&block.content).positional.first()
            .is_some_and(|element| element.plain_text() == "event-category")
}

fn root_category_context<'a>(blocks: &[Block], source: &'a str, offset: usize) -> Option<(AttributeCompletionContext, &'a str)> {
    for block in blocks {
        let Block::Parsed(declaration) = block else { continue; };
        if declaration.mark.as_ref().is_none_or(|mark| mark.marker != "=")
            || !declaration.children.is_empty() || offset < declaration.range.start
            || offset > declaration.content.range.end { continue; }
        let view = crate::owner_semantic_view(&declaration.content);
        if view.positional.len() > 1 { continue; }
        let start = view.positional.first().map_or(declaration.content.range.end, |item| item.range.start);
        let query = source.get(start..offset)?;
        if query.chars().any(char::is_whitespace) { continue; }
        let duplicate = blocks.iter().any(|other| !std::ptr::eq(other, block) && category_declaration(other));
        let mut completions = Vec::new();
        push_block_pair_completion(&mut completions, !duplicate && "event-category".starts_with(query),
            "event-category", "agenda accounting category");
        return Some((AttributeCompletionContext { replace: declaration.range.start..offset, completions }, query));
    }
    None
}

fn push_document_task_completions<'a>(
    context: &mut AttributeCompletionContext,
    prefix: &str,
    roots: impl Iterator<Item = (&'a Block, usize, &'a ParsedDocument)>,
) {
    let mut candidates = task_attribute_pairs().map(|(key, detail)| {
        (key, detail, key != "recur" && key.starts_with(prefix))
    });
    if !candidates.iter().any(|(_, _, include)| *include) {
        return;
    }
    let mut document_task = false;
    for (block, offset, parsed) in roots {
        let range = block.range();
        if !document_task && crate::declarations::is_facet(block, "task") {
            document_task = !parsed.diagnostics.iter().any(|diagnostic| {
                diagnostic.severity == plumb_syntax::DiagnosticSeverity::Error
                    && range.start <= diagnostic.range.start
                    && diagnostic.range.start < range.end
            });
        }
        let Block::Parsed(declaration) = block else { continue; };
        if range.start + offset == context.replace.start
            || declaration.mark.as_ref().is_none_or(|mark| mark.marker != "=")
        {
            continue;
        }
        let Some((key, _, _)) = crate::metadata::direct_property_parts(declaration) else {
            continue;
        };
        for (name, _, include) in &mut candidates {
            if key == *name {
                *include = false;
            }
        }
    }
    if document_task {
        for (key, detail, include) in candidates {
            push_block_pair_completion(&mut context.completions, include, key, detail);
        }
    }
}

fn attribute_context_in_blocks(
    blocks: &[Block],
    source: &str,
    offset: usize,
) -> Option<AttributeCompletionContext> {
    for block in blocks {
        match block {
            Block::Verbatim(_) => {}
            Block::Parsed(block) => {
                if let Some(context) = direct_block_attribute_context(block, source, offset) {
                    return Some(context);
                }
                if let Some(context) = attribute_context_in_inlines(&block.content, source, offset)
                {
                    return Some(context);
                }
                if let Some(context) = attribute_context_in_blocks(&block.children, source, offset)
                {
                    return Some(context);
                }
            }
        }
    }
    None
}

fn direct_block_attribute_context(
    owner: &ParsedBlock,
    source: &str,
    offset: usize,
) -> Option<AttributeCompletionContext> {
    let owner_mark = owner.mark.as_ref()?;
    let owner_attrs = crate::block_declarations(owner);
    for child in &owner.children {
        let Block::Parsed(declaration) = child else {
            continue;
        };
        let Some(declaration_mark) = declaration.mark.as_ref() else {
            continue;
        };
        if !declaration.children.is_empty()
            || !matches!(declaration_mark.marker.as_str(), "@" | "+" | "=")
            || offset < declaration.range.start
            || offset > declaration.content.range.end
        {
            continue;
        }

        if let Some(context) =
            direct_block_value_context(owner_mark.marker.as_str(), declaration, source, offset)
        {
            return Some(context);
        }

        let view = crate::owner_semantic_view(&declaration.content);
        if view.positional.len() > 1 {
            continue;
        }
        let query_start = view
            .positional
            .first()
            .map_or(declaration.content.range.end, |element| element.range.start);
        if offset < query_start {
            continue;
        }
        let query = &source[query_start..offset];
        if query.chars().any(char::is_whitespace) {
            continue;
        }
        let mut completions = Vec::new();
        match declaration_mark.marker.as_str() {
            "@" if query.is_empty() && owner_attrs.id().is_none() => {
                completions.push(AttributeCompletion {
                    label: "id",
                    new_text: "`@ ".to_string(),
                    detail: "explicit id",
                });
            }
            "=" => {
                let existing = |key: &str| {
                    owner_attrs
                        .items
                        .iter()
                        .any(|item| matches!(item, AttrItem::Pair { key: existing, .. } if existing == key))
                };
                if matches!(owner_mark.marker.as_str(), "-" | "." | "#") {
                    let duplicate = owner.children.iter().any(|child| {
                        category_declaration(child) && match child {
                            Block::Parsed(block) => block.range.start != declaration.range.start,
                            _ => false,
                        }
                    });
                    push_block_pair_completion(&mut completions, !duplicate,
                        "event-category", "agenda accounting category");
                }
                match crate::item_facet(owner) {
                    crate::ItemFacet::Task => {
                        for (key, detail) in task_attribute_pairs() {
                            push_block_pair_completion(
                                &mut completions,
                                !existing(key),
                                key,
                                detail,
                            );
                        }
                    }
                    crate::ItemFacet::Event => {
                        for (key, detail) in event_attribute_pairs() {
                            push_block_pair_completion(
                                &mut completions,
                                !existing(key),
                                key,
                                detail,
                            );
                        }
                    }
                    _ => {}
                }
                completions.retain(|candidate| candidate.label.starts_with(query));
            }
            _ => {}
        }
        return Some(AttributeCompletionContext {
            replace: declaration.range.start..offset,
            completions,
        });
    }
    None
}

fn direct_block_value_context(
    owner_marker: &str,
    declaration: &ParsedBlock,
    source: &str,
    offset: usize,
) -> Option<AttributeCompletionContext> {
    if owner_marker != "$" || declaration.mark.as_ref()?.marker != "=" {
        return None;
    }
    let view = crate::owner_semantic_view(&declaration.content);
    let arguments = view.split_first()?;
    let [value] = arguments.rest else {
        return None;
    };
    let key = arguments.first;
    let [Inline::Text { text: key, .. }] = key.items.as_slice() else {
        return None;
    };
    let [Inline::Text { range, .. }] = value.items.as_slice() else {
        return None;
    };
    if key != "language" || offset < range.start || offset > range.end {
        return None;
    }
    let query = &source[range.start..offset];
    "tex"
        .starts_with(query)
        .then_some(AttributeCompletionContext {
            replace: range.clone(),
            completions: vec![AttributeCompletion {
                label: "tex",
                new_text: "tex".to_string(),
                detail: "standard TeX math language",
            }],
        })
}

fn push_block_pair_completion(
    candidates: &mut Vec<AttributeCompletion>,
    include: bool,
    key: &'static str,
    detail: &'static str,
) {
    if !include {
        return;
    }
    let value = match key {
        "created" | "due" | "wait" | "recur" | "prev" | "depends" | "date" | "timezone"
        | "tasks" | "language" | "event-category" => "",
        "priority" => "0",
        _ => return,
    };
    let arguments = render_authored_text_arguments(&[key, value]);
    candidates.push(AttributeCompletion {
        label: key,
        new_text: format!("`= {arguments}"),
        detail,
    });
}

fn task_attribute_pairs() -> [(&'static str, &'static str); 7] {
    [
        ("created", "task creation datetime"),
        ("due", "task due datetime"),
        ("wait", "task wait datetime"),
        ("recur", "task recurrence"),
        ("prev", "previous task reference"),
        ("depends", "task dependencies"),
        ("priority", "task priority"),
    ]
}

fn event_attribute_pairs() -> [(&'static str, &'static str); 3] {
    [
        ("date", "event date override"),
        ("timezone", "event timezone override"),
        ("tasks", "related task references"),
    ]
}

fn attribute_context_in_inlines(
    content: &InlineContent,
    source: &str,
    offset: usize,
) -> Option<AttributeCompletionContext> {
    for inline in &content.items {
        match inline {
            Inline::Group { mark, content, .. } => {
                if let Some(mark) = mark {
                    if let Some(context) = inline_member_attribute_context(
                        &mark.marker,
                        content,
                        &crate::inline_declarations(content),
                        source,
                        offset,
                    ) {
                        return Some(context);
                    }
                }
                if let Some(context) = attribute_context_in_inlines(content, source, offset) {
                    return Some(context);
                }
            }
            Inline::Verbatim { .. } => {}
            Inline::Text { .. } | Inline::Space { .. } | Inline::SoftBreak { .. } => {}
        }
    }
    None
}

fn inline_member_attribute_context(
    owner_kind: &str,
    content: &InlineContent,
    attrs: &Attributes,
    source: &str,
    offset: usize,
) -> Option<AttributeCompletionContext> {
    for inline in &content.items {
        let Inline::Group {
            range,
            mark: Some(mark),
            content: declaration,
            ..
        } = inline
        else {
            continue;
        };
        if offset < range.start || offset > range.end || mark.marker != "=" {
            continue;
        }
        let view = crate::owner_semantic_view(declaration);
        if let Some(arguments) = view.split_first() {
            if let [value] = arguments.rest {
                let key = arguments.first;
                let value_range = value.range.clone();
                if owner_kind == "$"
                    && key.plain_text() == "language"
                    && value_range.start <= offset
                    && offset <= value_range.end
                {
                    let query = &source[value_range.start..offset];
                    if "tex".starts_with(query) {
                        return Some(AttributeCompletionContext {
                            replace: value_range,
                            completions: vec![AttributeCompletion {
                                label: "tex",
                                new_text: "tex".to_string(),
                                detail: "standard TeX math language",
                            }],
                        });
                    }
                }
                continue;
            } else if !arguments.rest.is_empty() {
                continue;
            }
        }
        let [key] = view.positional.as_slice() else {
            continue;
        };
        let key_range = key.range.clone();
        if offset < key_range.start || offset > key_range.end {
            continue;
        }
        let query = &source[key_range.start..offset];
        let candidate = match owner_kind {
            "$" if attrs.value("language").is_none() && "language".starts_with(query) => {
                AttributeCompletion {
                    label: "language",
                    new_text: "`={language {}}".to_string(),
                    detail: "raw content language",
                }
            }
            _ => continue,
        };
        return Some(AttributeCompletionContext {
            replace: range.clone(),
            completions: vec![candidate],
        });
    }
    None
}

pub fn construct_completion_context(
    document: &ParsedDocument,
    offset: usize,
) -> Option<ConstructCompletionContext> {
    let source = &document.source;
    if offset == 0 || offset > source.len() || !source.is_char_boundary(offset) {
        return None;
    }
    let introducer = source[..offset]
        .char_indices()
        .rev()
        .find_map(|(index, character)| (character == '`').then_some(index))?;
    let prefix = &source[introducer..offset];
    let marker_prefix = prefix.strip_prefix('`')?;
    let verbatim_link_opener = marker_prefix == "->\"";
    if source[..introducer].ends_with('`')
        || (!verbatim_link_opener && blocks_contain_verbatim(&document.syntax.blocks, introducer))
        || document.diagnostics.iter().any(|diagnostic| {
            diagnostic.code == "syntax.unclosed-verbatim"
                && diagnostic.range.start < introducer
                && introducer <= diagnostic.range.end
        })
        || blocks_attributes_contain(&document.syntax.blocks, introducer)
    {
        return None;
    }
    let replace = introducer..offset;
    let line_start = source[..introducer]
        .rfind('\n')
        .map_or(0, |index| index + 1);
    let block_position = source[line_start..introducer]
        .chars()
        .all(|character| character == ' ');
    if marker_prefix.is_empty() {
        return None;
    }
    if "cite".starts_with(marker_prefix) {
        Some(ConstructCompletionContext::Citation { replace })
    } else {
        match marker_prefix {
            "-" if block_position => Some(ConstructCompletionContext::TaskEventLink { replace }),
            "-" | "->" => Some(ConstructCompletionContext::ParsedLink { replace }),
            "->\"" => Some(ConstructCompletionContext::VerbatimLink { replace }),
            _ => None,
        }
    }
}

pub fn green_construct_completion_context(
    document: &GreenDocument,
    offset: usize,
) -> Option<ConstructCompletionContext> {
    green_completion_context(
        document,
        offset,
        construct_completion_context,
        |context, delta| {
            let replace = match context {
                ConstructCompletionContext::Citation { replace }
                | ConstructCompletionContext::TaskEventLink { replace }
                | ConstructCompletionContext::ParsedLink { replace }
                | ConstructCompletionContext::VerbatimLink { replace } => replace,
            };
            shift_range(replace, delta);
        },
    )
}

pub fn event_title_completion_context(
    document: &ParsedDocument,
    offset: usize,
) -> Option<EventTitleCompletionContext> {
    if offset > document.source.len() || !document.source.is_char_boundary(offset) {
        return None;
    }
    event_title_context_in_blocks(&document.syntax.blocks, &document.source, offset)
}

pub fn green_event_title_completion_context(
    document: &GreenDocument,
    offset: usize,
) -> Option<EventTitleCompletionContext> {
    green_completion_context(
        document,
        offset,
        event_title_completion_context,
        |context, delta| {
            shift_range(&mut context.replace, delta);
        },
    )
}

fn event_title_context_in_blocks(
    blocks: &[Block],
    source: &str,
    offset: usize,
) -> Option<EventTitleCompletionContext> {
    for block in blocks {
        let Block::Parsed(block) = block else {
            continue;
        };
        if crate::item_facet(block) == crate::ItemFacet::Event
            && offset == block.content.range.end
        {
            let view = crate::owner_semantic_view(&block.content);
            let arguments = view.split_first()?;
            if arguments.rest.is_empty() || arguments.rest_has_declarations() {
                return None;
            }
            let title_content = arguments.rest_content()?;
            let title = title_content.items.as_slice();
            if title
                .iter()
                .any(|inline| !matches!(inline, Inline::Text { .. } | Inline::Space { .. }))
            {
                return None;
            }
            let replace_start = title
                .first()
                .map_or(offset, |inline| inline_range(inline).start);
            let query = source.get(replace_start..offset)?.to_string();
            if query.contains(['\n', '\r']) {
                return None;
            }
            return Some(EventTitleCompletionContext {
                replace: replace_start..offset,
                query,
            });
        }
        if let Some(context) = event_title_context_in_blocks(&block.children, source, offset) {
            return Some(context);
        }
    }
    None
}

fn inline_range(inline: &Inline) -> &Range<usize> {
    match inline {
        Inline::Text { range, .. }
        | Inline::Space { range, .. }
        | Inline::SoftBreak { range }
        | Inline::Group { range, .. }
        | Inline::Verbatim { range, .. } => range,
    }
}

pub fn task_dependency_completion_context(
    document: &ParsedDocument,
    offset: usize,
) -> Option<TaskDependencyCompletionContext> {
    if offset > document.source.len() || !document.source.is_char_boundary(offset) {
        return None;
    }
    if let Some(valid) = document.valid_syntax() {
        if let Some(context) = task_reference_record_context(&document.source, offset, &crate::analyze_tasks(valid)) {
            return Some(context);
        }
    }
    task_dependency_context_in_blocks(&document.syntax.blocks, &document.source, offset)
}

pub fn green_task_dependency_completion_context(
    document: &GreenDocument,
    offset: usize,
) -> Option<TaskDependencyCompletionContext> {
    if offset > document.source().len() || !document.source().is_char_boundary(offset) {
        return None;
    }
    if let Some(valid) = document.valid_syntax() {
        if let Some(context) = task_reference_record_context(document.source(), offset, &crate::analyze_green_tasks(valid)) {
            return Some(context);
        }
    }
    green_completion_context(
        document,
        offset,
        task_dependency_completion_context,
        |context, delta| {
            shift_range(&mut context.replace, delta);
            if let Some(range) = &mut context.id_replace { shift_range(range, delta); }
            shift_range(&mut context.task_range, delta);
        },
    )
}

fn task_reference_record_context(
    source: &str,
    offset: usize,
    tasks: &crate::TaskOutput,
) -> Option<TaskDependencyCompletionContext> {
    for task in tasks.tasks.iter() {
        let references = task.depends.iter().chain(task.prev_reference.iter()).collect::<Vec<_>>();
        let current = references.iter().find(|reference| reference.range.start <= offset && offset <= reference.range.end);
        let Some(current) = current else { continue; };
        // Invalid structural declarations are not reference text to replace.
        if source[current.range.clone()].contains('\n') { continue; }
        let id_replace = current.id_range.clone().filter(|range| range.start <= offset && offset <= range.end);
        let query = if let Some(range) = &id_replace {
            let path = match &current.target {
                TaskReferenceTarget::External { path, .. } => path.as_str(),
                _ => "",
            };
            format!("{path}#{}", &source[range.start..offset])
        } else { source[current.range.start..offset].to_owned() };
        return Some(TaskDependencyCompletionContext {
            id_replace,
            replace: current.range.clone(),
            query,
            task_range: task.range.clone(),
            existing: references.iter().filter(|reference| reference.range != current.range)
                .map(|reference| reference.target.clone()).collect(),
        });
    }
    None
}

fn task_dependency_context_in_blocks(
    blocks: &[Block],
    source: &str,
    offset: usize,
) -> Option<TaskDependencyCompletionContext> {
    for block in blocks {
        let Block::Parsed(block) = block else {
            continue;
        };
        if block.mark.is_some() {
            if crate::item_facet(block) == crate::ItemFacet::Task {
                let attrs = crate::block_declarations(block);
                let value = attrs.items.iter().find_map(|item| match item {
                    AttrItem::Pair { key, value, .. } if key == "depends" => Some(value),
                    _ => None,
                });
                if let Some(value) = value {
                    if let Some(context) =
                        task_dependency_context(source, offset, value, block.range.clone())
                    {
                        return Some(context);
                    }
                }
            }
        }
        if let Some(context) = task_dependency_context_in_blocks(&block.children, source, offset) {
            return Some(context);
        }
    }
    None
}

fn task_dependency_context(
    source: &str,
    offset: usize,
    value: &AttrValue,
    task_range: Range<usize>,
) -> Option<TaskDependencyCompletionContext> {
    let delimited = source.as_bytes().get(value.range.start) == Some(&b'"');
    let content_start = value.range.start + usize::from(delimited);
    let content_end =
        if delimited && source.as_bytes().get(value.range.end.saturating_sub(1)) == Some(&b'"') {
            value.range.end - 1
        } else {
            value.range.end
        };
    let content_range = content_start..content_end;
    if offset < content_range.start || offset > content_range.end {
        return None;
    }
    if source[content_range.clone()].contains('\\') {
        return None;
    }
    let tokens = task_dependency_tokens(source, content_range.clone());
    let current = tokens
        .iter()
        .find(|(_, range)| range.start <= offset && offset <= range.end);
    let replace = if let Some((_, range)) = current {
        range.clone()
    } else {
        let start = tokens
            .iter()
            .filter(|(_, range)| range.end <= offset)
            .map(|(_, range)| range.end)
            .max()
            .unwrap_or(content_range.start);
        let start = source[start..offset]
            .char_indices()
            .find(|(_, character)| !character.is_whitespace())
            .map_or(offset, |(relative, _)| start + relative);
        start..offset
    };
    let query = source[replace.start..offset].to_string();
    let current_range = current.map(|(_, range)| range.clone());
    let existing = tokens
        .iter()
        .filter(|(_, range)| Some(range.clone()) != current_range)
        .map(|(token, _)| parse_task_reference_target(token))
        .collect();
    Some(TaskDependencyCompletionContext {
        id_replace: query.rfind('#').map(|separator| replace.start + separator + 1..replace.end),
        replace,
        query,
        task_range,
        existing,
    })
}

fn task_dependency_tokens(source: &str, range: Range<usize>) -> Vec<(&str, Range<usize>)> {
    let value = &source[range.clone()];
    let mut output = Vec::new();
    let mut cursor = 0;
    while cursor < value.len() {
        cursor += value[cursor..]
            .chars()
            .take_while(|character| character.is_whitespace())
            .map(char::len_utf8)
            .sum::<usize>();
        if cursor == value.len() {
            break;
        }
        let start = cursor;
        let id_start = if value[start..].starts_with('#') {
            start + 1
        } else if let Some(separator) = value[start..]
            .find(".plumb#")
            .filter(|separator| !value[start..start + separator].contains('#'))
        {
            start + separator + ".plumb#".len()
        } else {
            start
        };
        let end = value[id_start..]
            .find(char::is_whitespace)
            .map_or(value.len(), |relative| id_start + relative);
        output.push((&value[start..end], range.start + start..range.start + end));
        cursor = end;
    }
    output
}

pub fn link_completion_context(
    document: &ParsedDocument,
    offset: usize,
) -> Option<LinkCompletionContext> {
    let source = &document.source;
    if offset > source.len() || !source.is_char_boundary(offset) {
        return None;
    }
    if let Some(context) = verbatim_link_completion_context(document, offset) {
        return Some(context);
    }
    if verbatim_at(document, offset) {
        return None;
    }
    let (_, content) = find_marked_group(&document.syntax.blocks, offset, "->")?;
    positional_link_completion_context(source, content, offset)
}

fn positional_target(
    source: &str,
    content: &InlineContent,
    offset: usize,
) -> Option<(InlineContent, bool)> {
    let view = crate::owner_semantic_view(content);
    if offset < content.range.start || offset > content.range.end {
        return None;
    }
    if content.items.iter().any(|inline| {
        crate::is_inline_declaration(inline) && plumb_syntax::inline_range(inline).contains(&offset)
    }) {
        return None;
    }
    Some(match view.split_first() {
        None => (InlineContent::from_items(offset..offset, vec![]), true),
        Some(arguments) if arguments.rest.is_empty() => {
            if offset > arguments.first.range.end {
                if !source[arguments.first.range.end..offset]
                    .chars()
                    .all(|c| c == ' ')
                {
                    return None;
                }
                (InlineContent::from_items(offset..offset, vec![]), false)
            } else {
                (arguments.first.clone(), true)
            }
        }
        Some(arguments) => {
            if arguments.rest_has_declarations() {
                return None;
            }
            (arguments.rest_content()?, false)
        }
    })
}

fn positional_link_completion_context(
    source: &str,
    content: &InlineContent,
    offset: usize,
) -> Option<LinkCompletionContext> {
    let (mut target, mut single_argument) = positional_target(source, content, offset)?;
    while let [Inline::Group {
        mark: None,
        content: inner,
        ..
    }] = target.items.as_slice()
    {
        target = inner.clone();
        single_argument = false;
    }
    let (value_start, value_end) = (target.range.start, target.range.end);
    if offset < value_start || offset > value_end {
        return None;
    }
    let mut pending = target.items.iter().collect::<Vec<_>>();
    while let Some(inline) = pending.pop() {
        if crate::is_inline_declaration(inline) {
            return None;
        }
        if let Inline::Group { content, .. } = inline {
            pending.extend(content.items.iter());
        }
    }
    let decoded = crate::document::stringify_target(source, &target);
    let value = decoded
        .as_ref()
        .map_or("", |decoded| decoded.value.as_str());
    let prefix_end = decoded
        .as_ref()
        .map_or(0, |decoded| decoded.decoded_offset(offset));
    let query = value.get(..prefix_end)?;
    if query.chars().any(char::is_control) {
        return None;
    }
    if let Some((path, fragment)) = query.split_once('#') {
        let fragment_start = decoded
            .as_ref()?
            .source_range(path.len() + 1..path.len() + 1)?
            .start;
        Some(LinkCompletionContext::Anchor {
            path: path.to_string(),
            replace: fragment_start..value_end,
            query: fragment.to_string(),
        })
    } else {
        let separator = value.find('#');
        let path_end = separator.map_or(value_end, |index| {
            decoded
                .as_ref()
                .unwrap()
                .source_range(index..index)
                .unwrap()
                .start
        });
        if single_argument {
            return Some(LinkCompletionContext::SingleArgumentPath {
                replace: value_start..value_end,
                query: query.to_string(),
                suffix: separator.map_or_else(String::new, |index| value[index..].to_string()),
            });
        }
        Some(LinkCompletionContext::Path {
            replace: value_start..path_end,
            query: query.to_string(),
            parsed: true,
        })
    }
}

pub fn green_link_completion_context(
    document: &GreenDocument,
    offset: usize,
) -> Option<LinkCompletionContext> {
    green_completion_context(
        document,
        offset,
        link_completion_context,
        |context, delta| match context {
            LinkCompletionContext::SingleArgumentPath { replace, .. }
            | LinkCompletionContext::Path { replace, .. }
            | LinkCompletionContext::Anchor { replace, .. }
            | LinkCompletionContext::VerbatimAnchor { replace, .. } => {
                shift_range(replace, delta);
            }
            LinkCompletionContext::VerbatimPath {
                replace, envelope, ..
            } => {
                shift_range(replace, delta);
                shift_range(envelope, delta);
            }
        },
    )
}

fn find_marked_group<'a>(
    blocks: &'a [Block],
    offset: usize,
    marker: &str,
) -> Option<(Range<usize>, &'a InlineContent)> {
    for block in blocks {
        let Block::Parsed(block) = block else {
            continue;
        };
        if let Some(found) = find_marked_group_in_content(&block.content, offset, marker) {
            return Some(found);
        }
        if let Some(found) = find_marked_group(&block.children, offset, marker) {
            return Some(found);
        }
    }
    None
}

fn find_marked_group_in_content<'a>(
    content: &'a InlineContent,
    offset: usize,
    marker: &str,
) -> Option<(Range<usize>, &'a InlineContent)> {
    for inline in &content.items {
        let Inline::Group {
            range,
            mark,
            content,
        } = inline
        else {
            continue;
        };
        if range.start <= offset && offset <= range.end {
            let matches = match marker {
                "embed" => {
                    mark.as_ref().is_some_and(|mark| mark.marker == "->")
                        && crate::has_embed_facet(content)
                }
                "->" => {
                    mark.as_ref().is_some_and(|mark| mark.marker == marker)
                        && !crate::has_embed_facet(content)
                }
                _ => mark.as_ref().is_some_and(|mark| mark.marker == marker),
            };
            if matches {
                return Some((range.clone(), content));
            }
            if let Some(found) = find_marked_group_in_content(content, offset, marker) {
                return Some(found);
            }
        }
    }
    None
}

pub fn embed_completion_context(
    document: &ParsedDocument,
    offset: usize,
) -> Option<EmbedCompletionContext> {
    resource_completion_context(document, offset, "embed")
}

pub fn green_embed_completion_context(
    document: &GreenDocument,
    offset: usize,
) -> Option<EmbedCompletionContext> {
    green_completion_context(
        document,
        offset,
        embed_completion_context,
        |context, delta| {
            shift_range(&mut context.replace, delta);
        },
    )
}

fn green_completion_context<T>(
    document: &GreenDocument,
    offset: usize,
    query: fn(&ParsedDocument, usize) -> Option<T>,
    shift: impl FnOnce(&mut T, usize),
) -> Option<T> {
    let shard = document.shard_at(offset)?;
    let mut context = query(shard.shard().parsed(), offset.checked_sub(shard.offset())?)?;
    shift(&mut context, shard.offset());
    Some(context)
}

fn shift_range(range: &mut Range<usize>, delta: usize) {
    range.start += delta;
    range.end += delta;
}

fn resource_completion_context(
    document: &ParsedDocument,
    offset: usize,
    kind: &str,
) -> Option<EmbedCompletionContext> {
    let source = &document.source;
    if offset > source.len() || !source.is_char_boundary(offset) {
        return None;
    }
    let (_, owner) = find_marked_group(&document.syntax.blocks, offset, kind)?;
    let (target, _) = positional_target(source, owner, offset)?;
    if offset < target.range.start || offset > target.range.end {
        return None;
    }
    let decoded = crate::document::stringify_target(source, &target);
    let prefix_end = decoded
        .as_ref()
        .map_or(0, |value| value.decoded_offset(offset));
    let value = decoded.as_ref().map_or("", |value| value.value.as_str());
    let query = value.get(..prefix_end)?;
    if query
        .chars()
        .any(|character| character.is_control() || character == '\\')
        || has_uri_scheme(query)
        || query.starts_with("//")
    {
        return None;
    }
    Some(EmbedCompletionContext {
        replace: target.range.clone(),
        query: query.to_string(),
    })
}

fn verbatim_link_completion_context(
    document: &ParsedDocument,
    offset: usize,
) -> Option<LinkCompletionContext> {
    blocks_find_verbatim_link(&document.source, &document.syntax.blocks, offset)
}

fn blocks_find_verbatim_link(
    source: &str,
    blocks: &[Block],
    offset: usize,
) -> Option<LinkCompletionContext> {
    blocks.iter().find_map(|block| match block {
        Block::Verbatim(_) => None,
        Block::Parsed(block) => inlines_find_verbatim_link(source, &block.content, offset)
            .or_else(|| blocks_find_verbatim_link(source, &block.children, offset)),
    })
}

fn inlines_find_verbatim_link(
    source: &str,
    content: &InlineContent,
    offset: usize,
) -> Option<LinkCompletionContext> {
    content.items.iter().find_map(|inline| match inline {
        Inline::Verbatim {
            range,
            mark,
            text_range,
            quote_count,
            ..
        } if text_range.start <= offset
            && offset <= text_range.end
            && mark.as_ref().is_some_and(|mark| mark.marker == "->") =>
        {
            let envelope_end = range.end;
            component_completion_context(
                source,
                text_range,
                range.start..envelope_end,
                *quote_count,
                offset,
            )
        }
        Inline::Group { content, .. } => inlines_find_verbatim_link(source, content, offset),
        Inline::Verbatim { .. }
        | Inline::Text { .. }
        | Inline::Space { .. }
        | Inline::SoftBreak { .. } => None,
    })
}

fn component_completion_context(
    source: &str,
    range: &Range<usize>,
    envelope: Range<usize>,
    quote_count: usize,
    offset: usize,
) -> Option<LinkCompletionContext> {
    let prefix = &source[range.start..offset];
    if prefix.chars().any(|character| character.is_control()) {
        return None;
    }
    if let Some((path, fragment)) = prefix.split_once('#') {
        let fragment_start = range.start + path.len() + 1;
        return Some(LinkCompletionContext::VerbatimAnchor {
            path: path.to_string(),
            replace: fragment_start..range.end,
            query: fragment.to_string(),
        });
    }
    let path_end = source[offset..range.end]
        .find('#')
        .map_or(range.end, |separator| offset + separator);
    Some(LinkCompletionContext::VerbatimPath {
        replace: range.start..path_end,
        envelope,
        quote_count,
        suffix: source[path_end..range.end].to_string(),
        query: prefix.to_string(),
    })
}

fn verbatim_at(document: &ParsedDocument, offset: usize) -> bool {
    if document.diagnostics.iter().any(|diagnostic| {
        diagnostic.code == "syntax.unclosed-verbatim"
            && diagnostic.range.start <= offset
            && offset <= diagnostic.range.end
    }) {
        return true;
    }
    blocks_contain_verbatim(&document.syntax.blocks, offset)
}

fn blocks_contain_verbatim(blocks: &[Block], offset: usize) -> bool {
    blocks.iter().any(|block| match block {
        Block::Verbatim(block) => block.text_range.contains(&offset),
        Block::Parsed(block) => {
            inlines_contain_verbatim(&block.content, offset)
                || blocks_contain_verbatim(&block.children, offset)
        }
    })
}

fn blocks_attributes_contain(blocks: &[Block], offset: usize) -> bool {
    blocks.iter().any(|block| match block {
        Block::Verbatim(_) => false,
        Block::Parsed(block) => {
            (block.mark.is_some()
                && crate::block_declarations(block)
                    .range
                    .as_ref()
                    .is_some_and(|range| range.contains(&offset)))
                || inlines_attributes_contain(&block.content, offset)
                || blocks_attributes_contain(&block.children, offset)
        }
    })
}

fn inlines_attributes_contain(content: &InlineContent, offset: usize) -> bool {
    content.items.iter().any(|inline| match inline {
        Inline::Group { mark, content, .. } => {
            (mark.is_some()
                && crate::inline_declarations(content)
                    .range
                    .as_ref()
                    .is_some_and(|range| range.contains(&offset)))
                || inlines_attributes_contain(content, offset)
        }
        // Raw owners have no declarations.
        Inline::Verbatim { .. } => false,
        Inline::Text { .. } | Inline::Space { .. } | Inline::SoftBreak { .. } => false,
    })
}

fn inlines_contain_verbatim(content: &InlineContent, offset: usize) -> bool {
    content.items.iter().any(|inline| match inline {
        Inline::Verbatim { text_range, .. } => {
            text_range.start <= offset && offset <= text_range.end
        }
        Inline::Group { content, .. } => inlines_contain_verbatim(content, offset),
        Inline::Text { .. } | Inline::Space { .. } | Inline::SoftBreak { .. } => false,
    })
}

#[cfg(test)]
mod tests {
    use plumb_syntax::parse;

    use super::*;

    #[test]
    fn classifies_construct_completion_by_source_context() {
        let block = parse("`");
        assert_eq!(construct_completion_context(&block, 1), None);
        let nested = parse("  `");
        assert_eq!(construct_completion_context(&nested, 3), None);
        let inline = parse("Text `");
        assert_eq!(construct_completion_context(&inline, 6), None);

        for prefix in ["`t", "`ta", "`task", "`e", "`ev", "`event"] {
            let source = format!(
                "`- something\n\n `+ task\n\n `= created 2026-08-09T10:55:24+08:00\n\n{prefix}\n"
            );
            let parsed = parse(&source);
            assert_eq!(construct_completion_context(&parsed, source.len()), None);
        }
        for source in ["`span{x `={key value}}`-", "`\"raw\"`-"] {
            let parsed = parse(source);
            let start = source.rfind('`').unwrap();
            assert_eq!(
                construct_completion_context(&parsed, source.len()),
                Some(ConstructCompletionContext::ParsedLink {
                    replace: start..source.len()
                })
            );
        }
        let after_verbatim = "`rust\"\n raw\n\n`t\n";
        let parsed = parse(after_verbatim);
        assert_eq!(
            construct_completion_context(&parsed, after_verbatim.len()),
            None
        );

        for source in ["`-", "  `-"] {
            let parsed = parse(source);
            let start = source.rfind('`').unwrap();
            assert_eq!(
                construct_completion_context(&parsed, source.len()),
                Some(ConstructCompletionContext::TaskEventLink {
                    replace: start..source.len()
                })
            );
        }
        for source in ["`->", "Text `-", "Text `->"] {
            let parsed = parse(source);
            let start = source.rfind('`').unwrap();
            assert_eq!(
                construct_completion_context(&parsed, source.len()),
                Some(ConstructCompletionContext::ParsedLink {
                    replace: start..source.len()
                })
            );
        }
        let block_legacy_link = parse("`[");
        assert_eq!(construct_completion_context(&block_legacy_link, 2), None);
        let old_link = parse("Text [\n");
        assert_eq!(
            construct_completion_context(&old_link, old_link.source.len()),
            None
        );
        let link = parse("Text `->{");
        assert_eq!(construct_completion_context(&link, link.source.len()), None);
        let verbatim_link = parse("Text `->\"");
        assert_eq!(
            construct_completion_context(&verbatim_link, verbatim_link.source.len()),
            Some(ConstructCompletionContext::VerbatimLink { replace: 5..9 })
        );
        for source in ["Text `t", "Text `e", "`tx", "`eventual"] {
            let parsed = parse(source);
            assert_eq!(construct_completion_context(&parsed, source.len()), None);
        }
        for source in ["Text `c", "Text `ci", "Text `cit", "Text `cite"] {
            let parsed = parse(source);
            let start = source.rfind('`').unwrap();
            assert_eq!(
                construct_completion_context(&parsed, source.len()),
                Some(ConstructCompletionContext::Citation {
                    replace: start..source.len()
                })
            );
        }
        assert_eq!(
            construct_completion_context(&parse("`ci"), 3),
            Some(ConstructCompletionContext::Citation { replace: 0..3 })
        );

        let escaped = parse("Text ``");
        assert_eq!(construct_completion_context(&escaped, 7), None);
        let verbatim = parse("`\"[raw ` content]\"");
        let verbatim_offset = verbatim.source.find("` content").unwrap() + 1;
        assert_eq!(
            construct_completion_context(&verbatim, verbatim_offset),
            None
        );
        let attribute = parse("`node Head\n\n `= key ``\n");
        let attribute_offset = attribute.source.rfind("``").unwrap() + 1;
        assert_eq!(
            construct_completion_context(&attribute, attribute_offset),
            None
        );
    }

    #[test]
    fn identifies_recovered_citation_id_completion() {
        let recovered = parse("See `cite{smi");
        assert_eq!(
            citation_completion_context(&recovered, recovered.source.len()),
            Some(CitationCompletionContext {
                replace: 10..13,
                query: "smi".to_string(),
            })
        );
        let complete = parse("See `cite{smith2004}.\n");
        assert_eq!(
            citation_completion_context(&complete, 13),
            Some(CitationCompletionContext {
                replace: 10..13,
                query: "smi".to_string(),
            })
        );
    }

    #[test]
    fn locates_plain_event_title_completion_at_head_end() {
        let source = "`- 09:00 rela\n\n `+ event\n".to_string();
        let cursor = source.find("rela").unwrap() + "rela".len();
        assert_eq!(
            event_title_completion_context(&parse(&source), cursor),
            Some(EventTitleCompletionContext {
                replace: source.find("rela").unwrap()..cursor,
                query: "rela".to_string(),
            })
        );

        let (empty, cursor) = strip_cursor("`- 09:00|\n\n `+ event\n");
        assert_eq!(event_title_completion_context(&parse(&empty), cursor), None);

        for marked in [
            "`event 09:00|\n",
            "`event 09:00 `*{relax}|\n",
            "`event 09:00 re|lax\n",
            "`task {09:00 relax}|\n",
        ] {
            let (source, cursor) = strip_cursor(marked);
            assert_eq!(
                event_title_completion_context(&parse(&source), cursor),
                None
            );
        }
    }

    #[test]
    fn document_task_property_completion_shares_item_candidates_across_shards() {
        for (marked, expected) in [
            ("`= pri|\n\nBody\n\n`+ task\n", Some("`= priority 0")),
            ("`+ task\n\nBody\n\n`= priority|\n", Some("`= priority 0")),
            ("`+ task\n\n`- Item\n `= priority 9\n\n`= pri|\n", Some("`= priority 0")),
            ("`= pri|\n\n`+ task\n\n`= priority 9\n", None),
            ("`+ task\n\n`= priority\n `- 9\n\n`= pri|\n", None),
            ("`+ task\n\n`= dep|\n", Some("`= depends ")),
            ("`+ task\n\n`= rec|\n", None),
            ("`- Item\n `+ task\n\n`= pri|\n", None),
            ("`+ task\n `- Invalid facet child\n\n`= pri|\n", None),
        ] {
            let (source, cursor) = strip_cursor(marked);
            let context = attribute_completion_context(&parse(&source), cursor).unwrap();
            assert_eq!(
                Some(context.clone()),
                green_attribute_completion_context(&GreenDocument::parse(&source), cursor),
                "{marked}"
            );
            let edits = context.completions.iter().map(|item| item.new_text.as_str()).collect::<Vec<_>>();
            assert_eq!(edits, expected.into_iter().collect::<Vec<_>>(), "{marked}");
            assert_eq!(&source[context.replace][..2], "`=");
        }
    }

    #[test]
    fn category_key_completion_supports_document_and_all_list_owners() {
        for prefix in ["", "event-c"] {
            for owner in ["", "`- Ordinary\n ", "`. Ordered\n ", "`- Task\n `+ task\n ", "`- 08:00 Event\n `+ event\n "] {
                let (source, cursor) = strip_cursor(&format!("Prelude\n\n{owner}`= {prefix}|\n"));
                let context = attribute_completion_context(&parse(&source), cursor).unwrap();
                assert_eq!(Some(context.clone()), green_attribute_completion_context(&GreenDocument::parse(&source), cursor));
                let item = context.completions.iter().find(|item| item.label == "event-category").unwrap();
                assert_eq!(item.new_text, "`= event-category ");
                let mut applied = source.clone();
                applied.replace_range(context.replace, &format!("{}work", item.new_text));
                assert!(parse(&applied).valid_syntax().is_some());
            }
        }
    }

    #[test]
    fn category_completion_suppresses_duplicates_across_root_shards_but_not_nested_owners() {
        for marked in [
            "`= event-category work\n\nBody\n\n`= event-c|\n",
            "`= event-c|\n\nBody\n\n`= event-category\n `- work\n",
            "`- Item\n `= event-category\n  `- work\n `= event-c|\n",
            "`- Item\n `= event-category work\n `= event-c|\n",
            "`node Generic\n `= event-c|\n",
            "`= event-category wo|rk\n",
        ] {
            let (source, cursor) = strip_cursor(marked);
            let context = attribute_completion_context(&parse(&source), cursor);
            assert_eq!(context, green_attribute_completion_context(&GreenDocument::parse(&source), cursor));
            assert!(!context.is_some_and(|context| context.completions.iter().any(|item| item.label == "event-category")), "{source}");
        }
        let (source, cursor) = strip_cursor("`- Item\n `= event-category work\n\n`= event-c|\n");
        let context = green_attribute_completion_context(&GreenDocument::parse(&source), cursor).unwrap();
        assert!(context.completions.iter().any(|item| item.label == "event-category"));
    }

    #[test]
    fn completes_standard_attributes_from_recovered_owner_context() {
        let (task, cursor) = strip_cursor("`- Work\n\n `+ task\n\n `= created now\n `= pr|\n");
        let context = attribute_completion_context(&parse(&task), cursor).unwrap();
        assert_eq!(context.replace, task.find("`= pr").unwrap()..cursor);
        assert_eq!(
            context
                .completions
                .iter()
                .map(|item| item.label)
                .collect::<Vec<_>>(),
            ["prev", "priority"]
        );
        assert_eq!(context.completions[1].new_text, "`= priority 0");
    }

    #[test]
    fn completes_direct_declaration_children_with_the_owners_ordinary_syntax() {
        let (task, cursor) = strip_cursor("`- Work\n\n `+ task\n\n `= pr|\n");
        let context = attribute_completion_context(&parse(&task), cursor).unwrap();
        assert_eq!(context.replace, task.find("`= pr").unwrap()..cursor);
        assert_eq!(
            context
                .completions
                .iter()
                .map(|item| (item.label, item.new_text.as_str()))
                .collect::<Vec<_>>(),
            [("prev", "`= prev "), ("priority", "`= priority 0")]
        );
    }

    #[test]
    fn document_reference_completion_uses_whole_grouped_and_structured_items() {
        for field in [
            "`= depends {Project Pl|an.plumb} {other.plumb}\n",
            "`= depends\n `+ Project Pl|an.plumb\n `+ other.plumb\n",
            "`= prev Project Pl|an.plumb\n",
        ] {
            let (source, cursor) = strip_cursor(&format!("Body.\n\n`+ task\n\n{field}"));
            let parsed = parse(&source);
            let green = GreenDocument::parse(&source);
            let context = task_dependency_completion_context(&parsed, cursor).unwrap();
            assert_eq!(Some(context.clone()), green_task_dependency_completion_context(&green, cursor));
            assert_eq!(context.task_range, 0..source.len());
            assert_eq!(context.query, "Project Pl");
            assert_eq!(&source[context.replace], "Project Plan.plumb");
            if field.contains("depends") {
                assert_eq!(context.existing, vec![TaskReferenceTarget::Document { path: "other.plumb".into() }]);
            }
        }
    }

    #[test]
    fn identifies_task_dependency_tokens_and_preserves_other_references() {
        let (source, cursor) = strip_cursor(
            "`- Review\n\n `+ task\n\n `@ review\n\n `= depends #done Project Plan.plumb#dr|aft #later\n",
        );
        let current_start = source.find("Project Plan.plumb#draft").unwrap();
        let context = task_dependency_completion_context(&parse(&source), cursor).unwrap();
        assert_eq!(
            context.replace,
            current_start..current_start + "Project Plan.plumb#draft".len()
        );
        assert_eq!(context.query, "Project Plan.plumb#dr");
        assert_eq!(
            context.existing,
            vec![
                TaskReferenceTarget::Internal {
                    id: "done".to_string()
                },
                TaskReferenceTarget::Internal {
                    id: "later".to_string()
                }
            ]
        );

        let (empty, cursor) = strip_cursor("`- Review\n\n `+ task\n\n `= depends #done |\n");
        assert_eq!(
            task_dependency_completion_context(&parse(&empty), cursor),
            None
        );

        let (non_task, cursor) = strip_cursor("`- Plain item\n\n `= depends #dr|aft\n");
        assert_eq!(
            task_dependency_completion_context(&parse(&non_task), cursor),
            None
        );

        let (recovered, cursor) = strip_cursor("`- Review\n\n `+ task\n\n `= depends #dr|aft\n");
        let context = task_dependency_completion_context(&parse(&recovered), cursor).unwrap();
        assert_eq!(context.query, "#dr");
        assert_eq!(&recovered[context.replace], "#draft");
    }

    #[test]
    fn suppresses_duplicate_attributes_and_completes_enum_values() {
        let (task, cursor) = strip_cursor("`- Work\n\n `+ task\n\n `= priority 2\n `= |\n");
        let context = attribute_completion_context(&parse(&task), cursor).unwrap();
        assert!(!context
            .completions
            .iter()
            .any(|item| item.label == "priority"));

        let (quoted, cursor) = strip_cursor("`- Work\n\n `+ task\n\n `= due 2026-|\n");
        assert_eq!(attribute_completion_context(&parse(&quoted), cursor), None);
    }

    #[test]
    fn link_completion_binds_empty_first_and_trailing_target_arguments() {
        for (input, query, single) in [
            ("`->{|}", "", true),
            ("`->{ta|}", "ta", true),
            ("`->{xxx |}", "", false),
            ("`->{xxx ta|}", "ta", false),
            ("`->{xxx Project Gu|}", "Project Gu", false),
            ("`->{{|}}", "", false),
            ("`->{{Project Gu|}}", "Project Gu", false),
            ("`->{{{Project Gu|}}}", "Project Gu", false),
            ("`->{{guide page} ta|}", "ta", false),
            ("`->{{中文`{指南|}}", "中文{指南", false),
            ("`->{xxx ta|", "ta", false),
            ("`->{{Project Gu|", "Project Gu", false),
        ] {
            let (source, cursor) = strip_cursor(input);
            let context = completion_context(&source, cursor).unwrap_or_else(|| panic!("{input}"));
            match context {
                LinkCompletionContext::SingleArgumentPath { query: actual, .. } => {
                    assert!(single, "{input}");
                    assert_eq!(actual, query, "{input}");
                }
                LinkCompletionContext::Path { query: actual, .. } => {
                    assert!(!single, "{input}");
                    assert_eq!(actual, query, "{input}");
                }
                other => panic!("{input}: {other:?}"),
            }
            let green = plumb_syntax::GreenDocument::parse(&source);
            assert_eq!(
                green_link_completion_context(&green, cursor),
                completion_context(&source, cursor)
            );
        }
    }

    #[test]
    fn finds_incomplete_path_and_anchor_contexts() {
        let label = "See `->{Usage";
        assert_eq!(
            completion_context(label, label.len()),
            Some(LinkCompletionContext::SingleArgumentPath {
                replace: 8..13,
                query: "Usage".to_string(),
                suffix: String::new(),
            })
        );
        let closed_label = "See `->{Usage}\n";
        assert_eq!(
            completion_context(closed_label, closed_label.len() - 2),
            Some(LinkCompletionContext::SingleArgumentPath {
                replace: 8..13,
                query: "Usage".to_string(),
                suffix: String::new(),
            })
        );
        let escaped = "See ``->{Usage";
        assert_eq!(completion_context(escaped, escaped.len()), None);
        let old_kind = "See `link{Usage";
        assert_eq!(completion_context(old_kind, old_kind.len()), None);
        let path = "See `->{x doc";
        let path_start = path.find("doc").unwrap();
        assert_eq!(
            completion_context(path, path.len()),
            Some(LinkCompletionContext::Path {
                replace: path_start..path.len(),
                query: "doc".to_string(),
                parsed: true,
            })
        );
        let anchor = "See `->{x doc.plumb#tar";
        let fragment_start = anchor.find("tar").unwrap();
        assert_eq!(
            completion_context(anchor, anchor.len()),
            Some(LinkCompletionContext::Anchor {
                path: "doc.plumb".to_string(),
                replace: fragment_start..anchor.len(),
                query: "tar".to_string(),
            })
        );
    }

    #[test]
    fn replaces_complete_target_components_around_the_cursor() {
        let (path, cursor) = strip_cursor("See `->{x do|c.plumb#target}\n");
        let value_start = path.find("doc.plumb").unwrap();
        let separator = path.find("#target").unwrap();
        assert_eq!(
            completion_context(&path, cursor),
            Some(LinkCompletionContext::Path {
                replace: value_start..separator,
                query: "do".to_string(),
                parsed: true,
            })
        );

        let (anchor, cursor) = strip_cursor("See `->{x doc.plumb#ta|rget}\n");
        let fragment_start = anchor.find("target").unwrap();
        assert_eq!(
            completion_context(&anchor, cursor),
            Some(LinkCompletionContext::Anchor {
                path: "doc.plumb".to_string(),
                replace: fragment_start..fragment_start + "target".len(),
                query: "ta".to_string(),
            })
        );

        let (empty, cursor) = strip_cursor("See `->{x {|}}\n");
        assert_eq!(
            completion_context(&empty, cursor),
            Some(LinkCompletionContext::Path {
                replace: cursor..cursor,
                query: String::new(),
                parsed: true,
            })
        );
    }

    #[test]
    fn ignores_link_like_text_inside_verbatim_payloads() {
        let closed = "`\"{raw `->{x doc|}}\"\n";
        let (closed, cursor) = strip_cursor(closed);
        assert_eq!(completion_context(&closed, cursor), None);

        let unclosed = "`\"raw `->{x doc|}";
        let (unclosed, cursor) = strip_cursor(unclosed);
        assert_eq!(completion_context(&unclosed, cursor), None);

        let block = "`text\"\n raw `->{x doc|}\n";
        let (block, cursor) = strip_cursor(block);
        assert_eq!(completion_context(&block, cursor), None);
    }

    #[test]
    fn completes_paths_and_anchors_inside_verbatim_links() {
        let (path, cursor) = strip_cursor("See `->\"do|c.plumb\"\n");
        let value_start = path.find("doc.plumb").unwrap();
        assert_eq!(
            completion_context(&path, cursor),
            Some(LinkCompletionContext::VerbatimPath {
                replace: value_start..value_start + "doc.plumb".len(),
                envelope: path.find('`').unwrap()..path.find('"').unwrap() + "\"doc.plumb\"".len(),
                quote_count: 1,
                suffix: String::new(),
                query: "do".to_string(),
            })
        );

        let (anchor, cursor) = strip_cursor("See `->\"doc.plumb#ta|rget\"\n");
        let fragment_start = anchor.find("target").unwrap();
        assert_eq!(
            completion_context(&anchor, cursor),
            Some(LinkCompletionContext::VerbatimAnchor {
                path: "doc.plumb".to_string(),
                replace: fragment_start..fragment_start + "target".len(),
                query: "ta".to_string(),
            })
        );

        let (ordinary, cursor) = strip_cursor("See `\"doc.pl|umb\"\n");
        assert_eq!(completion_context(&ordinary, cursor), None);
    }

    #[test]
    fn does_not_guess_that_unmarked_verbatim_is_a_link() {
        let incomplete = "See `\"do";
        assert_eq!(completion_context(incomplete, incomplete.len()), None);

        let closed_code = "See `\"doc\"";
        assert_eq!(completion_context(closed_code, closed_code.len() - 1), None);
        let empty = "See `\"[]\"";
        assert_eq!(completion_context(empty, empty.len() - 1), None);
    }

    #[test]
    fn completes_embed_positional_targets_in_valid_and_recovered_documents() {
        let (valid, cursor) = strip_cursor("`->{Alt static/im|age.png `+{embed}}\n");
        let value_start = valid.find("static/image.png").unwrap();
        assert_eq!(
            embed_completion(&valid, cursor),
            Some(EmbedCompletionContext {
                replace: value_start..value_start + "static/image.png".len(),
                query: "static/im".to_string(),
            })
        );

        let (recovered, cursor) = strip_cursor("`->{`+{embed} Alt static/im|");
        assert_eq!(
            embed_completion(&recovered, cursor),
            Some(EmbedCompletionContext {
                replace: recovered.find("static/im").unwrap()..cursor,
                query: "static/im".to_string(),
            })
        );

        let (external, cursor) =
            strip_cursor("`->{Alt `\"https:|//example.test/a.png\" `+{embed}}\n");
        assert_eq!(embed_completion(&external, cursor), None);

        let (literal_path, cursor) = strip_cursor("`->{Alt static/a#b?quote\"| `+{embed}}\n");
        let value_start = literal_path.find("static/a#b?quote\"").unwrap();
        assert_eq!(
            embed_completion(&literal_path, cursor),
            Some(EmbedCompletionContext {
                replace: value_start..value_start + "static/a#b?quote\"".len(),
                query: "static/a#b?quote\"".to_string(),
            })
        );
    }

    #[test]
    fn completes_video_embed_positional_targets() {
        let (file, cursor) = strip_cursor("`->{Demo static/de|mo.mp4 `+{embed}}\n");
        let value_start = file.find("static/demo.mp4").unwrap();
        assert_eq!(
            embed_completion_context(&parse(&file), cursor),
            Some(EmbedCompletionContext {
                replace: value_start..value_start + "static/demo.mp4".len(),
                query: "static/de".to_string(),
            })
        );
        assert_eq!(link_completion_context(&parse(&file), cursor), None);
    }

    #[test]
    fn green_completion_contexts_match_materialized_queries_in_later_shards() {
        for marked in [
            "Prelude\n\nSee `cite{pap|}.\n",
            "Prelude\n\n`-|\n",
            "Prelude\n\nSee `->{guide guide.pl|umb}.\n",
            "Prelude\n\n`->{Alt `\"static/i|mg.png\" `+{embed}}\n",
            "Prelude\n\n`->{Demo `\"static/d|emo.mp4\" `+{embed}}\n",
            "Prelude\n\n`- Task\n `+ task\n `= depends Project.plumb#ta|rget\n",
            "Prelude\n\n`- 2026-09-05T09:00:00Z Event ti|tle\n `+ event\n",
            "Prelude\n\n`- Task\n `+ task\n `= pri|\n",
        ] {
            let (source, cursor) = strip_cursor(marked);
            let parsed = parse(&source);
            let green = GreenDocument::parse(&source);
            assert_eq!(
                green_citation_completion_context(&green, cursor),
                citation_completion_context(&parsed, cursor),
                "citation: {source:?}"
            );
            assert_eq!(
                green_construct_completion_context(&green, cursor),
                construct_completion_context(&parsed, cursor),
                "construct: {source:?}"
            );
            assert_eq!(
                green_link_completion_context(&green, cursor),
                link_completion_context(&parsed, cursor),
                "link: {source:?}"
            );
            assert_eq!(
                green_embed_completion_context(&green, cursor),
                embed_completion_context(&parsed, cursor),
                "embed: {source:?}"
            );
            assert_eq!(
                green_task_dependency_completion_context(&green, cursor),
                task_dependency_completion_context(&parsed, cursor),
                "task dependency: {source:?}"
            );
            assert_eq!(
                green_event_title_completion_context(&green, cursor),
                event_title_completion_context(&parsed, cursor),
                "event title: {source:?}"
            );
            assert_eq!(
                green_attribute_completion_context(&green, cursor),
                attribute_completion_context(&parsed, cursor),
                "attribute: {source:?}"
            );
        }
    }

    fn completion_context(source: &str, offset: usize) -> Option<LinkCompletionContext> {
        link_completion_context(&parse(source), offset)
    }

    fn embed_completion(source: &str, offset: usize) -> Option<EmbedCompletionContext> {
        embed_completion_context(&parse(source), offset)
    }

    fn strip_cursor(source: &str) -> (String, usize) {
        let offset = source.rfind('|').unwrap();
        let mut source = source.to_string();
        source.remove(offset);
        (source, offset)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventCategoryCompletionContext {
    pub replace: Range<usize>,
    pub query: String,
}

pub fn event_category_completion_context(
    document: &ParsedDocument,
    offset: usize,
) -> Option<EventCategoryCompletionContext> {
    fn value(
        content: &InlineContent,
        source: &str,
        start: usize,
        offset: usize,
    ) -> Option<EventCategoryCompletionContext> {
        let end = content.range.end.max(start);
        if offset < start || offset > end || !source.is_char_boundary(offset) {
            return None;
        }
        let prefix = source.get(start..offset)?;
        let start = start + prefix.len() - prefix.trim_start_matches(' ').len();
        let prefix = source.get(start..offset)?;
        if prefix.contains(['\n', '\r']) {
            return None;
        }
        Some(EventCategoryCompletionContext {
            replace: start..end,
            query: prefix.to_owned(),
        })
    }
    fn visit(
        blocks: &[Block],
        source: &str,
        offset: usize,
        eligible: bool,
    ) -> Option<EventCategoryCompletionContext> {
        for block in blocks {
            let Block::Parsed(block) = block else {
                continue;
            };
            if eligible
                && block.mark.as_ref().is_some_and(|m| m.marker == "=")
                && crate::owner_semantic_view(&block.content)
                    .positional
                    .first()
                    .is_some_and(|e| e.plain_text() == "event-category")
            {
                if block.children.is_empty() {
                    if let Some((replace, query)) =
                        crate::tags::inline_value_completion(&block.content, source, offset)
                    {
                        return Some(EventCategoryCompletionContext { replace, query });
                    }
                } else {
                    for child in &block.children {
                        if let Block::Parsed(item) = child {
                            if item.mark.as_ref().is_some_and(|m| m.marker == "-")
                                && item.children.is_empty()
                            {
                                if let Some(context) =
                                    value(&item.content, source, item.content.range.start, offset)
                                {
                                    return Some(context);
                                }
                            }
                        }
                    }
                }
            }
            let eligible = block
                .mark
                .as_ref()
                .is_some_and(|m| matches!(m.marker.as_str(), "-" | "." | "#"));
            if let Some(context) = visit(&block.children, source, offset, eligible) {
                return Some(context);
            }
        }
        None
    }
    visit(&document.syntax.blocks, &document.source, offset, true)
}

pub fn green_event_category_completion_context(
    document: &GreenDocument,
    offset: usize,
) -> Option<EventCategoryCompletionContext> {
    green_completion_context(
        document,
        offset,
        event_category_completion_context,
        |context, delta| shift_range(&mut context.replace, delta),
    )
}

#[cfg(test)]
mod category_value_tests {
    use super::*;
    #[test]
    fn category_values_replace_whole_scalar_or_list_value_in_supported_owners() {
        for input in [
            "`= event-category wo|rk",
            "`= event-category |",
            "`- Item\n `= event-category wo|rk",
            "`. Item\n `= event-category\n  `- wo|rk",
            "`# Heading\n\n`= event-category wo|rk",
        ] {
            let offset = input.find('|').unwrap();
            let source = input.replace('|', "");
            let parsed = plumb_syntax::parse(&source);
            let context = event_category_completion_context(&parsed, offset).unwrap();
            assert_eq!(context.query, if input.contains("wo|") { "wo" } else { "" });
            assert_eq!(
                &source[context.replace.clone()],
                if input.contains("wo|") { "work" } else { "" }
            );
            let green = GreenDocument::parse(&source);
            assert_eq!(
                green_event_category_completion_context(&green, offset),
                Some(context)
            );
        }
        let source = "`box Item\n `= event-category wo";
        assert!(
            event_category_completion_context(&plumb_syntax::parse(source), source.len()).is_none()
        );
    }
}
