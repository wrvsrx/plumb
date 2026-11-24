use std::ops::Range;

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveTime, TimeZone};
use plumb_syntax::{Block, Diagnostic, DiagnosticSeverity, Inline, ParsedBlock, SemanticDocument};
use crate::declarations::{AttrItem, AttrValue};
use serde::{Deserialize, Serialize};

use crate::tasks::{task_reference_fields, TaskDependency};
use crate::text::plain_text;
use crate::{
    MetadataOutput, MetadataValue, RelativeSemanticRecord, SemanticDiagnostics, SemanticRecordView,
    SemanticRecords,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventField {
    pub value: String,
    pub range: Range<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventRecord {
    /// Local semantic validity; workspace additionally validates references/categories.
    pub accounting_valid: bool,
    /// Own or nearest structural ancestor category within the syntax shard.
    /// Workspace accounting supplies the document default when absent.
    pub category: crate::Category,
    pub accounting_links: Vec<Range<usize>>,
    pub range: Range<usize>,
    pub marker_range: Range<usize>,
    pub selection_range: Range<usize>,
    pub title: String,
    pub details: String,
    pub depth: usize,
    pub id: Option<EventField>,
    pub uid: Option<EventField>,
    pub date: Option<EventField>,
    pub timezone: Option<EventField>,
    pub when: Option<EventField>,
    pub at: Option<EventField>,
    pub start: Option<EventField>,
    pub end: Option<EventField>,
    pub tasks: Vec<TaskDependency>,
    pub tasks_override: bool,
}

impl EventRecord {
    pub fn at_datetime(&self) -> Option<DateTime<FixedOffset>> {
        DateTime::parse_from_rfc3339(&self.at.as_ref()?.value).ok()
    }

    pub fn start_datetime(&self) -> Option<DateTime<FixedOffset>> {
        DateTime::parse_from_rfc3339(&self.start.as_ref()?.value).ok()
    }

    pub fn end_datetime(&self) -> Option<DateTime<FixedOffset>> {
        DateTime::parse_from_rfc3339(&self.end.as_ref()?.value).ok()
    }

    pub fn sort_datetime(&self) -> Option<DateTime<FixedOffset>> {
        self.at_datetime().or_else(|| self.start_datetime())
    }

    pub fn is_point(&self) -> bool {
        self.at.is_some() && self.start.is_none() && self.end.is_none()
    }

    pub fn is_running(&self) -> bool {
        self.at.is_none() && self.start.is_some() && self.end.is_none()
    }

    pub fn overlaps(&self, start: DateTime<FixedOffset>, end: DateTime<FixedOffset>) -> bool {
        if let Some(at) = self.at_datetime() {
            return at >= start && at < end;
        }
        let Some(event_start) = self.start_datetime() else {
            return false;
        };
        match self.end_datetime() {
            Some(event_end) if event_end > event_start => event_start < end && event_end > start,
            Some(_) => false,
            None => event_start < end,
        }
    }
}

impl RelativeSemanticRecord for EventRecord {
    fn start(&self) -> usize {
        self.range.start
    }

    fn shift(&mut self, delta: isize) {
        shift_events(std::slice::from_mut(self), delta);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EventOutput {
    pub events: EventRecords,
    pub diagnostics: SemanticDiagnostics,
}

pub type EventRecords = SemanticRecords<EventRecord>;
pub type EventRecordView<'a> = SemanticRecordView<'a, EventRecord>;

impl<'a> EventRecordView<'a> {
    pub fn category_declaration_ranges(self) -> impl Iterator<Item = Range<usize>> + 'a {
        let offset = self.offset;
        self.record
            .category
            .declarations
            .iter()
            .map(move |range| shifted_range(range, offset))
    }

    /// Time/accounting facts and contribution locations used by duration annotations.
    pub fn duration_inputs_equal(self, other: Self) -> bool {
        self.record.accounting_valid == other.record.accounting_valid
            && self.start_datetime() == other.start_datetime()
            && self.end_datetime() == other.end_datetime()
            && self.at_datetime().is_some() == other.at_datetime().is_some()
            && self.record.is_running() == other.record.is_running()
            && self.record.category == other.record.category
            && self.selection_range() == other.selection_range()
            && self
                .record
                .accounting_links
                .iter()
                .map(|r| shifted_range(r, self.offset))
                .eq(other
                    .record
                    .accounting_links
                    .iter()
                    .map(|r| shifted_range(r, other.offset)))
    }

    /// Inputs used by explicit task references and implicit contained-Link associations.
    pub fn reference_inputs_equal(self, other: EventRecordView<'_>) -> bool {
        self.range() == other.range()
            && self.record.tasks_override == other.record.tasks_override
            && self.record.tasks.len() == other.record.tasks.len()
            && self
                .record
                .tasks
                .iter()
                .zip(&other.record.tasks)
                .all(|(left, right)| {
                    left.source == right.source
                        && left.target == right.target
                        && shifted_range(&left.range, self.offset)
                            == shifted_range(&right.range, other.offset)
                        && left.path_range.as_ref().map(|range| shifted_range(range, self.offset)) == right.path_range.as_ref().map(|range| shifted_range(range, other.offset))
                        && left.id_range.as_ref().map(|range| shifted_range(range, self.offset)) == right.id_range.as_ref().map(|range| shifted_range(range, other.offset))
                })
    }

    pub fn task_reference_ranges(self) -> impl Iterator<Item = Range<usize>> + 'a {
        let offset = self.offset;
        self.record
            .tasks
            .iter()
            .map(move |task| shifted_range(&task.range, offset))
    }

    pub fn task_targets(self) -> impl Iterator<Item = &'a crate::TaskReferenceTarget> {
        self.record.tasks.iter().map(|task| &task.target)
    }

    pub fn at_datetime(self) -> Option<DateTime<FixedOffset>> {
        self.record.at_datetime()
    }

    pub fn start_datetime(self) -> Option<DateTime<FixedOffset>> {
        self.record.start_datetime()
    }

    pub fn end_datetime(self) -> Option<DateTime<FixedOffset>> {
        self.record.end_datetime()
    }

    pub fn start_value(self) -> Option<&'a str> {
        self.record.start.as_ref().map(|start| start.value.as_str())
    }

    pub fn range(self) -> Range<usize> {
        shifted_range(&self.record.range, self.offset)
    }

    pub fn selection_range(self) -> Range<usize> {
        shifted_range(&self.record.selection_range, self.offset)
    }

    pub fn title(self) -> &'a str {
        &self.record.title
    }

    pub fn id_value(self) -> Option<&'a str> {
        self.record.id.as_ref().map(|id| id.value.as_str())
    }

    pub fn depth(self) -> usize {
        self.record.depth
    }

    pub fn overlaps(self, start: DateTime<FixedOffset>, end: DateTime<FixedOffset>) -> bool {
        self.record.overlaps(start, end)
    }

    pub fn sort_datetime(self) -> Option<DateTime<FixedOffset>> {
        self.record.sort_datetime()
    }
}

