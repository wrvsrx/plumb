use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Read};
use std::process::ExitCode;

use plumb_semantics::{
    analyze_document, is_document_declaration, owner_semantic_view, CitationRecordView,
    DocumentOutput, InlineStyleKind, LinkSpelling, ListGroup, ListKind, MetadataBlock,
    MetadataEntry, MetadataValue, TableRecord, TaskState,
};
use plumb_semantics::{block_declarations, inline_declarations, AttrItem, Attributes};
use plumb_syntax::{parse, Block, Inline, InlineContent, ParsedBlock};
use serde_json::{json, Map, Value};

pub fn run_cli(args: impl IntoIterator<Item = OsString>) -> ExitCode {
    let mut args = args.into_iter().skip(1);
    let path = args.next();
    if args.next().is_some() {
        eprintln!("plumb export: expected at most one input path");
        return ExitCode::from(2);
    }
    let input = match read_input(path.as_deref()) {
        Ok(input) => input,
        Err(error) => {
            eprintln!("plumb export: {error}");
            return ExitCode::FAILURE;
        }
    };
    match export(&input) {
        Ok(document) => {
            println!("{document}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("plumb export: {error}");
            ExitCode::FAILURE
        }
    }
}

fn read_input(path: Option<&OsStr>) -> Result<String, String> {
    match path {
        Some(path) => fs::read_to_string(path)
            .map_err(|error| format!("cannot read {}: {error}", path.to_string_lossy())),
        None => {
            let mut input = String::new();
            io::stdin()
                .read_to_string(&mut input)
                .map_err(|error| format!("cannot read stdin: {error}"))?;
            Ok(input)
        }
    }
}

pub fn export(source: &str) -> Result<Value, String> {
    let parsed = parse(source);
    let Some(valid) = parsed.valid_syntax() else {
        let summary = parsed
            .diagnostics
            .iter()
            .map(|diagnostic| {
                format!(
                    "{} at bytes {}..{}: {}",
                    diagnostic.code,
                    diagnostic.range.start,
                    diagnostic.range.end,
                    diagnostic.message
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        return Err(format!("document has syntax errors:\n{summary}"));
    };
    let analysis = analyze_document(valid);
    let render = Render::normal(&analysis);
    let metadata = lower_metadata(analysis.metadata().metadata.as_ref(), render)?;
    Ok(json!({
        "pandoc-api-version": [1, 23, 1],
        "meta": metadata,
        "blocks": lower_document_blocks(&parsed.syntax.blocks, render),
    }))
}

/// Render a document or one owner's detail from the caller's parsed revision.
/// The title and body are separate regions so adapters can insert facet controls
/// without flattening rich content or reparsing a source slice out of context.
pub fn export_detail(
    parsed: &plumb_syntax::ParsedDocument,
    analysis: &DocumentOutput,
    start: Option<usize>,
) -> Result<Value, String> {
    export_detail_with(parsed, start, Render::normal(analysis))
}

/// Like [`export_detail`], with a generated locator for each rendered list item
/// and section heading. Match `span.plumb-item-edit-locator[data-plumb-edit-start]`:
/// the value is the owner's absolute byte start in the caller's parsed revision.
/// A selected owner's separate detail title is not a rendered item or heading.
pub fn export_item_detail(
    parsed: &plumb_syntax::ParsedDocument,
    analysis: &DocumentOutput,
    start: Option<usize>,
) -> Result<Value, String> {
    export_detail_with(
        parsed,
        start,
        Render {
            analysis,
            item_locators: true,
        },
    )
}

#[derive(Clone, Copy)]
struct Render<'a> {
    analysis: &'a DocumentOutput,
    item_locators: bool,
}

impl<'a> Render<'a> {
    fn normal(analysis: &'a DocumentOutput) -> Self {
        Self {
            analysis,
            item_locators: false,
        }
    }

    fn append_item_locator(self, owner: &ParsedBlock, title: &mut Vec<Value>) {
        if self.item_locators {
            title.push(json!({
                "t": "Span",
                "c": [["", ["plumb-item-edit-locator"], [[ITEM_EDIT_START, owner.range.start.to_string()]]], []],
            }));
        }
    }
}

const ITEM_EDIT_START: &str = "data-plumb-edit-start";
const ITEM_EDIT_START_STEM: &str = "plumb-edit-start";

fn export_detail_with(
    parsed: &plumb_syntax::ParsedDocument,
    start: Option<usize>,
    render: Render<'_>,
) -> Result<Value, String> {
    if parsed.valid_syntax().is_none() {
        return Err("document has syntax errors".into());
    }
    let (title, body) = if let Some(start) = start {
        let mut pending = parsed.syntax.blocks.iter().collect::<Vec<_>>();
        let mut owner = None;
        while let Some(block) = pending.pop() {
            if let Block::Parsed(block) = block {
                if block.range.start == start {
                    owner = Some(block);
                    break;
                }
                pending.extend(&block.children);
            }
        }
        let owner = owner.ok_or("node is no longer available")?;
        let title = if render.analysis.events().events.view_at_start(start).is_some() {
            let view = owner_semantic_view(&owner.content);
            view.split_first()
                .and_then(|args| args.rest_content())
                .map(|content| lower_inlines(&content, render))
                .unwrap_or_default()
        } else {
            lower_inlines(&owner.content, render)
        };
        (title, lower_body(owner, render))
    } else {
        (
            Vec::new(),
            lower_document_blocks(&parsed.syntax.blocks, render),
        )
    };
    Ok(json!({
        "pandoc-api-version": [1, 23, 1],
        "meta": lower_metadata(render.analysis.metadata().metadata.as_ref(), render)?,
        "blocks": [
            {"t": "Div", "c": [["", ["node-title"], []], [{"t": "Plain", "c": title}]]},
            {"t": "Div", "c": [["", ["node-body"], []], body]},
        ],
    }))
}

fn lower_document_blocks(blocks: &[Block], render: Render<'_>) -> Vec<Value> {
    let body = blocks
        .iter()
        .filter(|block| !is_document_declaration(block))
        .collect::<Vec<_>>();
    lower_block_refs(&body, render)
}

fn lower_metadata(
    metadata: Option<&MetadataBlock>,
    render: Render<'_>,
) -> Result<Value, String> {
    let Some(metadata) = metadata else {
        return Ok(json!({}));
    };
    Ok(Value::Object(lower_metadata_entries(
        &metadata.entries,
        render,
    )?))
}

fn lower_metadata_entries(
    entries: &[MetadataEntry],
    render: Render<'_>,
) -> Result<Map<String, Value>, String> {
    let mut output = Map::new();
    for entry in entries {
        if output.contains_key(&entry.key) {
            continue;
        }
        output.insert(
            entry.key.clone(),
            lower_metadata_value(&entry.key, &entry.value, render)?,
        );
    }
    Ok(output)
}

fn lower_metadata_value(
    key: &str,
    value: &MetadataValue,
    render: Render<'_>,
) -> Result<Value, String> {
    match value {
        MetadataValue::Null { .. } => Ok(json!({ "t": "MetaString", "c": "" })),
        MetadataValue::Scalar { content, .. } => Ok(json!({
            "t": "MetaInlines",
            "c": lower_inlines(content, render),
        })),
        MetadataValue::List { items, .. } => Ok(json!({
            "t": "MetaList",
            "c": items
                .iter()
                .map(|item| lower_metadata_value(key, &item.value, render))
                .collect::<Result<Vec<_>, _>>()?,
        })),
        MetadataValue::Map { entries, .. } => Ok(json!({
            "t": "MetaMap",
            "c": lower_metadata_entries(entries, render)?,
        })),
        MetadataValue::Verbatim { text, .. } => Ok(json!({ "t": "MetaString", "c": text })),
        MetadataValue::Unsupported { .. } => {
            Err(format!("metadata field '{key}' has an unsupported value"))
        }
    }
}

fn lower_body(block: &ParsedBlock, render: Render<'_>) -> Vec<Value> {
    lower_block_refs(
        &plumb_semantics::body_children(block).collect::<Vec<_>>(),
        render,
    )
}

fn lower_block_refs(blocks: &[&Block], render: Render<'_>) -> Vec<Value> {
    let mut output = Vec::new();
    let mut index = 0;
    while index < blocks.len() {
        if let Block::Parsed(block) = blocks[index] {
            if let Some(definitions) = render
                .analysis
                .definitions()
                .group_at_node_start(block.range.start)
            {
                let end = index + definitions.definitions.len();
                output.push(lower_definition_list(
                    &blocks[index..end],
                    &definitions,
                    render,
                ));
                index = end;
                continue;
            }
            if let Some(group) = render.analysis.lists().group_at_node_start(block.range.start) {
                let end = index + group.items.len();
                output.push(lower_list_group(&blocks[index..end], &group, render));
                index = end;
                continue;
            }
        }
        match blocks[index] {
            Block::Verbatim(block) => {
                // Raw blocks own no declarations.
                let attrs = Attributes::default();
                if render
                    .analysis
                    .math()
                    .math_at_node_start(block.range.start)
                    .is_some()
                {
                    output.push(json!({
                        "t": "Para",
                        "c": [{ "t": "Math", "c": [{ "t": "DisplayMath" }, block.text] }],
                    }));
                } else {
                    output.push(json!({
                        "t": "CodeBlock",
                        "c": [lower_attrs(render, &attrs, block.mark.as_ref().map(|mark| mark.marker.as_str())), block.text],
                    }));
                }
            }
            Block::Parsed(parsed) => lower_parsed_block(parsed, render, &mut output),
        }
        index += 1;
    }
    output
}

fn owner_attrs(block: &ParsedBlock, attrs: Value) -> Value {
    let tags = plumb_semantics::TagSet::from_blocks(&block.children);
    if tags.values.is_empty() {
        return attrs;
    }
    let mut attrs = attrs;
    let pairs = attrs[2].as_array_mut().expect("Pandoc attributes");
    pairs.retain(|pair| pair[0] != "tags" && pair[0] != "data-plumb-tags");
    pairs.push(json!([
        "data-plumb-tags",
        serde_json::to_string(&tags.values).expect("tags JSON")
    ]));
    attrs
}

fn has_owner_attrs(block: &ParsedBlock) -> bool {
    block
        .mark
        .as_ref()
        .is_some_and(|_| !block_declarations(block).items.is_empty())
        || !plumb_semantics::TagSet::from_blocks(&block.children)
            .values
            .is_empty()
}

fn lower_definition_list(
    blocks: &[&Block],
    definitions: &plumb_semantics::DefinitionList,
    render: Render<'_>,
) -> Value {
    let entries = blocks
        .iter()
        .zip(&definitions.definitions)
        .map(|(block, definition)| {
            let Block::Parsed(block) = block else {
                unreachable!("a definition list contains only parsed definition blocks")
            };
            debug_assert!(block.mark.is_some(), "a definition has a mark");
            let mut body = lower_body(block, render);
            if let Some(inline_body) = &definition.inline_body {
                body.insert(
                    0,
                    json!({ "t": "Para", "c": lower_inlines(inline_body, render) }),
                );
            }
            if has_owner_attrs(block) {
                body = vec![json!({
                    "t": "Div",
                    "c": [owner_attrs(block, lower_attrs(render, &block_declarations(block), None)), body],
                })];
            }
            json!([lower_inlines(&definition.term, render), [body],])
        })
        .collect::<Vec<_>>();
    json!({ "t": "DefinitionList", "c": entries })
}

fn lower_list_group(blocks: &[&Block], group: &ListGroup, render: Render<'_>) -> Value {
    let items = blocks
        .iter()
        .map(|block| {
            let Block::Parsed(block) = block else {
                unreachable!("a list group contains only parsed item blocks")
            };
            debug_assert!(block.mark.is_some(), "an item has a mark");
            let mut contents = Vec::new();
            let task = render
                .analysis
                .tasks()
                .tasks
                .view_at_start(block.range.start);
            let event = render
                .analysis
                .events()
                .events
                .view_at_start(block.range.start);
            let mut title = lower_inlines(&block.content, render);
            if let Some(ref task) = task {
                let mut task_title = vec![json!({ "t": "Str", "c": task_state_marker(task.state()) })];
                if !title.is_empty() {
                    task_title.push(json!({ "t": "Space" }));
                }
                task_title.push(json!({
                    "t": "Span",
                    "c": [owner_attrs(block, lower_task_attrs(render, &block_declarations(block))), title],
                }));
                title = task_title;
            }
            render.append_item_locator(block, &mut title);
            if task.is_some() || !block.content.is_empty() || render.item_locators {
                contents.push(json!({ "t": "Para", "c": title }));
            }
            contents.extend(lower_body(block, render));
            if task.is_some()
                || (event.is_some() && !has_unconsumed_facet_attrs(&block_declarations(block), "event") && plumb_semantics::TagSet::from_blocks(&block.children).values.is_empty())
                || !has_owner_attrs(block)
            {
                contents
            } else {
                vec![json!({
                    "t": "Div",
                    "c": [owner_attrs(block, if event.is_some() { lower_event_attrs(render, &block_declarations(block)) } else { lower_attrs(render, &block_declarations(block), None) }), contents],
                })]
            }
        })
        .collect::<Vec<_>>();
    match group.kind {
        ListKind::Bullet => json!({ "t": "BulletList", "c": items }),
        ListKind::Ordered => json!({
            "t": "OrderedList",
            "c": [[1, { "t": "Decimal" }, { "t": "Period" }], items],
        }),
    }
}

fn task_state_marker(state: TaskState) -> &'static str {
    match state {
        TaskState::Open => "☐",
        TaskState::Done => "☒",
        TaskState::Canceled => "⊘",
        TaskState::Conflicted => "⚠",
    }
}

fn lower_parsed_block(block: &ParsedBlock, render: Render<'_>, output: &mut Vec<Value>) {
    if render
        .analysis
        .metadata()
        .metadata
        .as_ref()
        .is_some_and(|metadata| metadata.range.start == block.range.start)
    {
        return;
    }
    if let Some(table) = render.analysis.tables().table_at_node_start(block.range.start) {
        output.push(lower_table(block, &table, render));
        return;
    }
    if let Some(heading) = render.analysis.headings().heading_at_node_start(block.range.start) {
        debug_assert!(block.mark.is_some(), "heading has mark");
        let attrs = &block_declarations(block);
        let mut title = lower_inlines(&block.content, render);
        // The semantic heading lookup already excludes table structural owners.
        render.append_item_locator(block, &mut title);
        output.push(json!({
            "t": "Header",
            "c": [heading.level, owner_attrs(block, lower_facet_attrs(render, attrs, "section")), title],
        }));
        output.extend(lower_body(block, render));
        return;
    }

    if render
        .analysis
        .quotes()
        .quote_at_node_start(block.range.start)
        .is_some()
    {
        debug_assert!(block.mark.is_some(), "a quote has a mark");
        let mut contents = Vec::new();
        if !block.content.is_empty() {
            contents.push(json!({ "t": "Para", "c": lower_inlines(&block.content, render) }));
        }
        contents.extend(lower_body(block, render));
        if has_owner_attrs(block) {
            contents = vec![json!({
                "t": "Div",
                "c": [owner_attrs(block, lower_attrs(render, &block_declarations(block), None)), contents],
            })];
        }
        output.push(json!({ "t": "BlockQuote", "c": contents }));
        return;
    }

    if let Some(mark) = &block.mark {
        let mut contents = Vec::new();
        if !block.content.is_empty() {
            contents.push(json!({ "t": "Para", "c": lower_inlines(&block.content, render) }));
        }
        contents.extend(lower_body(block, render));
        output.push(json!({
            "t": "Div",
            "c": [owner_attrs(block, lower_attrs(render, &block_declarations(block), (mark.marker != "()").then_some(mark.marker.as_str()))), contents],
        }));
    } else {
        let mut contents =
            vec![json!({ "t": "Para", "c": lower_inlines(&block.content, render) })];
        contents.extend(lower_body(block, render));
        if has_owner_attrs(block) {
            output.push(
                json!({"t": "Div", "c": [owner_attrs(block, json!(["", [], []])), contents]}),
            );
        } else {
            output.extend(contents);
        }
    }
}

fn lower_table(block: &ParsedBlock, table: &TableRecord, render: Render<'_>) -> Value {
    debug_assert!(block.mark.is_some(), "a table has a mark");
    let syntax_rows = plumb_semantics::body_children(block)
        .filter_map(parsed_dash)
        .collect::<Vec<_>>();
    let rows = syntax_rows
        .iter()
        .zip(&table.rows)
        .map(|(row, record)| lower_table_row(row, record, render))
        .collect::<Vec<_>>();
    let header_count = table.rows.iter().take_while(|row| row.header).count();
    let caption = if table.caption.is_empty() {
        json!([null, []])
    } else {
        json!([null, [{ "t": "Plain", "c": lower_inlines(&table.caption, render) }]])
    };
    let colspecs = (0..table.column_count)
        .map(|_| json!([{ "t": "AlignDefault" }, { "t": "ColWidthDefault" }]))
        .collect::<Vec<_>>();
    let body = if rows.len() == header_count {
        Vec::new()
    } else {
        vec![json!([
            ["", [], []],
            table.row_head_columns,
            [],
            rows[header_count..]
        ])]
    };
    json!({
        "t": "Table",
        "c": [
            owner_attrs(block, lower_attrs(render, &block_declarations(block), None)),
            caption,
            colspecs,
            [["", [], []], rows[..header_count]],
            body,
            [["", [], []], []]
        ]
    })
}

fn lower_table_row(
    row: &ParsedBlock,
    record: &plumb_semantics::TableRowRecord,
    render: Render<'_>,
) -> Value {
    let attrs = row.mark.as_ref().map_or_else(
        || json!(["", [], []]),
        |_| lower_table_attrs(render, &block_declarations(row)),
    );
    let attrs = owner_attrs(row, attrs);
    let cells = if record.compact {
        owner_semantic_view(&row.content)
            .positional
            .into_iter()
            .map(|content| {
                let blocks = if content.is_empty() {
                    Vec::new()
                } else {
                    vec![json!({ "t": "Plain", "c": lower_inlines(&content, render) })]
                };
                json!([["", [], []], { "t": "AlignDefault" }, 1, 1, blocks])
            })
            .collect::<Vec<_>>()
    } else {
        plumb_semantics::body_children(row)
            .zip(&record.cells)
            .map(|(cell, _)| {
                let attrs = match cell {
                    Block::Parsed(cell) => cell
                        .mark
                        .as_ref()
                        .map_or_else(Attributes::default, |_| block_declarations(cell)),
                    Block::Verbatim(_) => Attributes::default(),
                };
                let blocks = lower_block_refs(&[cell], render);
                // The rendered content already carries the original owner's tags.
                // The Pandoc cell is a structural wrapper, not another tagged owner.
                let mut attrs = lower_table_attrs(render, &attrs);
                attrs[2]
                    .as_array_mut()
                    .expect("Pandoc attributes")
                    .retain(|pair| pair[0] != "tags" && pair[0] != "data-plumb-tags");
                json!([
                    attrs,
                    { "t": "AlignDefault" },
                    1,
                    1,
                    blocks
                ])
            })
            .collect::<Vec<_>>()
    };
    json!([attrs, cells])
}

fn parsed_dash(block: &Block) -> Option<&ParsedBlock> {
    let Block::Parsed(block) = block else {
        return None;
    };
    block
        .mark
        .as_ref()
        .is_some_and(|mark| mark.marker == "-")
        .then_some(block)
}

fn lower_table_attrs(render: Render<'_>, attrs: &Attributes) -> Value {
    lower_attrs_filtered(render, attrs, None, |class| class == "header", |_| false)
}

fn lower_inlines(content: &InlineContent, render: Render<'_>) -> Vec<Value> {
    let mut output = Vec::new();
    lower_inline_items(
        &content.trim_boundary_padding().items,
        render,
        &mut output,
    );
    output
}

fn lower_inline_items(items: &[Inline], render: Render<'_>, output: &mut Vec<Value>) {
    for inline in items {
        match inline {
            Inline::Text { text, .. } => lower_text(text, output),
            Inline::Space { text, .. } => lower_text(text, output),
            Inline::SoftBreak { .. } => lower_text(" ", output),
            Inline::Verbatim {
                range, mark, text, ..
            } => {
                // Raw inline owners have no declarations.
                let attrs = Attributes::default();
                if let Some(link) = render.analysis.link_at_node_start(range.start) {
                    output.push(json!({
                        "t": "Link",
                        "c": [lower_verbatim_link_attrs(render, &attrs), text_inlines(text), [link.target_value(), ""]],
                    }));
                } else if render.analysis.math().math_at_node_start(range.start).is_some() {
                    let math = json!({
                        "t": "Math",
                        "c": [{ "t": "InlineMath" }, text],
                    });
                    if has_unconsumed_math_attrs(&attrs) {
                        output.push(json!({
                            "t": "Span",
                            "c": [lower_math_attrs(render, &attrs), [math]],
                        }));
                    } else {
                        output.push(math);
                    }
                } else {
                    output.push(json!({
                        "t": "Code",
                        "c": [lower_attrs(render, &attrs, mark.as_ref().map(|mark| mark.marker.as_str())), text],
                    }));
                }
            }
            Inline::Group {
                range,
                mark,
                content,
            } => {
                if mark.is_none() && render.analysis.embed_at_node_start(range.start).is_none() {
                    output.extend(lower_inlines(content, render));
                    continue;
                }
                let kind = mark.as_ref().map_or("", |mark| mark.marker.as_str());
                let attrs = &inline_declarations(content);
                if let Some(style) = render.analysis.inline_styles().style_at_node_start(range.start) {
                    let content = lower_group_content(content, render);
                    if style.kind() == InlineStyleKind::Mark {
                        output.push(json!({
                            "t": "Span",
                            "c": [lower_mark_attrs(render, attrs), content],
                        }));
                    } else {
                        let semantic = json!({
                            "t": match style.kind() {
                                InlineStyleKind::Emphasis => "Emph",
                                InlineStyleKind::Strong => "Strong",
                                InlineStyleKind::Strikeout => "Strikeout",
                                InlineStyleKind::Superscript => "Superscript",
                                InlineStyleKind::Subscript => "Subscript",
                                InlineStyleKind::Mark => unreachable!(),
                            },
                            "c": content,
                        });
                        if attrs.items.is_empty() {
                            output.push(semantic);
                        } else {
                            output.push(json!({
                                "t": "Span",
                                "c": [lower_attrs(render, attrs, None), [semantic]],
                            }));
                        }
                    }
                } else if let Some(citation) =
                    render.analysis.citations().citation_at_node_start(range.start)
                {
                    output.push(lower_citation(citation));
                } else if let Some(embed) = render.analysis.embed_at_node_start(range.start) {
                    let kind = if embed
                        .media()
                        .is_some_and(|media| media.kind == plumb_semantics::MediaKind::Image)
                    {
                        "Image"
                    } else {
                        "Link"
                    };
                    output.push(json!({
                        "t": kind,
                        "c": [lower_embed_attrs(render, attrs), lower_first_argument(content, render), [embed.source_value(), ""]],
                    }));
                } else if let Some(link) = render.analysis.link_at_node_start(range.start) {
                    let label = if matches!(link.spelling(), LinkSpelling::Verbatim { .. }) {
                        text_inlines(link.target_value())
                    } else {
                        lower_link_label(content, render)
                    };
                    output.push(json!({
                        "t": "Link",
                        "c": [lower_link_attrs(render, attrs), label, [link.target_value(), ""]],
                    }));
                } else {
                    output.push(json!({
                        "t": "Span",
                        "c": [lower_attrs(render, attrs, (kind != "()").then_some(kind)), lower_group_content(content, render)],
                    }));
                }
            }
        }
    }
}

fn lower_first_argument(content: &InlineContent, render: Render<'_>) -> Vec<Value> {
    owner_semantic_view(content)
        .positional
        .into_iter()
        .next()
        .map_or_else(Vec::new, |argument| lower_inlines(&argument, render))
}

fn lower_group_content(content: &InlineContent, render: Render<'_>) -> Vec<Value> {
    let mut output = Vec::new();
    if let Some(content) = owner_semantic_view(content).visible_content() {
        for inline in &content.items {
            lower_inline_items(std::slice::from_ref(inline), render, &mut output);
        }
    }
    output
}

fn lower_link_label(content: &InlineContent, render: Render<'_>) -> Vec<Value> {
    let mut output = Vec::new();
    if let Some(label) = owner_semantic_view(content).positional.into_iter().next() {
        output.extend(lower_inlines(&label, render));
    }
    output
}

fn lower_citation(citation: CitationRecordView<'_>) -> Value {
    json!({
        "t": "Cite",
        "c": [[{
            "citationId": citation.id(),
            "citationPrefix": [],
            "citationSuffix": [],
            "citationMode": { "t": "NormalCitation" },
            "citationNoteNum": 0,
            "citationHash": 0,
        }], text_inlines(&format!("[{}]", citation.id()))],
    })
}

fn text_inlines(text: &str) -> Vec<Value> {
    let mut output = Vec::new();
    lower_text(text, &mut output);
    output
}

fn lower_text(text: &str, output: &mut Vec<Value>) {
    for (index, part) in text.split(' ').enumerate() {
        if index > 0 {
            output.push(json!({ "t": "Space" }));
        }
        if !part.is_empty() {
            output.push(json!({ "t": "Str", "c": part }));
        }
    }
}

fn lower_attrs(render: Render<'_>, attrs: &Attributes, semantic_marker: Option<&str>) -> Value {
    lower_attrs_filtered(render, attrs, semantic_marker, |_| false, |_| false)
}

fn lower_math_attrs(render: Render<'_>, attrs: &Attributes) -> Value {
    lower_attrs_filtered(render, attrs, None, |class| class == "$", |key| key == "language")
}

fn lower_task_attrs(render: Render<'_>, attrs: &Attributes) -> Value {
    lower_attrs_filtered(render, attrs, None, |class| class == "task", |_| false)
}

fn lower_facet_attrs(render: Render<'_>, attrs: &Attributes, facet: &str) -> Value {
    lower_attrs_filtered(render, attrs, None, |class| class == facet, |_| false)
}

fn lower_event_attrs(render: Render<'_>, attrs: &Attributes) -> Value {
    lower_attrs_filtered(render, attrs, None, |class| class == "event", |_| false)
}

fn has_unconsumed_facet_attrs(attrs: &Attributes, facet: &str) -> bool {
    attrs.items.iter().any(|item| match item {
        AttrItem::Class { value, .. } => value != facet,
        AttrItem::Id { .. } | AttrItem::Pair { .. } => true,
    })
}

fn lower_verbatim_link_attrs(render: Render<'_>, attrs: &Attributes) -> Value {
    lower_attrs_filtered(render, attrs, None, |class| class == "->", |_| false)
}

fn lower_embed_attrs(render: Render<'_>, attrs: &Attributes) -> Value {
    let mut value = lower_attrs_filtered(
        render,
        attrs,
        None,
        |class| class == "embed",
        |key| key == "data-plumb-facet",
    );
    value[2]
        .as_array_mut()
        .unwrap()
        .push(json!(["data-plumb-facet", "embed"]));
    value
}

fn lower_link_attrs(render: Render<'_>, attrs: &Attributes) -> Value {
    lower_attrs_filtered(render, attrs, None, |_| false, |key| key == "to")
}

fn lower_mark_attrs(render: Render<'_>, attrs: &Attributes) -> Value {
    let mut attrs = lower_attrs(render, attrs, None);
    attrs[1]
        .as_array_mut()
        .expect("Pandoc attributes contain a class array")
        .insert(0, json!("mark"));
    attrs
}

fn lower_attrs_filtered(
    render: Render<'_>,
    attrs: &Attributes,
    semantic_marker: Option<&str>,
    consume_class: impl Fn(&str) -> bool,
    consume_pair: impl Fn(&str) -> bool,
) -> Value {
    let mut id = String::new();
    let mut classes = Vec::new();
    let mut pairs = Vec::new();
    for item in &attrs.items {
        match item {
            AttrItem::Id { value, .. } => id = value.clone(),
            AttrItem::Class { value, .. } if !consume_class(value) => classes.push(value.clone()),
            AttrItem::Class { .. } => {}
            AttrItem::Pair { key, .. } if consume_pair(key) => {}
            // Pandoc HTML may prefix custom keys with `data-`. Do not let an
            // authored attribute masquerade as a generated locator in this mode.
            AttrItem::Pair { key, .. }
                if render.item_locators
                    && key.as_bytes().windows(ITEM_EDIT_START_STEM.len()).any(|part| {
                        part.eq_ignore_ascii_case(ITEM_EDIT_START_STEM.as_bytes())
                    }) => {}
            AttrItem::Pair { key, value, .. } if key != "level" => {
                pairs.push(json!([key, value.decoded]));
            }
            AttrItem::Pair { .. } => {}
        }
    }
    if let Some(marker) = semantic_marker {
        pairs.push(json!(["data-plumb-marker", marker]));
    }
    json!([id, classes, pairs])
}

fn has_unconsumed_math_attrs(attrs: &Attributes) -> bool {
    attrs.items.iter().any(|item| match item {
        AttrItem::Id { .. } => true,
        AttrItem::Class { value, .. } => value != "$",
        AttrItem::Pair { key, .. } => key != "language",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn export(source: &str) -> Result<Value, String> {
        super::export(source)
    }

    #[test]
    fn detail_export_preserves_rich_title_and_only_the_selected_owner_body() {
        let source = "`= date 2026-11-13\n`= timezone +08:00\n`- Parent\n `+ task\n `@ parent\n\n Parent `!{details}.\n\n `- 10:00--11:00 `!{Review} `->{guide guide.plumb}\n  `+ event\n  `@ review\n\n  Event `*{body}.\n  `- Nested list\n\n`- Sibling must stay outside\n `+ task\n";
        let parsed = parse(source);
        let analysis = analyze_document(parsed.valid_syntax().unwrap());
        let start = analysis.events().events.iter().next().unwrap().range.start;
        let detail = export_detail(&parsed, &analysis, Some(start)).unwrap();
        let title = detail["blocks"][0].to_string();
        let body = detail["blocks"][1].to_string();
        assert!(
            title.contains("Strong") && title.contains("Link"),
            "{title}"
        );
        assert!(!title.contains("10:00") && !title.contains("event"));
        assert!(
            body.contains("Emph") && body.contains("BulletList"),
            "{body}"
        );
        assert!(!body.contains("Parent") && !body.contains("Sibling"));
        assert!(!body.contains("review") && !body.contains("event"));
        assert!(export_detail(&parsed, &analysis, Some(usize::MAX)).is_err());
        let document = export_detail(&parsed, &analysis, None).unwrap().to_string();
        assert!(document.contains("Parent") && document.contains("Sibling"));
    }

    #[test]
    fn item_locators_are_opt_in_and_cannot_be_authored() {
        let source = "`- One `label{bad `+{plumb-item-edit-locator} `={DATA-PLUMB-EDIT-START 902}}\n `= plumb-edit-start 901\n\n`# Section\n";
        let parsed = parse(source);
        let analysis = analyze_document(parsed.valid_syntax().unwrap());
        for plain in [
            export(source).unwrap(),
            export_detail(&parsed, &analysis, None).unwrap(),
        ] {
            let plain = plain.to_string();
            assert!(plain.contains(r#"["plumb-edit-start","901"]"#));
            assert!(plain.contains(r#"["DATA-PLUMB-EDIT-START","902"]"#));
            assert!(!plain.contains(ITEM_EDIT_START));
        }

        let detail = export_item_detail(&parsed, &analysis, None).unwrap();
        let body = &detail["blocks"][1]["c"][1];
        let item_title = &body[0]["c"][0][0]["c"][1][0]["c"];
        assert_eq!(
            item_title.as_array().unwrap().last(),
            Some(&expected_locator(0)),
        );
        let header_title = &body[1]["c"][2];
        assert_eq!(
            header_title.as_array().unwrap().last(),
            Some(&expected_locator(source.find("`# Section").unwrap())),
        );
        let annotated = body.to_string();
        assert!(!annotated.contains("901") && !annotated.contains("902"));
    }

    #[test]
    fn item_detail_annotates_nested_list_items_at_absolute_byte_starts() {
        let source = "`- 父\n `+ task\n `. Nested one\n `. Nested two\n\n`- Sibling\n";
        let parsed = parse(source);
        let analysis = analyze_document(parsed.valid_syntax().unwrap());
        let detail = export_item_detail(&parsed, &analysis, Some(0)).unwrap();
        let ordered_list = &detail["blocks"][1]["c"][1][0];
        assert_eq!(ordered_list["t"], "OrderedList");
        for (item, name) in ordered_list["c"][1]
            .as_array()
            .unwrap()
            .iter()
            .zip(["`. Nested one", "`. Nested two"])
        {
            let title = item[0]["c"].as_array().unwrap();
            assert_eq!(
                title.last(),
                Some(&expected_locator(source.find(name).unwrap())),
            );
        }
        assert_eq!(detail.to_string().matches(ITEM_EDIT_START).count(), 2);
        assert!(!detail.to_string().contains("Sibling"));
    }

    #[test]
    fn table_structure_is_not_annotated_but_rendered_cell_items_are() {
        let source = "`| Table\n `- Compact\n `-\n\n  `# Cell\n   `- Nested\n";
        let parsed = parse(source);
        let analysis = analyze_document(parsed.valid_syntax().unwrap());
        let detail = export_item_detail(&parsed, &analysis, None).unwrap();
        let table = &detail["blocks"][1]["c"][1][0];
        assert_eq!(table["t"], "Table");
        let expanded_cell = &table["c"][4][0][3][1][1][0][4];
        let nested_title = &expanded_cell[0]["c"][1][1]["c"][0][0]["c"];
        assert_eq!(
            nested_title.as_array().unwrap().last(),
            Some(&expected_locator(source.find("`- Nested").unwrap())),
        );
        assert_eq!(table.to_string().matches(ITEM_EDIT_START).count(), 1);
    }

    fn expected_locator(start: usize) -> Value {
        json!({
            "t": "Span",
            "c": [["", ["plumb-item-edit-locator"], [["data-plumb-edit-start", start.to_string()]]], []],
        })
    }

    #[test]
    fn sections_interrupt_lists_and_consume_only_the_section_facet() {
        let source = "`- Before\n`- `!{Title}\n `+ section\n `+ task\n `+ notice\n `@ title\n `= priority 3\n\n Body.\n\n `. Nested\n  `+ section\n\n`- After\n\n`## Generic\n";
        let document = export(source).unwrap();
        let blocks = document["blocks"].as_array().unwrap();
        assert_eq!(
            blocks
                .iter()
                .map(|b| b["t"].as_str().unwrap())
                .collect::<Vec<_>>(),
            [
                "BulletList",
                "Header",
                "Para",
                "Header",
                "BulletList",
                "Div"
            ]
        );
        assert_eq!(blocks[1]["c"][0], 1);
        assert_eq!(
            blocks[1]["c"][1],
            json!(["title", ["task", "notice"], [["priority", "3"]]])
        );
        assert_eq!(blocks[1]["c"][2][0]["t"], "Strong");
        assert_eq!(blocks[3]["c"][0], 2);
    }

    #[test]
    fn exports_heading_paragraph_and_generic_block() {
        let document =
            export("`- Intro\n `+ section\n `@ intro\n\nParagraph text.\n\n`note Remember this.\n  `+ tip\n")
                .unwrap();
        let blocks = document["blocks"].as_array().unwrap();
        assert_eq!(blocks[0]["t"], "Header");
        assert_eq!(blocks[1]["t"], "Para");
        assert_eq!(blocks[2]["t"], "Div");
    }

    #[test]
    fn exports_adjacent_and_nested_items_as_bullet_lists() {
        let source =
            "`- One\n\n`- Two\n `+ task\n `@ two\n `= priority -5\n\n `- Nested\n\nParagraph.\n";
        let document = export(source).unwrap();
        let blocks = document["blocks"].as_array().unwrap();

        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0]["t"], "BulletList");
        let items = blocks[0]["c"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0][0]["t"], "Para");
        assert_eq!(items[0][0]["c"][0]["c"], "One");

        let attributed = &items[1][0];
        assert_eq!(attributed["t"], "Para");
        assert_eq!(attributed["c"][0]["c"], "☐");
        assert_eq!(attributed["c"][2]["t"], "Span");
        assert_eq!(attributed["c"][2]["c"][0][0], "two");
        assert_eq!(attributed["c"][2]["c"][0][1], json!([]));
        assert_eq!(attributed["c"][2]["c"][0][2], json!([["priority", "-5"]]));
        assert_eq!(items[1][1]["t"], "BulletList");
        assert_eq!(items[1][1]["c"][0][0]["c"][0]["c"], "Nested");
        assert_eq!(blocks[1]["t"], "Para");
    }

    #[test]
    fn document_declarations_do_not_split_exported_body_lists() {
        let document =
            export("`- First\n`= title Between\n`+ journal\n`@ unsupported\n`- Second\n").unwrap();
        let blocks = document["blocks"].as_array().unwrap();

        assert_eq!(document["meta"]["title"]["c"][0]["c"], "Between");
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0]["t"], "BulletList");
        let items = blocks[0]["c"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0][0]["c"][0]["c"], "First");
        assert_eq!(items[1][0]["c"][0]["c"], "Second");
    }

    #[test]
    fn exports_compact_and_expanded_tables() {
        let source = "`| People\n `- name    age\n  `+ header\n `-\n\n  Alice\n   `+ header\n  10\n `-\n\n  Bob\n   `+ header\n  20\n   `note Approximate\n";
        let document = super::export(source).unwrap();
        let table = &document["blocks"][0];

        assert_eq!(table["t"], "Table");
        assert_eq!(table["c"][1][1][0]["c"][0]["c"], "People");
        assert_eq!(table["c"][2].as_array().unwrap().len(), 2);
        assert_eq!(table["c"][3][1].as_array().unwrap().len(), 1);
        assert_eq!(table["c"][4][0][1], 1);
        let body = table["c"][4][0][3].as_array().unwrap();
        assert_eq!(body.len(), 2);
        assert_eq!(body[0][1][0][4][0]["c"][0]["c"], "Alice");
        assert_eq!(body[1][1][0][4][0]["c"][0]["c"], "Bob");
        assert_eq!(body[1][1][1][4][1]["t"], "Div");
    }

    #[test]
    fn exports_visible_task_state_markers() {
        let source = "`- Open\n `+ task\n`- Done\n `+ task\n `= done 2026-07-25T15:00:00+08:00\n`- Canceled\n `+ task\n `= canceled 2026-07-25T15:00:00+08:00\n`- Conflicted\n `+ task\n `= done 2026-07-25T15:00:00+08:00\n `= canceled 2026-07-25T15:01:00+08:00\n";
        let document = export(source).unwrap();
        let items = document["blocks"][0]["c"].as_array().unwrap();
        let markers = items
            .iter()
            .map(|item| item[0]["c"][0]["c"].as_str().unwrap())
            .collect::<Vec<_>>();

        assert_eq!(markers, vec!["☐", "☒", "⊘", "⚠"]);
    }

    #[test]
    fn exports_adjacent_and_nested_ordered_items() {
        let source = "`. One\n`. Two\n  `. Nested one\n  `. Nested two\n`- Bullet\n";
        let document = export(source).unwrap();
        let blocks = document["blocks"].as_array().unwrap();

        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0]["t"], "OrderedList");
        assert_eq!(
            blocks[0]["c"][0],
            json!([1, { "t": "Decimal" }, { "t": "Period" }])
        );
        let items = blocks[0]["c"][1].as_array().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0][0]["c"][0]["c"], "One");
        assert_eq!(items[1][1]["t"], "OrderedList");
        assert_eq!(items[1][1]["c"][1].as_array().unwrap().len(), 2);
        assert_eq!(blocks[1]["t"], "BulletList");
    }

    #[test]
    fn exports_item_marker_as_a_generic_block() {
        let document = export("`item Not a list item\n").unwrap();
        let blocks = document["blocks"].as_array().unwrap();

        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0]["t"], "Div");
        assert_eq!(blocks[0]["c"][0][2], json!([["data-plumb-marker", "item"]]));
    }

    #[test]
    fn exports_quote_head_children_nesting_and_attributes() {
        let source = "`> Quoted head\n\n Quoted body.\n\n `> Nested quote\n  `@ nested\n  `+ source\n  `= cite book\n\n`quote Generic\n";
        let document = export(source).unwrap();
        let blocks = document["blocks"].as_array().unwrap();

        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0]["t"], "BlockQuote");
        assert_eq!(blocks[0]["c"][0]["t"], "Para");
        assert_eq!(blocks[0]["c"][0]["c"][0]["c"], "Quoted");
        assert_eq!(blocks[0]["c"][1]["t"], "Para");

        let nested = &blocks[0]["c"][2];
        assert_eq!(nested["t"], "BlockQuote");
        assert_eq!(nested["c"][0]["t"], "Div");
        assert_eq!(nested["c"][0]["c"][0][0], "nested");
        assert_eq!(nested["c"][0]["c"][0][1], json!(["source"]));
        assert_eq!(nested["c"][0]["c"][0][2], json!([["cite", "book"]]));
        assert_eq!(nested["c"][0]["c"][1][0]["t"], "Para");

        assert_eq!(blocks[1]["t"], "Div");
        assert_eq!(
            blocks[1]["c"][0][2],
            json!([["data-plumb-marker", "quote"]])
        );
    }

    #[test]
    fn exports_empty_quote() {
        let document = export("`>\n").unwrap();
        assert_eq!(document["blocks"], json!([{"t": "BlockQuote", "c": []}]));
    }

    #[test]
    fn incremental_event_snapshots_export_byte_for_byte_like_fresh_analysis() {
        use std::sync::Arc;
        let source = "`= title Plan\n`= event-category work\n`- Activity\n `@ activity\n`- Section\n `+ section\n `= event-category nested\n `- 2026-09-22T10:00:00Z--11:00 `->{#activity}\n  `+ event\n`- 2026-09-22T11:00:00Z--12:00 Last\n `+ event\n";
        let old = Arc::new(plumb_syntax::GreenDocument::parse(source));
        let previous =
            plumb_semantics::analyze_green_document(old.valid_syntax().unwrap(), Arc::clone(&old))
                .unwrap();
        for (needle, replacement) in [
            ("Plan", "Updated plan"),
            ("work", "personal"),
            ("nested", "changed"),
            ("Last", "Longer title"),
            ("#activity", "#other"),
            ("", "Prelude 中\n\n"),
            ("`- Activity\n `@ activity\n", ""),
        ] {
            let changed = source.replacen(needle, replacement, 1);
            let revision = old.reparse(&changed);
            let change = plumb_semantics::DocumentChange {
                old_range: revision.old_reparsed_range,
                new_range: revision.reparsed_range,
            };
            let syntax = Arc::new(revision.document);
            let output = plumb_semantics::analyze_green_document_incremental(
                syntax.valid_syntax().unwrap(), Arc::clone(&syntax), &previous, &change,
            ).unwrap();
            let parsed = syntax.materialize();
            let actual = json!({
                "pandoc-api-version": [1, 23, 1],
                "meta": super::lower_metadata(output.metadata().metadata.as_ref(), Render::normal(&output)).unwrap(),
                "blocks": super::lower_document_blocks(&parsed.syntax.blocks, Render::normal(&output)),
            });
            assert_eq!(serde_json::to_vec(&actual).unwrap(), serde_json::to_vec(&export(&changed).unwrap()).unwrap(), "{needle}");
        }
    }

    #[test]
    fn exports_incremental_definition_groups_like_fresh_analysis() {
        use std::sync::Arc;
        let source = "`= title Notes\n\n`: first old\n`= author Alice\n`: second\n\n body\n `: nested value\n\n`note separator\n\n`: third end\n";
        let old = Arc::new(plumb_syntax::GreenDocument::parse(source));
        let previous =
            plumb_semantics::analyze_green_document(old.valid_syntax().unwrap(), Arc::clone(&old))
                .unwrap();
        let old_blocks = export(source).unwrap()["blocks"].clone();
        for (needle, replacement) in [
            ("first old", "first new"),
            ("`: first old\n", ""),
            ("`note separator", "`= extra transparent"),
            ("value", "longer value"),
            ("", "Prelude 😀\n\n"),
        ] {
            let start = source.find(needle).unwrap();
            let changed = source.replacen(needle, replacement, 1);
            let green = old.reparse_from_change(
                &changed,
                plumb_syntax::SourceChange {
                    old_range: start..start + needle.len(),
                    new_range: start..start + replacement.len(),
                },
            );
            let change = plumb_semantics::DocumentChange {
                old_range: green.old_reparsed_range,
                new_range: green.reparsed_range,
            };
            let syntax = Arc::new(green.document);
            let output = plumb_semantics::analyze_green_document_incremental(
                syntax.valid_syntax().unwrap(),
                Arc::clone(&syntax),
                &previous,
                &change,
            )
            .unwrap();
            let parsed = plumb_syntax::parse(&changed);
            assert_eq!(
                super::lower_document_blocks(&parsed.syntax.blocks, Render::normal(&output)),
                export(&changed).unwrap()["blocks"]
                    .as_array()
                    .unwrap()
                    .clone()
            );
            assert_eq!(
                super::lower_document_blocks(&plumb_syntax::parse(source).syntax.blocks, Render::normal(&previous)),
                old_blocks.as_array().unwrap().clone()
            );
        }
    }

    #[test]
    fn exports_adjacent_definitions_and_preserves_definition_attributes() {
        let source = "`: Term\n\n Definition.\n\n`: Tagged\n `@ tag\n `+ kind\n `= key value\n\n `- First\n `- Second\n";
        let document = export(source).unwrap();
        let blocks = document["blocks"].as_array().unwrap();

        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0]["t"], "DefinitionList");
        let entries = blocks[0]["c"].as_array().unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0][0][0]["c"], "Term");
        assert_eq!(entries[0][1][0][0]["t"], "Para");

        let attributed = &entries[1][1][0][0];
        assert_eq!(attributed["t"], "Div");
        assert_eq!(attributed["c"][0][0], "tag");
        assert_eq!(attributed["c"][0][1], json!(["kind"]));
        assert_eq!(attributed["c"][0][2], json!([["key", "value"]]));
        assert_eq!(attributed["c"][1][0]["t"], "BulletList");
        assert_eq!(attributed["c"][1][0]["c"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn rejects_syntax_errors() {
        assert!(super::export("`broken{\n").is_err());
    }

    #[test]
    fn document_task_facet_does_not_wrap_or_duplicate_exported_body() {
        let body = "`= title Project\n\nBody text.\n\n`- Child\n `+ task\n `@ child\n";
        let plain = export(body).unwrap();
        let task = export(&format!("`+ task\n{body}")).unwrap();
        assert_eq!(task, plain);
        assert_eq!(task["blocks"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn exports_links_from_shared_document_facts() {
        let document =
            export("See `->{target Project Guide.plumb#id} and `->{`!{other.plumb}}.\n").unwrap();
        assert_eq!(document["blocks"][0]["c"][2]["t"], "Link");
        assert_eq!(
            document["blocks"][0]["c"][2]["c"][2][0],
            "Project Guide.plumb#id"
        );
        assert_eq!(document["blocks"][0]["c"][6]["t"], "Link");
        assert_eq!(document["blocks"][0]["c"][6]["c"][1][0]["t"], "Strong");
        assert_eq!(document["blocks"][0]["c"][6]["c"][2][0], "other.plumb");
    }

    #[test]
    fn exports_verbatim_links_in_body_and_metadata() {
        let source = "`= homepage `->\"https://example.test/meta\"\n\nBody `->\"https://example.test/a%20b\".\n";
        let document = export(source).unwrap();
        let metadata_link = &document["meta"]["homepage"]["c"][0];
        assert_eq!(metadata_link["t"], "Link");
        assert_eq!(metadata_link["c"][2][0], "https://example.test/meta");

        let body_link = &document["blocks"][0]["c"][2];
        assert_eq!(body_link["t"], "Link");
        assert_eq!(body_link["c"][0], json!(["", [], []]));
        assert_eq!(body_link["c"][1][0]["c"], "https://example.test/a%20b");
        assert_eq!(body_link["c"][2][0], "https://example.test/a%20b");
    }

    #[test]
    fn embed_export_uses_shared_type_and_preserves_fallback_intent() {
        for (source, kind) in [
            (
                "`->{photo https://example.test/PHOTO.PNG?x=.mp4#clip `+{embed}}\n",
                "Image",
            ),
            (
                "`->{stream https://example.test/stream `+{embed} `={type image/png}}\n",
                "Image",
            ),
            ("`->{photo a.png `+{embed} `={type video/mp4}}\n", "Link"),
            ("`->{photo a.png `+{embed} `={type unknown/type}}\n", "Link"),
            ("`->{sound a.mp3 `+{embed}}\n", "Link"),
            ("`->{other a.plumb `+{embed}}\n", "Link"),
        ] {
            let exported = export(source).unwrap();
            let inline = &exported["blocks"][0]["c"][0];
            assert_eq!(inline["t"], kind, "{source}");
            assert!(inline["c"][0][2]
                .as_array()
                .unwrap()
                .contains(&json!(["data-plumb-facet", "embed"])));
            assert!(inline["c"][1].is_array());
        }
    }

    #[test]
    fn exports_standard_images_in_body_and_metadata() {
        let source = "`= cover `->{Cover `\"static/cover.png\" `+{embed}}\n\nBefore `->{{Rich `!{alt}} `\"static/a b.webp\" `@{image} `+{wide} `={loading lazy} `+{embed}} after.\n\n`->{{} `\"https://example.test/decorative.svg\" `+{embed}}\n";
        let document = export(source).unwrap();

        let metadata_image = &document["meta"]["cover"]["c"][0];
        assert_eq!(metadata_image["t"], "Image");
        assert_eq!(
            metadata_image["c"][1],
            json!([{ "t": "Str", "c": "Cover" }])
        );
        assert_eq!(metadata_image["c"][2][0], "static/cover.png");
        assert_eq!(metadata_image["c"][2][1], "");

        assert_eq!(document["blocks"].as_array().unwrap().len(), 2);
        let body_image = &document["blocks"][0]["c"][2];
        assert_eq!(body_image["t"], "Image");
        assert_eq!(
            body_image["c"][0],
            json!([
                "image",
                ["wide"],
                [["loading", "lazy"], ["data-plumb-facet", "embed"]]
            ])
        );
        assert_eq!(body_image["c"][1][0]["c"], "Rich");
        assert_eq!(body_image["c"][1][2]["t"], "Strong");
        assert_eq!(body_image["c"][2], json!(["static/a b.webp", ""]));

        let image_only_paragraph = &document["blocks"][1];
        assert_eq!(image_only_paragraph["t"], "Para");
        assert_eq!(image_only_paragraph["c"].as_array().unwrap().len(), 1);
        let decorative = &image_only_paragraph["c"][0];
        assert_eq!(decorative["t"], "Image");
        assert_eq!(
            decorative["c"][0],
            json!(["", [], [["data-plumb-facet", "embed"]]])
        );
        assert_eq!(decorative["c"][1], json!([]));
        assert_eq!(
            decorative["c"][2],
            json!(["https://example.test/decorative.svg", ""])
        );
    }

    #[test]
    fn exports_non_image_embeds_as_portable_links_with_intent() {
        let document = export(
            "Watch `->{{Demo `!{video}} `\"static/demo video.mp4\" `@{demo} `+{wide} `={download yes} `+{embed}}.\n",
        )
        .unwrap();
        let file = &document["blocks"][0]["c"][2];
        assert_eq!(file["t"], "Link");
        assert_eq!(
            file["c"][0],
            json!([
                "demo",
                ["wide"],
                [["download", "yes"], ["data-plumb-facet", "embed"]]
            ])
        );
        assert_eq!(file["c"][1][0]["c"], "Demo");
        assert_eq!(file["c"][1][2]["t"], "Strong");
        assert_eq!(file["c"][2], json!(["static/demo video.mp4", ""]));
    }

    #[test]
    fn exports_link_kind_as_a_generic_span() {
        let document = export("`link{target `={to other.plumb#id}}\n").unwrap();
        let inline = &document["blocks"][0]["c"][0];

        assert_eq!(inline["t"], "Span");
        assert_eq!(
            inline["c"][0][2],
            json!([["to", "other.plumb#id"], ["data-plumb-marker", "link"]])
        );
    }

    #[test]
    fn exports_verbatim_envelopes_as_pandoc_code() {
        let document = export("Use `\"cargo check\".\n\n`rust\"\n fn main() {}\n").unwrap();
        assert_eq!(document["blocks"][0]["c"][2]["t"], "Code");
        assert_eq!(document["blocks"][0]["c"][2]["c"][1], "cargo check");
        assert_eq!(document["blocks"][1]["t"], "CodeBlock");
        assert_eq!(document["blocks"][1]["c"][1], "fn main() {}\n");
    }

    #[test]
    fn exports_paren_transparent_containers_without_redundant_markers() {
        let document = export("`() Body\n `@ box\n `+ note\n\n`(){text `+{mark}}\n").unwrap();
        let div_attrs = &document["blocks"][0]["c"][0];
        assert_eq!(div_attrs, &json!(["box", ["note"], []]));
        let span_attrs = &document["blocks"][1]["c"][0]["c"][0];
        assert_eq!(span_attrs, &json!(["", ["mark"], []]));

        // The explicit container stays a Div even without declarations;
        // paragraph and container are distinct categories.
        let explicit = export("`() Plain prose.\n").unwrap();
        assert_eq!(explicit["blocks"][0]["t"], "Div");
    }

    #[test]
    fn exports_symbolic_inline_styles_and_preserves_attributes() {
        let document = export(
            "`*{em `!{strong}} `=={mark `@{marked} `+{keep}} `~{strike} `^{super} `_{sub} `**{generic}\n",
        )
        .unwrap();
        let inlines = document["blocks"][0]["c"].as_array().unwrap();

        let emphasis = inlines.iter().find(|inline| inline["t"] == "Emph").unwrap();
        assert!(emphasis["c"]
            .as_array()
            .unwrap()
            .iter()
            .any(|inline| inline["t"] == "Strong"));
        let mark = inlines
            .iter()
            .find(|inline| inline["t"] == "Span" && inline["c"][0][0] == "marked")
            .unwrap();
        assert_eq!(mark["c"][0], json!(["marked", ["mark", "keep"], []]));
        for kind in ["Strikeout", "Superscript", "Subscript"] {
            assert!(inlines.iter().any(|inline| inline["t"] == kind));
        }
        let generic = inlines
            .iter()
            .find(|inline| {
                inline["t"] == "Span" && inline["c"][0][2] == json!([["data-plumb-marker", "**"]])
            })
            .unwrap();
        assert_eq!(generic["c"][1][0]["c"], "generic");
    }

    #[test]
    fn exports_multi_element_and_empty_inline_styles() {
        let document = export("`!{strong text and `*{nested}} `!{}\n").unwrap();
        let inlines = document["blocks"][0]["c"].as_array().unwrap();
        assert_eq!(inlines[0]["t"], "Strong");
        assert!(inlines[0]["c"]
            .as_array()
            .unwrap()
            .iter()
            .any(|inline| inline["t"] == "Emph"));
        assert_eq!(inlines[2]["t"], "Strong");
        assert_eq!(inlines[2]["c"], json!([]));
    }

    #[test]
    fn exports_inline_and_display_math_with_attribute_wrappers() {
        let source = "Inline `$\"x^2\".\n\n`$\"\n E = mc^2\n\n`()\n `@ display\n `+ numbered\n\n `$\"\n  a = b\n";
        let document = export(source).unwrap();
        assert_eq!(document["blocks"][0]["c"][2]["t"], "Math");
        assert_eq!(document["blocks"][0]["c"][2]["c"][0]["t"], "InlineMath");
        assert_eq!(document["blocks"][1]["t"], "Para");
        assert_eq!(document["blocks"][1]["c"][0]["c"][0]["t"], "DisplayMath");
        let display_wrapper = &document["blocks"][2];
        assert_eq!(display_wrapper["t"], "Div");
        assert_eq!(
            display_wrapper["c"][0],
            json!(["display", ["numbered"], []])
        );
        assert_eq!(
            display_wrapper["c"][1][0]["c"][0]["c"][0]["t"],
            "DisplayMath"
        );
    }

    #[test]
    fn exports_math_inside_rich_metadata_scalars() {
        let source = "`= formula Area `$\"\\pi r^2\"\n";
        let document = export(source).unwrap();
        assert_eq!(document["meta"]["formula"]["t"], "MetaInlines");
        let math = document["meta"]["formula"]["c"]
            .as_array()
            .unwrap()
            .iter()
            .find(|inline| inline["t"] == "Math")
            .unwrap();
        assert_eq!(math["c"][0]["t"], "InlineMath");
        assert_eq!(math["c"][1], "\\pi r^2");
    }

    #[test]
    fn inline_classification_tags_export_as_individual_metadata_values() {
        let inline = export("`= tags {phd misc} daily daily\n").unwrap();
        let multiline = export("`= tags\n `- phd misc\n `- daily\n").unwrap();
        assert_eq!(inline["meta"]["tags"], multiline["meta"]["tags"]);
        assert_eq!(inline["meta"]["tags"]["c"].as_array().unwrap().len(), 2);
        assert_eq!(inline["meta"]["tags"]["c"][0]["c"], "phd misc");
    }

    #[test]
    fn lifts_typed_metadata_out_of_the_document_body() {
        let source = "`= title Rich `*{title}\n`= tags\n `- plumb\n `- tools\n\n`= macros\n `+\n  `+ `\"nearSet\"\n  `+ `\"\\mathscr{C}\"\n  `+ 0\n\n`= author\n `= name Alice\n\n`= source\n `\"\n  raw\n  \n  \n`= empty\n\n`- Section\n `+ section\n";
        let document = export(source).unwrap();

        assert_eq!(document["blocks"].as_array().unwrap().len(), 1);
        assert_eq!(document["blocks"][0]["t"], "Header");
        assert_eq!(document["meta"]["title"]["t"], "MetaInlines");
        assert_eq!(document["meta"]["tags"]["t"], "MetaList");
        assert_eq!(document["meta"]["tags"]["c"].as_array().unwrap().len(), 2);
        assert_eq!(document["meta"]["macros"]["t"], "MetaList");
        assert_eq!(document["meta"]["macros"]["c"][0]["t"], "MetaList");
        assert_eq!(document["meta"]["macros"]["c"][0]["c"][0]["c"], "nearSet");
        assert_eq!(
            document["meta"]["macros"]["c"][0]["c"][1]["c"],
            "\\mathscr{C}"
        );
        assert_eq!(document["meta"]["author"]["t"], "MetaMap");
        assert_eq!(
            document["meta"]["author"]["c"]["name"]["c"][0]["c"],
            "Alice"
        );
        assert_eq!(
            document["meta"]["source"],
            json!({
                "t": "MetaString",
                "c": "raw\n\n\n",
            })
        );
        assert_eq!(
            document["meta"]["empty"],
            json!({
                "t": "MetaString",
                "c": "",
            })
        );
    }

    #[test]
    fn inline_and_block_metadata_scalars_have_equal_values() {
        let inline = export("`= title\n inbox\n").unwrap();
        let block = export("`= title\n\n inbox\n").unwrap();
        assert_eq!(inline["meta"]["title"], block["meta"]["title"]);
        assert_eq!(inline["meta"]["title"]["c"][0]["c"], "inbox");
    }

    #[test]
    fn metadata_export_keeps_first_duplicate_and_rejects_unsupported_values() {
        let duplicate = export("`= title First\n`= title Second\n").unwrap();
        assert_eq!(duplicate["meta"]["title"]["c"][0]["c"], "First");

        let rendered_sequence = export("`= labels\n `- old-rendered-item\n");
        assert_eq!(
            rendered_sequence.unwrap_err(),
            "metadata field 'labels' has an unsupported value"
        );

        let unsupported = export("`= mixed\n\n paragraph\n `- child\n");
        assert_eq!(
            unsupported.unwrap_err(),
            "metadata field 'mixed' has an unsupported value"
        );
    }

    #[test]
    fn exports_single_citations_in_body_and_metadata_without_a_pandoc_reader() {
        let document = export("`= source `cite{roe2020}\n\nSee `cite{smith2004}.\n").unwrap();

        assert_eq!(document["meta"]["source"]["c"][0]["t"], "Cite");
        let cite = &document["blocks"][0]["c"][2];
        assert_eq!(cite["t"], "Cite");
        assert_eq!(cite["c"][0].as_array().unwrap().len(), 1);
        assert_eq!(cite["c"][0][0]["citationId"], "smith2004");
        assert_eq!(cite["c"][0][0]["citationMode"]["t"], "NormalCitation");
        assert!(cite["c"][0][0]["citationPrefix"]
            .as_array()
            .unwrap()
            .is_empty());
        assert!(cite["c"][0][0]["citationSuffix"]
            .as_array()
            .unwrap()
            .is_empty());
        assert_eq!(cite["c"][1][0]["c"], "[smith2004]");
    }
}