impl SemanticRecords<EventRecord> {
    pub fn ranges(&self) -> Box<dyn Iterator<Item = Range<usize>> + '_> {
        Box::new(self.views().map(EventRecordView::range))
    }
}

pub fn analyze_events<'a>(
    valid: impl Into<SemanticDocument<'a>>,
    metadata: &MetadataOutput,
) -> EventOutput {
    let valid = valid.into();
    let source = valid.source();
    let document = valid.syntax();
    let mut output = EventOutput::default();
    let context = EventContext::from_metadata(metadata);
    let table_items = crate::table_structural_item_starts(valid);
    for block in document
        .blocks
        .iter()
        .filter(|block| !crate::is_document_declaration(block))
    {
        collect_blocks(
            source,
            std::slice::from_ref(block),
            0,
            &context,
            &table_items,
            &mut output,
        );
    }
    output
}

fn shift_events(events: &mut [EventRecord], delta: isize) {
    for event in events {
        event.category.shift(delta);
        for range in &mut event.accounting_links { shift_range(range, delta); }
        shift_range(&mut event.range, delta);
        shift_range(&mut event.marker_range, delta);
        shift_range(&mut event.selection_range, delta);
        for field in [
            &mut event.id,
            &mut event.uid,
            &mut event.date,
            &mut event.timezone,
            &mut event.when,
            &mut event.at,
            &mut event.start,
            &mut event.end,
        ] {
            if let Some(field) = field {
                shift_range(&mut field.range, delta);
            }
        }
        for task in &mut event.tasks {
            task.shift(delta);
        }
    }
}

fn shift_range(range: &mut Range<usize>, delta: isize) {
    range.start = range.start.checked_add_signed(delta).unwrap();
    range.end = range.end.checked_add_signed(delta).unwrap();
}

fn shifted_range(range: &Range<usize>, delta: isize) -> Range<usize> {
    range.start.checked_add_signed(delta).unwrap()..range.end.checked_add_signed(delta).unwrap()
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct EventContext {
    category: crate::Category,
    date: Option<String>,
    timezone: Option<String>,
}

pub(crate) fn same_document_context(a: &MetadataOutput, b: &MetadataOutput) -> bool {
    EventContext::from_metadata(a) == EventContext::from_metadata(b)
}

impl EventContext {
    fn from_metadata(metadata: &MetadataOutput) -> Self {
        let scalar = |key: &str| {
            if metadata
                .invalid_properties
                .iter()
                .any(|(invalid, _)| invalid.is_empty() || invalid == key)
            {
                return Some(String::new());
            }
            let entry = metadata
                .metadata
                .as_ref()?
                .entries
                .iter()
                .find(|entry| entry.key == key)?;
            match &entry.value {
                MetadataValue::Scalar { content, .. } => Some(plain_text(content)),
                MetadataValue::Verbatim { text, .. } => Some(text.clone()),
                _ => None,
            }
        };
        Self {
            category: crate::Category::default(),
            date: scalar("date"),
            timezone: scalar("timezone"),
        }
    }

    fn with_attributes(&self, attrs: &[AttrItem]) -> Self {
        Self {
            category: self.category.clone(),
            date: pair_value(attrs, "date")
                .map_or_else(|| self.date.clone(), |value| Some(value.decoded.clone())),
            timezone: pair_value(attrs, "timezone").map_or_else(
                || self.timezone.clone(),
                |value| Some(value.decoded.clone()),
            ),
        }
    }
}

fn collect_blocks(
    source: &str,
    blocks: &[Block],
    event_depth: usize,
    context: &EventContext,
    table_items: &std::collections::HashSet<usize>,
    output: &mut EventOutput,
) {
    for block in blocks {
        let Block::Parsed(block) = block else {
            continue;
        };
        let mut scoped_context = context.clone();
        let category = crate::Category::from_blocks(&block.children);
        if !category.declarations.is_empty() {
            scoped_context.category = category;
        }
        let Some(_) = &block.mark else {
            for child in crate::body_children(block) {
                collect_blocks(
                    source,
                    std::slice::from_ref(child),
                    event_depth,
                    &scoped_context,
                    table_items,
                    output,
                );
            }
            continue;
        };
        let scoped_context =
            scoped_context.with_attributes(&crate::block_declarations(block).items);
        let is_event = !table_items.contains(&block.range.start)
            && crate::list_item_facet(block) == crate::ListItemFacet::Event;

        if is_event {
            let diagnostic_start = output.diagnostics.len();
            let (mut event, argument_count, time_error) =
                event_record(source, block, event_depth, &scoped_context);
            if argument_count < 2 {
                output.diagnostics.push(Diagnostic {
                    code: "event.invalid-head-arity",
                    severity: DiagnosticSeverity::Warning,
                    message: "an event head requires a schedule followed by title content"
                        .to_string(),
                    range: block.content.range.clone(),
                    related: Vec::new(),
                });
            }
            collect_event_diagnostics(&event, time_error, output);
            event.accounting_valid = !output
                .diagnostics
                .iter()
                .skip(diagnostic_start)
                .any(|diagnostic| diagnostic.code != "event.ongoing");
            output.events.push(event);
        }
        for child in crate::body_children(block) {
            collect_blocks(
                source,
                std::slice::from_ref(child),
                event_depth + usize::from(is_event),
                &scoped_context,
                table_items,
                output,
            );
        }
    }
}

fn event_record(
    source: &str,
    block: &ParsedBlock,
    depth: usize,
    context: &EventContext,
) -> (EventRecord, usize, Option<EventWhenError>) {
    let mark = block.mark.as_ref().expect("event is a marked block");
    let attrs = crate::block_declarations(block);
    let date = text_field(&attrs.items, "date");
    let timezone = text_field(&attrs.items, "timezone");
    let uid = text_field(&attrs.items, "uid");
    let (when, title, selection_range, argument_count) = event_head(block);
    let resolved = resolve_when(
        when.as_ref(),
        date.as_ref()
            .map_or(context.date.as_deref(), |field| Some(&field.value)),
        timezone
            .as_ref()
            .map_or(context.timezone.as_deref(), |field| Some(&field.value)),
    );
    let time_error = resolved.as_ref().err().copied();
    let (at, start, end) = match resolved {
        Ok(ResolvedWhen::Running(value)) => (None, Some(resolved_field(value, &when)), None),
        Ok(ResolvedWhen::Point(value)) => (Some(resolved_field(value, &when)), None, None),
        Ok(ResolvedWhen::Interval(start, end)) => (
            None,
            Some(resolved_field(start, &when)),
            Some(resolved_field(end, &when)),
        ),
        Err(_) => (None, None, None),
    };
    let id = attrs.items.iter().find_map(|item| match item {
        AttrItem::Id {
            value, value_range, ..
        } => Some(EventField {
            value: value.clone(),
            range: value_range.clone(),
        }),
        _ => None,
    });
    (
        EventRecord {
            accounting_valid: true,
            category: context.category.clone(),
            accounting_links: block.content.items.iter().filter_map(|inline| match inline {
                Inline::Group { mark: Some(mark), range, content }
                    if mark.marker == "->" && !crate::has_embed_facet(content) => Some(range.clone()),
                Inline::Verbatim { mark: Some(mark), range, .. }
                    if mark.marker == "->" => Some(range.clone()),
                _ => None,
            }).collect(),
            range: block.range.clone(),
            marker_range: mark.range.clone(),
            selection_range,
            title,
            details: event_details(block),
            depth,
            id,
            uid,
            date,
            timezone,
            when,
            at,
            start,
            end,
            tasks: task_reference_fields(source, &block.children, "tasks"),
            tasks_override: crate::tasks::task_reference_property(&block.children, "tasks")
                .is_some(),
        },
        argument_count,
        time_error,
    )
}

fn event_head(block: &ParsedBlock) -> (Option<EventField>, String, Range<usize>, usize) {
    let view = crate::owner_semantic_view(&block.content);
    let arguments = view.split_first();
    let when = arguments.as_ref().and_then(|arguments| {
        let [Inline::Text { text, range }] = arguments.first.items.as_slice() else {
            return None;
        };
        Some(EventField {
            value: text.clone(),
            range: range.clone(),
        })
    });
    let title_range = arguments
        .as_ref()
        .and_then(|arguments| arguments.rest_range())
        .unwrap_or(block.content.range.end..block.content.range.end);
    let title = arguments
        .as_ref()
        .map(|arguments| arguments.rest_plain_text().trim().to_string())
        .unwrap_or_default();
    (when, title, title_range, view.positional.len())
}

fn event_details(owner: &ParsedBlock) -> String {
    let mut lines = Vec::new();
    for child in crate::body_children(owner) {
        collect_detail_lines(std::slice::from_ref(child), &mut lines);
    }
    lines.join("\n")
}

fn collect_detail_lines(blocks: &[Block], lines: &mut Vec<String>) {
    for block in blocks {
        match block {
            Block::Parsed(block) => {
                if crate::list_item_facet(block) == crate::ListItemFacet::Event {
                    continue;
                }
                let text = plain_text(&block.content).trim().to_string();
                if !text.is_empty() {
                    lines.push(text);
                }
                for child in crate::body_children(block) {
                    collect_detail_lines(std::slice::from_ref(child), lines);
                }
            }
            Block::Verbatim(block) => {
                if !block.text.is_empty() {
                    lines.push(block.text.clone());
                }
            }
        }
    }
}

fn pair_value<'a>(items: &'a [AttrItem], wanted: &str) -> Option<&'a AttrValue> {
    items.iter().find_map(|item| match item {
        AttrItem::Pair { key, value, .. } if key == wanted => Some(value),
        _ => None,
    })
}

fn text_field(items: &[AttrItem], key: &str) -> Option<EventField> {
    pair_value(items, key).map(event_field)
}

fn event_field(value: &AttrValue) -> EventField {
    EventField {
        value: value.decoded.clone(),
        range: value.range.clone(),
    }
}

fn collect_event_diagnostics(
    event: &EventRecord,
    time_error: Option<EventWhenError>,
    output: &mut EventOutput,
) {
    if event.is_running() {
        output.diagnostics.push(Diagnostic {
            code: "event.ongoing",
            severity: DiagnosticSeverity::Warning,
            message: "event has no end time; excluded from accounting and timeline checks"
                .to_string(),
            range: event.selection_range.clone(),
            related: Vec::new(),
        });
    }
    if event.when.is_none() {
        output.diagnostics.push(Diagnostic {
            code: "event.missing-time",
            severity: DiagnosticSeverity::Warning,
            message: "an event requires a schedule as its first head argument".to_string(),
            range: event.selection_range.clone(),
            related: Vec::new(),
        });
    }
    if event.title.is_empty() {
        output.diagnostics.push(Diagnostic {
            code: "event.missing-title",
            severity: DiagnosticSeverity::Warning,
            message: "an event requires a title after its schedule".to_string(),
            range: event.selection_range.clone(),
            related: Vec::new(),
        });
    }
    if event.uid.as_ref().is_some_and(|uid| uid.value.is_empty()) {
        let uid = event.uid.as_ref().expect("empty uid exists");
        output.diagnostics.push(Diagnostic {
            code: "event.invalid-uid",
            severity: DiagnosticSeverity::Warning,
            message: "an explicit event uid must not be empty".to_string(),
            range: uid.range.clone(),
            related: Vec::new(),
        });
    }

    if let (None, None, Some(when)) = (&event.at, &event.start, &event.when) {
        let code = match time_error {
            Some(EventWhenError::MissingDate) => "event.missing-date-context",
            Some(EventWhenError::InvalidDate) => "event.invalid-date",
            Some(EventWhenError::MissingTimezone) => "event.missing-timezone-context",
            Some(EventWhenError::InvalidTimezone) => "event.invalid-timezone",
            Some(EventWhenError::InvalidInterval) => "event.invalid-interval",
            Some(EventWhenError::InvalidWhen) | None => "event.invalid-when",
        };
        output.diagnostics.push(Diagnostic {
            code,
            severity: DiagnosticSeverity::Warning,
            message: "event schedule cannot be resolved from its head, date, and timezone"
                .to_string(),
            range: when.range.clone(),
            related: Vec::new(),
        });
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EventWhenError {
    MissingDate,
    InvalidDate,
    MissingTimezone,
    InvalidTimezone,
    InvalidWhen,
    InvalidInterval,
}

enum ResolvedWhen {
    Point(DateTime<FixedOffset>),
    Interval(DateTime<FixedOffset>, DateTime<FixedOffset>),
    Running(DateTime<FixedOffset>),
}

fn resolve_when(
    when: Option<&EventField>,
    date: Option<&str>,
    timezone: Option<&str>,
) -> Result<ResolvedWhen, EventWhenError> {
    let when = when.ok_or(EventWhenError::InvalidWhen)?;
    let (start, end) = match when.value.split_once("--") {
        Some((start, end)) if !start.is_empty() && !end.contains("--") => {
            (start, Some(end))
        }
        Some(_) => return Err(EventWhenError::InvalidWhen),
        None => (when.value.as_str(), None),
    };
    let start = resolve_start(start, date, timezone)?;
    let Some(end) = end else {
        return Ok(ResolvedWhen::Point(start));
    };
    if end.is_empty() {
        return Ok(ResolvedWhen::Running(start));
    }
    let end = if let Some((date, time)) = end.split_once('T') {
        let date = parse_date(date)?;
        let time = parse_time(time)?;
        local_datetime(date, time, *start.offset())?
    } else {
        let time = parse_time(end)?;
        let date = if time < start.time() {
            start
                .date_naive()
                .succ_opt()
                .ok_or(EventWhenError::InvalidInterval)?
        } else {
            start.date_naive()
        };
        local_datetime(date, time, *start.offset())?
    };
    if end <= start {
        return Err(EventWhenError::InvalidInterval);
    }
    Ok(ResolvedWhen::Interval(start, end))
}

fn resolve_start(
    value: &str,
    inherited_date: Option<&str>,
    inherited_timezone: Option<&str>,
) -> Result<DateTime<FixedOffset>, EventWhenError> {
    if let Some((date, time)) = value.split_once('T') {
        let date = parse_date(date).map_err(|_| EventWhenError::InvalidWhen)?;
        if let Ok(time) = parse_time(time) {
            return local_datetime(date, time, inherited_offset(inherited_timezone, None)?);
        }
        return parse_full_rfc3339(value);
    }

    let date = inherited_date.ok_or(EventWhenError::MissingDate)?;
    let (date, date_offset) = match parse_date(date) {
        Ok(date) => (date, None),
        Err(_) => {
            let datetime =
                DateTime::parse_from_rfc3339(date).map_err(|_| EventWhenError::InvalidDate)?;
            (datetime.date_naive(), Some(*datetime.offset()))
        }
    };
    local_datetime(
        date,
        parse_time(value)?,
        inherited_offset(inherited_timezone, date_offset)?,
    )
}

fn parse_date(value: &str) -> Result<NaiveDate, EventWhenError> {
    let bytes = value.as_bytes();
    if bytes.len() != 10
        || bytes.get(4) != Some(&b'-')
        || bytes.get(7) != Some(&b'-')
        || !bytes[..4].iter().all(u8::is_ascii_digit)
        || !bytes[5..7].iter().all(u8::is_ascii_digit)
        || !bytes[8..].iter().all(u8::is_ascii_digit)
    {
        return Err(EventWhenError::InvalidWhen);
    }
    NaiveDate::parse_from_str(value, "%Y-%m-%d").map_err(|_| EventWhenError::InvalidWhen)
}

fn inherited_offset(
    timezone: Option<&str>,
    fallback: Option<FixedOffset>,
) -> Result<FixedOffset, EventWhenError> {
    match timezone {
        Some(timezone) => DateTime::parse_from_rfc3339(&format!("2000-01-01T00:00:00{timezone}"))
            .map_err(|_| EventWhenError::InvalidTimezone)
            .map(|datetime| *datetime.offset()),
        None => fallback.ok_or(EventWhenError::MissingTimezone),
    }
}

fn parse_full_rfc3339(value: &str) -> Result<DateTime<FixedOffset>, EventWhenError> {
    let (_, time_and_offset) = value.split_once('T').ok_or(EventWhenError::InvalidWhen)?;
    let bytes = time_and_offset.as_bytes();
    if bytes.len() < 9
        || bytes.get(2) != Some(&b':')
        || bytes.get(5) != Some(&b':')
        || !bytes[..2].iter().all(u8::is_ascii_digit)
        || !bytes[3..5].iter().all(u8::is_ascii_digit)
        || !bytes[6..8].iter().all(u8::is_ascii_digit)
        || !matches!(bytes[8], b'Z' | b'+' | b'-' | b'.')
    {
        return Err(EventWhenError::InvalidWhen);
    }
    DateTime::parse_from_rfc3339(value).map_err(|_| EventWhenError::InvalidWhen)
}

fn parse_time(value: &str) -> Result<NaiveTime, EventWhenError> {
    let mut components = [0; 3];
    for (index, part) in value.split(':').enumerate() {
        let component = components
            .get_mut(index)
            .ok_or(EventWhenError::InvalidWhen)?;
        if part.len() != 2 || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(EventWhenError::InvalidWhen);
        }
        *component = part.parse().map_err(|_| EventWhenError::InvalidWhen)?;
    }
    NaiveTime::from_hms_opt(components[0], components[1], components[2])
        .ok_or(EventWhenError::InvalidWhen)
}

fn local_datetime(
    date: NaiveDate,
    time: NaiveTime,
    offset: FixedOffset,
) -> Result<DateTime<FixedOffset>, EventWhenError> {
    offset
        .from_local_datetime(&date.and_time(time))
        .single()
        .ok_or(EventWhenError::InvalidWhen)
}

fn resolved_field(value: DateTime<FixedOffset>, when: &Option<EventField>) -> EventField {
    EventField {
        value: value.to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
        range: when.as_ref().expect("resolved when exists").range.clone(),
    }
}

#[cfg(test)]
mod tests {
    use chrono::DateTime;
    use plumb_syntax::parse;

    use super::*;

    fn analyze(source: &str) -> EventOutput {
        let parsed = parse(source);
        assert!(parsed.is_valid(), "{:?}", parsed.diagnostics);
        let valid = parsed
            .valid_syntax()
            .expect("semantic analysis requires valid syntax");
        let metadata = crate::analyze_metadata(valid);
        analyze_events(valid, &metadata)
    }

    #[test]
    fn open_schedule_warns_without_inventing_end_or_reading_clock() {
        for time in [
            "08",
            "08:00",
            "08:00:30",
            "2026-07-30T08:00",
            "2026-07-30T08:00:00+08:00",
        ] {
            let source =
                format!("`= date 2026-07-30\n`= timezone +08:00\n\n`- {time}-- Working\n `+ event\n");
            let output = analyze(&source);
            let event = output.events.get(0).unwrap();
            assert_eq!(output.diagnostics.len(), 1, "{:?}", output.diagnostics);
            let diagnostic = output.diagnostics.iter().next().unwrap();
            assert_eq!(diagnostic.code, "event.ongoing");
            assert_eq!(diagnostic.severity, DiagnosticSeverity::Warning);
            assert_eq!(diagnostic.range, event.selection_range);
            assert_eq!(&source[diagnostic.range.clone()], "Working");
            assert_eq!(
                diagnostic.message,
                "event has no end time; excluded from accounting and timeline checks"
            );
            assert!(event.is_running());
            assert!(!event.is_point());
            assert!(event.start_datetime().is_some());
            assert!(event.end.is_none());
        }
        for start in ["1900-01-01T08:00:00Z", "2999-01-01T08:00:00Z"] {
            let source = format!("`- {start}-- Working\n `+ event\n");
            let output = analyze(&source);
            assert_eq!(output.diagnostics.len(), 1);
            assert_eq!(
                output.diagnostics.iter().next().unwrap().code,
                "event.ongoing"
            );
            let closed = analyze(&source.replace("-- Working", "--09:00 Working"));
            assert!(closed.diagnostics.is_empty(), "{:?}", closed.diagnostics);
        }
        for schedule in ["--", "--09:00", "08:00----", "25:00--"] {
            let output = analyze(&format!(
                "`= date 2026-07-30\n`= timezone +08:00\n`- {schedule} Bad\n `+ event\n"
            ));
            assert!(!output.diagnostics.is_empty(), "{schedule}");
            assert!(output.diagnostics.iter().all(|d| d.code != "event.ongoing"));
        }
        let output = analyze("`- 08:00-- Missing context\n `+ event\n");
        assert!(!output.diagnostics.is_empty());
    }

    #[test]
    fn time_components_accept_exactly_one_to_three_two_digit_fields() {
        for hour in 0..100 {
            assert_eq!(
                parse_time(&format!("{hour:02}")).ok(),
                NaiveTime::from_hms_opt(hour, 0, 0)
            );
            for minute in 0..100 {
                assert_eq!(
                    parse_time(&format!("{hour:02}:{minute:02}")).ok(),
                    NaiveTime::from_hms_opt(hour, minute, 0)
                );
                for second in 0..100 {
                    assert_eq!(
                        parse_time(&format!("{hour:02}:{minute:02}:{second:02}")).ok(),
                        NaiveTime::from_hms_opt(hour, minute, second)
                    );
                }
            }
        }
        for invalid in [
            "",
            ":",
            "::",
            "1",
            "001",
            "1:02",
            "01:2",
            "01:002",
            "01:02:3",
            "01:02:003",
            "01:02:03:04",
            "01:",
            ":02",
            "01::03",
            "01:02:",
            "+1",
            "-1",
            " 01",
            "01 ",
            "01: 02",
            "01\n",
            "a1",
            "01:ab",
            "01:02:a3",
            "\u{ff10}\u{ff11}",
            "01:\u{ff10}\u{ff12}",
            "01\0",
        ] {
            assert!(
                matches!(parse_time(invalid), Err(EventWhenError::InvalidWhen)),
                "{invalid:?}"
            );
        }
    }

    #[test]
    fn event_task_sequences_and_empty_properties_are_explicit_overrides() {
        for field in [
            " `= tasks {Project Plan.plumb} {other.plumb}\n",
            " `= tasks\n  `+ Project Plan.plumb\n  `+ other.plumb\n",
        ] {
            let source = format!("`- 2026-09-21T10:00 Work\n `+ event\n{field}");
            let output = analyze(&source);
            let event = output.events.get(0).unwrap();
            assert!(event.tasks_override);
            assert_eq!(
                event
                    .tasks
                    .iter()
                    .map(|reference| reference.source.as_str())
                    .collect::<Vec<_>>(),
                ["Project Plan.plumb", "other.plumb"]
            );
        }
        let output = analyze("`- 2026-09-21T10:00 Work\n `+ event\n `= tasks\n");
        let event = output.events.get(0).unwrap();
        assert!(event.tasks_override);
        assert_eq!(event.tasks[0].target, crate::TaskReferenceTarget::Invalid);
        let output =
            analyze("`- 2026-09-21T10:00 Work\n `+ event\n `= tasks other\n  `+ project.plumb\n");
        assert!(!output.events.get(0).unwrap().tasks_override);
    }

    #[test]
    fn collects_event_facets_ranges_and_task_references() {
        let source = "`= date 2026-07-30\n`= timezone +08:00\n\n`- 14:00--15:30 Review\n\n `+ event\n\n `@ review\n\n `= tasks #local Project A.plumb#remote\n\n `note Details\n\n `- 09:00 Follow-up\n\n  `+ event\n\n  `= date 2026-07-31\n";
        let output = analyze(source);
        assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
        assert_eq!(output.events.len(), 2);
        let event = output.events.get(0).unwrap();
        assert_eq!(event.title, "Review");
        assert_eq!(event.details, "Details");
        assert_eq!(event.id.as_ref().unwrap().value, "review");
        assert_eq!(
            event.start_datetime().unwrap().to_rfc3339(),
            "2026-07-30T14:00:00+08:00"
        );
        assert_eq!(
            output
                .events
                .get(1)
                .unwrap()
                .at_datetime()
                .unwrap()
                .to_rfc3339(),
            "2026-07-31T09:00:00+08:00"
        );
        assert_eq!(event.tasks.len(), 2);
        assert_eq!(event.tasks.get(1).unwrap().source, "Project A.plumb#remote");
        assert_eq!(output.events.get(1).unwrap().depth, 1);
    }

    #[test]
    fn diagnoses_invalid_event_heads_and_intervals() {
        let source = "`= date 2026-07-30\n`= timezone +08:00\n\n`node {10:00 Generic}\n\n `+ event\n\n`- 10:00 Valid\n\n `+ event\n\n`- {}\n\n `+ event\n\n`- tomorrow Invalid when\n\n `+ event\n\n`- 11:00--11:00 Empty interval\n\n `+ event\n";
        let output = analyze(source);
        assert_eq!(output.events.len(), 4);
        assert_eq!(
            output
                .diagnostics
                .iter()
                .map(|diagnostic| diagnostic.code)
                .collect::<Vec<_>>(),
            [
                "event.invalid-head-arity",
                "event.missing-time",
                "event.missing-title",
                "event.invalid-when",
                "event.invalid-interval",
            ]
        );
    }

    #[test]
    fn projects_direct_uid_property() {
        let source = "`= date 2026-07-30\n`= timezone +00:00\n\n`- 10:00 Review\n\n `+ event\n\n `= uid calendar@example\n";
        let output = analyze(source);
        assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
        assert_eq!(
            output.events.get(0).unwrap().uid.unwrap().value,
            "calendar@example"
        );
    }

    #[test]
    fn diagnoses_empty_explicit_uid_without_treating_it_as_missing() {
        let source = "`- 2026-07-30T10:00:00Z Review\n\n `+ event\n\n `= uid `\"\"\n";
        let output = analyze(source);
        assert_eq!(output.events.get(0).unwrap().uid.unwrap().value, "");
        assert_eq!(
            output
                .diagnostics
                .iter()
                .map(|diagnostic| diagnostic.code)
                .collect::<Vec<_>>(),
            ["event.invalid-uid"]
        );
    }

    #[test]
    fn overlap_uses_half_open_ranges_and_point_events() {
        let source = "`= date 2026-07-30\n`= timezone +00:00\n\n`- 10:00--11:00 Range\n\n `+ event\n\n`- 11:00 Point\n\n `+ event\n\n`- 23:40--00:00 Cross midnight\n\n `+ event\n";
        let output = analyze(source);
        let start = DateTime::parse_from_rfc3339("2026-07-30T10:30:00Z").unwrap();
        let end = DateTime::parse_from_rfc3339("2026-07-30T11:00:00Z").unwrap();
        assert!(output.events.get(0).unwrap().overlaps(start, end));
        assert!(!output.events.get(1).unwrap().overlaps(start, end));
        assert!(output.events.get(1).unwrap().is_point());
        assert!(!output.events.get(0).unwrap().is_running());
        assert_eq!(
            output
                .events
                .get(2)
                .unwrap()
                .end_datetime()
                .unwrap()
                .to_rfc3339(),
            "2026-07-31T00:00:00+00:00"
        );
    }

    #[test]
    fn old_datetime_fields_do_not_define_event_time() {
        let source = "`- Old title\n\n `+ event\n\n `= at 2026-07-30T10:00:00Z\n";
        let output = analyze(source);
        assert!(output.events.get(0).unwrap().sort_datetime().is_none());
        assert_eq!(
            output.diagnostics.get(0).unwrap().code,
            "event.missing-date-context"
        );
    }

    #[test]
    fn rfc3339_metadata_date_supplies_date_and_offset() {
        let source =
            "`= date `\"2026-07-30T09:15:00+08:00\"\n\n`- 23:40--00:00 Cross midnight\n\n `+ event\n";
        let output = analyze(source);
        assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
        assert_eq!(
            output
                .events
                .get(0)
                .unwrap()
                .start_datetime()
                .unwrap()
                .to_rfc3339(),
            "2026-07-30T23:40:00+08:00"
        );
        assert_eq!(
            output
                .events
                .get(0)
                .unwrap()
                .end_datetime()
                .unwrap()
                .to_rfc3339(),
            "2026-07-31T00:00:00+08:00"
        );
    }

    #[test]
    fn date_and_timezone_context_follow_tree_scope() {
        let source = "`= date 2026-07-30\n`= timezone +08:00\n\n`div\n `= date 2026-07-31\n\n `- 09:00 Inherited date\n\n  `+ event\n\n `- 10:00 Timezone override\n\n  `+ event\n\n  `= timezone +09:00\n\n  `- 11:00 Nested inheritance\n\n   `+ event\n\n`- 12:00 Root sibling\n\n `+ event\n";
        let output = analyze(source);
        assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
        assert_eq!(
            output
                .events
                .iter()
                .map(|event| event.sort_datetime().unwrap().to_rfc3339())
                .collect::<Vec<_>>(),
            [
                "2026-07-31T09:00:00+08:00",
                "2026-07-31T10:00:00+09:00",
                "2026-07-31T11:00:00+09:00",
                "2026-07-30T12:00:00+08:00",
            ]
        );
    }

    #[test]
    fn when_start_can_override_date_or_complete_datetime() {
        let source = "`= timezone +08:00\n\n`- 2026-05-02T08--09:20 Local hour\n\n `+ event\n\n`- 2026-05-02T08:22--09:20 Local minute\n\n `+ event\n\n`- 2026-05-02T08:22:31+08:00--09:20 Zoned\n\n `+ event\n\n`- 2026-05-02T23:22:31Z--09:20 Zoned overnight\n\n `+ event\n\n `= timezone invalid\n";
        let output = analyze(source);
        assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
        assert_eq!(
            output
                .events
                .iter()
                .map(|event| (
                    event.start_datetime().unwrap().to_rfc3339(),
                    event.end_datetime().unwrap().to_rfc3339(),
                ))
                .collect::<Vec<_>>(),
            [
                (
                    "2026-05-02T08:00:00+08:00".to_string(),
                    "2026-05-02T09:20:00+08:00".to_string(),
                ),
                (
                    "2026-05-02T08:22:00+08:00".to_string(),
                    "2026-05-02T09:20:00+08:00".to_string(),
                ),
                (
                    "2026-05-02T08:22:31+08:00".to_string(),
                    "2026-05-02T09:20:00+08:00".to_string(),
                ),
                (
                    "2026-05-02T23:22:31+00:00".to_string(),
                    "2026-05-03T09:20:00+00:00".to_string(),
                ),
            ]
        );
    }

    #[test]
    fn dated_when_end_inherits_start_offset_and_supports_multi_day_intervals() {
        let source = "`- 2026-05-02T08:22:31+08:00--2026-05-05T09:20:00 Multi-day\n\n `+ event\n\n`- 2026-05-02T23:22:31Z--2026-05-03T09:20 UTC\n\n `+ event\n";
        let output = analyze(source);
        assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
        assert_eq!(
            output
                .events
                .iter()
                .map(|event| event.end_datetime().unwrap().to_rfc3339())
                .collect::<Vec<_>>(),
            ["2026-05-05T09:20:00+08:00", "2026-05-03T09:20:00+00:00"]
        );
    }

    #[test]
    fn dated_when_end_rejects_timezone_and_non_increasing_intervals() {
        let source = "`- 2026-05-02T08:22:31+08:00--2026-05-03T09:20:00+08:00 Zoned end\n\n `+ event\n\n`- 2026-05-02T08:22:31+08:00--2026-05-01T09:20 Before start\n\n `+ event\n\n`- 2026-05-02T08:22:31+08:00--2026-05-02T08:22:31 Equal\n\n `+ event\n";
        let output = analyze(source);
        assert_eq!(
            output
                .diagnostics
                .iter()
                .map(|diagnostic| diagnostic.code)
                .collect::<Vec<_>>(),
            [
                "event.invalid-when",
                "event.invalid-interval",
                "event.invalid-interval",
            ]
        );
        assert!(output.events.iter().all(|event| event.start.is_none()));
    }

    #[test]
    fn zoned_when_start_requires_full_rfc3339_time() {
        let source =
            "`- 2026-05-02T08+08:00 Hour\n\n `+ event\n\n`- 2026-05-02T08:22+08:00 Minute\n\n `+ event\n";
        let output = analyze(source);
        assert_eq!(
            output
                .diagnostics
                .iter()
                .map(|diagnostic| diagnostic.code)
                .collect::<Vec<_>>(),
            ["event.invalid-when", "event.invalid-when"]
        );
        assert!(output.events.iter().all(|event| event.at.is_none()));
    }

    #[test]
    fn complete_when_point_needs_no_inherited_context() {
        let output = analyze("`- 2026-05-02T08:22:31+08:00 Point\n\n `+ event\n");
        assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
        assert_eq!(
            output
                .events
                .get(0)
                .unwrap()
                .at_datetime()
                .unwrap()
                .to_rfc3339(),
            "2026-05-02T08:22:31+08:00"
        );
    }

    #[test]
    fn metadata_uid_links_have_no_event_semantics() {
        let source = "`= date 2026-07-30\n`= timezone +08:00\n`= event-uids\n\n `- `->{mapped@example #review}\n\n  `+ event\n\n`- 09:00 Review\n\n `+ event\n\n `@ review\n\n `= uid inline@example\n";
        let output = analyze(source);
        assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
        assert_eq!(output.events.get(0).unwrap().title, "Review");
        assert_eq!(
            output.events.get(0).unwrap().uid.unwrap().value,
            "inline@example"
        );
    }
}
