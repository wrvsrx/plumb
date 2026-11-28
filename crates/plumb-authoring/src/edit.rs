//! The unified declaration transaction (authoring architecture 4.1 and 4.2).
//!
//! Every id, facet and property write goes through one transaction model
//! regardless of whether the owner is an in-memory [`OwnedBlock`], a parsed
//! block of a green revision or the document root. Matching, value shapes,
//! authoring order and property alignment are decided here once; only the
//! projection to owned children or to `plumb-edit` child transactions differs.
use std::ops::Range;

use plumb_edit::{
    align_owned_blocks, edit_green_owner_children, edit_green_root_children,
    green_owner_child_entries, green_root_child_entries, owned_alignment_run,
    owned_positional_indices, owned_second_column, ranked_child_slot, ChildEdit, ChildRanking, EditError, OwnedBlock,
    OwnedInline, TextEdit,
};
use plumb_syntax::GreenDocument;

use crate::declarations::{
    declaration_ranking, owned_block_declaration, owned_declaration, owned_inline_declaration,
    raw_wrapper, OwnedAttribute, OwnedDeclaration, OwnedDeclarationValue, OwnedValue,
    DECLARATION_MARKERS, FACET, ID, PROPERTY,
};
use crate::root::{facet_name, root_declaration_region, root_property_key, root_ranking, ROOT_MARKERS};

/// One declaration intent of a transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeclarationEdit {
    /// Insert the direct id, or replace a different one in place.
    SetId(String),
    /// Remove every direct leaf id.
    RemoveId,
    /// Insert a missing facet, or remove every facet with this name.
    SetFacet { name: String, present: bool },
    /// Insert, or replace in place, the property with this key.
    SetProperty(OwnedDeclaration),
    /// Remove every property with this key.
    RemoveProperty(String),
    /// Append one item to the property's list value.
    AppendPropertyItem { key: String, item: String },
}

impl DeclarationEdit {
    pub fn property(key: impl Into<String>, value: impl Into<String>) -> Self {
        Self::SetProperty(OwnedDeclaration::scalar(key, value))
    }

    pub fn remove_property(key: impl Into<String>) -> Self {
        Self::RemoveProperty(key.into())
    }

    pub fn facet(name: impl Into<String>) -> Self {
        Self::SetFacet {
            name: name.into(),
            present: true,
        }
    }

    pub fn remove_facet(name: impl Into<String>) -> Self {
        Self::SetFacet {
            name: name.into(),
            present: false,
        }
    }

    pub fn id(id: impl Into<String>) -> Self {
        Self::SetId(id.into())
    }

    /// A reference-valued property: removed when empty, scalar for one value
    /// and a sequence for several.
    pub fn references(key: impl Into<String>, values: &[String]) -> Self {
        let key = key.into();
        match values {
            [] => Self::RemoveProperty(key),
            [value] => Self::SetProperty(OwnedDeclaration::scalar(key, value)),
            values => Self::SetProperty(OwnedDeclaration::sequence(key, values.iter().cloned())),
        }
    }

    /// Remove the declaration that `attribute` would write.
    pub fn removing(attribute: &OwnedAttribute) -> Self {
        match attribute {
            OwnedAttribute::Id(_) => Self::RemoveId,
            OwnedAttribute::Class(name) => Self::remove_facet(name.clone()),
            OwnedAttribute::Pair { key, .. } => Self::RemoveProperty(key.clone()),
        }
    }

    fn touches_property(&self) -> bool {
        matches!(
            self,
            Self::SetProperty(_) | Self::RemoveProperty(_) | Self::AppendPropertyItem { .. }
        )
    }
}

impl From<OwnedAttribute> for DeclarationEdit {
    fn from(attribute: OwnedAttribute) -> Self {
        match attribute {
            OwnedAttribute::Id(id) => Self::SetId(id),
            OwnedAttribute::Class(name) => Self::facet(name),
            OwnedAttribute::Pair { key, value } => {
                let (OwnedValue::Bare(value) | OwnedValue::Quoted(value)) = value;
                Self::property(key, value)
            }
        }
    }
}

/// Automatic alignment of property runs affected by a declaration edit.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum PropertyAlignment {
    Always,
    #[default]
    Preserve,
    Never,
}

/// Caller policy of a declaration transaction.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DeclarationEditOptions {
    pub property_alignment: PropertyAlignment,
}

/// The owner of a green declaration transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeclarationOwner {
    /// The document root; the cursor selects the root declaration region.
    Root { cursor: Option<usize> },
    /// The complete parsed block at this absolute range.
    Block(Range<usize>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Kind {
    /// A sibling that is not a declaration; it never matches but keeps its place.
    Opaque,
    Existing(OwnedBlock),
    New,
}

#[derive(Debug, Clone)]
struct Entry {
    kind: Kind,
    range: Option<Range<usize>>,
    /// `None` for an opaque sibling or a removed declaration.
    current: Option<OwnedBlock>,
    /// Inside the region where new declarations may be placed.
    scope: bool,
    /// A property change happened at this entry.
    touched: bool,
    second_column: Option<usize>,
}

impl Entry {
    fn existing(range: Option<Range<usize>>, block: OwnedBlock, scope: bool) -> Self {
        Self {
            kind: Kind::Existing(block.clone()),
            range,
            current: Some(block),
            scope,
            touched: false,
            second_column: None,
        }
    }

    fn opaque(range: Range<usize>, scope: bool) -> Self {
        Self {
            kind: Kind::Opaque,
            range: Some(range),
            current: None,
            scope,
            touched: false,
            second_column: None,
        }
    }

    fn live(&self) -> bool {
        matches!(self.kind, Kind::Opaque) || self.current.is_some()
    }
}

/// Placeholder for an opaque sibling: unranked and never aligned.
fn opaque_placeholder() -> OwnedBlock {
    OwnedBlock::Verbatim {
        marker: None,
        text: String::new(),
    }
}

struct Transaction<'a> {
    entries: Vec<Entry>,
    ranking: ChildRanking<'a>,
    /// Region start of new declarations when no anchor exists.
    region_start: usize,
    root: bool,
}

impl Transaction<'_> {
    fn matching(&self, predicate: impl Fn(&OwnedBlock) -> bool) -> Vec<usize> {
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.current.as_ref().is_some_and(&predicate))
            .map(|(index, _)| index)
            .collect()
    }

    fn property_matches(&self, key: &str) -> Vec<usize> {
        self.matching(|block| root_property_key(block).as_deref() == Some(key))
    }

    fn insert(&mut self, block: OwnedBlock, touched: bool) -> Result<(), EditError> {
        let rank = self
            .ranking
            .rank_owned(&block)
            .ok_or(EditError::GeneratedInvalid)?;
        let anchors = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.scope && !matches!(entry.kind, Kind::New) && entry.live())
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        let anchor_blocks = anchors
            .iter()
            .map(|index| {
                self.entries[*index]
                    .current
                    .clone()
                    .unwrap_or_else(opaque_placeholder)
            })
            .collect::<Vec<_>>();
        let slot = ranked_child_slot(&anchor_blocks, rank, self.ranking);
        let mut position = if let Some(anchor) = anchors.get(slot) {
            *anchor
        } else if let Some(last) = anchors.last() {
            last + 1
        } else {
            self.entries
                .iter()
                .position(|entry| {
                    !matches!(entry.kind, Kind::New)
                        && entry
                            .range
                            .as_ref()
                            .is_some_and(|range| range.start >= self.region_start)
                })
                .unwrap_or(self.entries.len())
        };
        // New declarations sharing a slot are stably ordered by rank.
        let new_rank = |entry: &Entry| match entry.kind {
            Kind::New => entry
                .current
                .as_ref()
                .and_then(|block| self.ranking.rank_owned(block)),
            _ => None,
        };
        while position > 0 && new_rank(&self.entries[position - 1]).is_some_and(|other| other > rank)
        {
            position -= 1;
        }
        while position < self.entries.len()
            && new_rank(&self.entries[position]).is_some_and(|other| other <= rank)
        {
            position += 1;
        }
        self.entries.insert(
            position,
            Entry {
                kind: Kind::New,
                range: None,
                current: Some(block),
                scope: true,
                touched,
                second_column: None,            },
        );
        Ok(())
    }

    fn replace(&mut self, index: usize, block: OwnedBlock, touched: bool) {
        let entry = &mut self.entries[index];
        entry.current = Some(block);
        entry.touched |= touched;
    }

    fn remove(&mut self, index: usize, touched: bool) {
        let entry = &mut self.entries[index];
        entry.current = None;
        entry.touched |= touched;
    }

    fn apply(&mut self, intent: &DeclarationEdit) -> Result<(), EditError> {
        let touched = intent.touches_property();
        match intent {
            DeclarationEdit::SetProperty(declaration) => {
                let block = declaration.clone().into_block()?;
                match self.property_matches(&declaration.key).as_slice() {
                    [] => self.insert(block, touched)?,
                    [index] => {
                        let current = self.entries[*index].current.as_ref().unwrap();
                        // An unrepresentable value is never silently discarded.
                        let existing =
                            owned_block_declaration(current).ok_or(EditError::GeneratedInvalid)?;
                        if existing != *declaration {
                            self.replace(*index, block, touched);
                        }
                    }
                    _ => return Err(EditError::GeneratedInvalid),
                }
            }
            DeclarationEdit::RemoveProperty(key) => {
                for index in self.property_matches(key) {
                    self.remove(index, touched);
                }
            }
            DeclarationEdit::AppendPropertyItem { key, item } => {
                if key.is_empty() || item.is_empty() {
                    return Err(EditError::GeneratedInvalid);
                }
                match self.property_matches(key).as_slice() {
                    [] => self.insert(OwnedDeclaration::scalar(key, item).into_block()?, touched)?,
                    [index] => {
                        let existing =
                            owned_block_declaration(self.entries[*index].current.as_ref().unwrap())
                                .ok_or(EditError::GeneratedInvalid)?;
                        let value = match existing.value {
                            OwnedDeclarationValue::Scalar(value) => {
                                OwnedDeclarationValue::List(vec![value, item.clone()])
                            }
                            OwnedDeclarationValue::List(mut items) => {
                                items.push(item.clone());
                                OwnedDeclarationValue::List(items)
                            }
                            OwnedDeclarationValue::Sequence(mut items) => {
                                items.push(item.clone());
                                OwnedDeclarationValue::Sequence(items)
                            }
                        };
                        let block = OwnedDeclaration {
                            key: key.clone(),
                            value,
                        }
                        .into_block()?;
                        self.replace(*index, block, touched);
                    }
                    _ => return Err(EditError::GeneratedInvalid),
                }
            }
            DeclarationEdit::SetFacet { name, present } => {
                if name.is_empty() {
                    return Err(EditError::GeneratedInvalid);
                }
                let matches = self.matching(|block| facet_name(block).as_deref() == Some(name));
                if *present {
                    if matches.is_empty() {
                        let mut block = OwnedBlock::marked(FACET, "");
                        block.set_head_text_arguments([name]);
                        self.insert(block, false)?;
                    }
                } else {
                    for index in matches {
                        self.remove(index, false);
                    }
                }
            }
            DeclarationEdit::SetId(id) => {
                if self.root || id.is_empty() {
                    return Err(EditError::GeneratedInvalid);
                }
                let matches =
                    self.matching(|block| matches!(owned_declaration(block), Some(OwnedAttribute::Id(_))));
                match matches.as_slice() {
                    [] => self.insert(OwnedBlock::marked(ID, id), false)?,
                    [index] => {
                        let current = self.entries[*index].current.as_ref().unwrap();
                        if owned_declaration(current) != Some(OwnedAttribute::Id(id.clone())) {
                            self.replace(*index, OwnedBlock::marked(ID, id), false);
                        }
                    }
                    _ => return Err(EditError::GeneratedInvalid),
                }
            }
            DeclarationEdit::RemoveId => {
                if self.root {
                    return Err(EditError::GeneratedInvalid);
                }
                for index in
                    self.matching(|block| matches!(owned_declaration(block), Some(OwnedAttribute::Id(_))))
                {
                    self.remove(index, false);
                }
            }
        }
        Ok(())
    }

    /// Realign every property run affected by a property change.
    fn align(&mut self, mode: PropertyAlignment) {
        if mode == PropertyAlignment::Never || !self.entries.iter().any(|entry| entry.touched) {
            return;
        }
        let live = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.live())
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        let mut sequence = live
            .iter()
            .map(|index| {
                self.entries[*index]
                    .current
                    .clone()
                    .unwrap_or_else(opaque_placeholder)
            })
            .collect::<Vec<_>>();
        let mut targets = Vec::new();
        for (index, entry) in self.entries.iter().enumerate() {
            if !entry.touched {
                continue;
            }
            let position = live.partition_point(|live| *live < index);
            if entry.current.is_some() {
                targets.push(position);
                // A row that becomes ineligible splits its original run.
                if property_alignment_columns(&sequence[position]).is_none()
                    && matches!(&entry.kind, Kind::Existing(original)
                        if owned_second_column(original, &property_alignment_columns).is_some())
                {
                    if position > 0 {
                        targets.push(position - 1);
                    }
                    if position + 1 < sequence.len() {
                        targets.push(position + 1);
                    }
                }
            } else {
                // A removed row: the row now at its position, else the one before.
                if position < sequence.len() && property_alignment_columns(&sequence[position]).is_some()
                {
                    targets.push(position);
                } else if position > 0 {
                    targets.push(position - 1);
                }
            }
        }
        let mut origins = vec![None; self.entries.len()];
        if mode == PropertyAlignment::Preserve {
            let mut group = Vec::new();
            let record = |group: &mut Vec<(usize, usize)>, origins: &mut [Option<bool>]| {
                if let Some((_, first)) = group.first() {
                    let aligned = group.iter().all(|(_, column)| column == first);
                    for (index, _) in group.drain(..) {
                        origins[index] = Some(aligned);
                    }
                }
            };
            for (index, entry) in self.entries.iter().enumerate() {
                match &entry.kind {
                    Kind::New => continue,
                    Kind::Existing(block) => {
                        let column = if entry.range.is_some() {
                            entry.second_column
                        } else {
                            owned_second_column(block, &property_alignment_columns)
                        };
                        if let Some(column) = column {
                            group.push((index, column));
                            continue;
                        }
                    }
                    Kind::Opaque => {}
                }
                record(&mut group, &mut origins);
            }
            record(&mut group, &mut origins);
        }
        targets.sort_unstable();
        let mut processed_end = 0;
        for position in targets {
            if position < processed_end {
                continue;
            }
            let Some((run, columns)) = owned_alignment_run(&sequence, position, &property_alignment_columns) else {
                continue;
            };
            processed_end = run.end;
            let mut prior = live[run.clone()].iter().filter_map(|index| origins[*index]).peekable();
            if mode == PropertyAlignment::Always || prior.peek().is_none() || prior.any(|aligned| aligned) {
                for block in &mut sequence[run.clone()] {
                    into_first_rest(block);
                }
                align_owned_blocks(&mut sequence[run], columns);
            }
        }
        for (index, block) in live.into_iter().zip(sequence) {
            if !matches!(self.entries[index].kind, Kind::Opaque) {
                self.entries[index].current = Some(block);
            }
        }
    }

    /// Child edits for a green owner transaction.
    fn changes(self) -> Vec<ChildEdit> {
        let mut changes = Vec::new();
        for entry in self.entries {
            match (entry.kind, entry.range, entry.current) {
                (Kind::Opaque, ..) => {}
                (Kind::New, _, Some(block)) => changes.push(ChildEdit::Insert(block)),
                (Kind::Existing(_), Some(range), None) => changes.push(ChildEdit::Remove(range)),
                (Kind::Existing(original), Some(range), Some(block)) => {
                    if original != block
                        && original.format().ok() != block.format().ok()
                    {
                        changes.push(ChildEdit::Replace { range, block });
                    }
                }
                _ => {}
            }
        }
        changes
    }
}

/// Alignment columns of a property row under the FirstRest split: a leaf `=`
/// owner without inline declaration members whose key is separated from a
/// nonempty value by spaces.
fn property_alignment_columns(block: &OwnedBlock) -> Option<usize> {
    let OwnedBlock::Parsed {
        marker: Some(marker),
        head,
        children,
        raw: None,
    } = block
    else {
        return None;
    };
    if marker != PROPERTY || !children.is_empty() || head.iter().any(|inline| owned_inline_declaration(inline) || matches!(inline, OwnedInline::SoftBreak)) {
        return None;
    }
    let positions = owned_positional_indices(head);
    let (first, second) = (*positions.first()?, *positions.get(1)?);
    head[first + 1..second]
        .iter()
        .any(|inline| matches!(inline, OwnedInline::Space(_)))
        .then_some(2)
}

/// Rewrite a property row head as key, separator and the remaining value so
/// the owned alignment treats the value as one column.
fn into_first_rest(block: &mut OwnedBlock) {
    let OwnedBlock::Parsed { head, .. } = block else {
        return;
    };
    if head
        .iter()
        .any(|inline| matches!(inline, OwnedInline::ArgumentSeparator))
    {
        return;
    }
    let positions = owned_positional_indices(head);
    let (Some(first), Some(second)) = (positions.first().copied(), positions.get(1).copied()) else {
        return;
    };
    let rest = head.split_off(second);
    head.truncate(first + 1);
    head.push(OwnedInline::Space(" ".into()));
    head.push(OwnedInline::ArgumentSeparator);
    head.extend(rest);
}

fn align_property_run(blocks: &mut [OwnedBlock], index: usize) {
    let Some((run, columns)) = owned_alignment_run(blocks, index, &property_alignment_columns) else {
        return;
    };
    for block in &mut blocks[run.clone()] {
        into_first_rest(block);
    }
    align_owned_blocks(&mut blocks[run], columns);
}

/// Apply a declaration transaction to an owned block's direct children.
/// Returns whether the owned tree changed.
pub fn edit_owned_declarations(
    block: &mut OwnedBlock,
    intents: &[DeclarationEdit],
    options: DeclarationEditOptions,
) -> Result<bool, EditError> {
    if intents.is_empty() {
        return Ok(false);
    }
    if matches!(block, OwnedBlock::Verbatim { .. }) {
        let mut wrapped = raw_wrapper(block.clone());
        edit_owned_declarations(&mut wrapped, intents, options)?;
        let changed = wrapped
            .children_mut()
            .is_some_and(|children| !children.is_empty());
        if changed {
            *block = wrapped;
        }
        return Ok(changed);
    }
    let Some(children) = block.children_mut() else {
        return Err(EditError::GeneratedInvalid);
    };
    let mut transaction = Transaction {
        entries: children
            .iter()
            .map(|child| Entry::existing(None, child.clone(), true))
            .collect(),
        ranking: declaration_ranking(),
        region_start: 0,
        root: false,
    };
    for intent in intents {
        transaction.apply(intent)?;
    }
    transaction.align(options.property_alignment);
    let updated = transaction
        .entries
        .into_iter()
        .filter_map(|entry| entry.current)
        .collect::<Vec<_>>();
    let changed = updated != *children;
    *children = updated;
    Ok(changed)
}

/// Apply a declaration transaction to a parsed block or the document root of
/// a valid green revision, returning non-overlapping source-ordered edits.
pub fn edit_green_declarations(
    document: &GreenDocument,
    owner: DeclarationOwner,
    intents: &[DeclarationEdit],
    options: DeclarationEditOptions,
) -> Result<Vec<TextEdit>, EditError> {
    if !document.is_valid() {
        return Err(EditError::GeneratedInvalid);
    }
    let property_split = |row: &plumb_syntax::ParsedBlock| {
        if row.mark.as_ref()?.marker != PROPERTY {
            return None;
        }
        crate::alignment_split(row)
    };
    let alignment = (options.property_alignment == PropertyAlignment::Preserve
        && intents.iter().any(DeclarationEdit::touches_property))
        .then_some(&property_split as plumb_edit::AlignmentPolicy<'_>);
    match owner {
        DeclarationOwner::Block(range) => {
            let entries = green_owner_child_entries(document, range.clone(), DECLARATION_MARKERS, alignment)?
                .into_iter()
                .map(|child| match child.block {
                    Some(block) => Entry { second_column: child.second_column, ..Entry::existing(Some(child.range), block, true) },
                    None => Entry::opaque(child.range, true),
                })
                .collect();
            let mut transaction = Transaction {
                entries,
                ranking: declaration_ranking(),
                region_start: range.start,
                root: false,
            };
            for intent in intents {
                transaction.apply(intent)?;
            }
            transaction.align(options.property_alignment);
            let changes = transaction.changes();
            if changes.is_empty() {
                return Ok(Vec::new());
            }
            edit_green_owner_children(document, range, &changes, declaration_ranking())
        }
        DeclarationOwner::Root { cursor } => {
            let region = root_declaration_region(document, cursor);
            if cursor.is_some()
                && region.is_none()
                && !(cursor == Some(0) && root_declaration_region(document, None).is_none())
            {
                return Err(EditError::InvalidRange);
            }
            let region = region.unwrap_or(0..0);
            let entries = green_root_child_entries(document, ROOT_MARKERS, alignment)?
                .into_iter()
                .map(|child| {
                    let scope = region.start <= child.range.start && child.range.end <= region.end;
                    match child.block {
                        Some(block) => Entry { second_column: child.second_column, ..Entry::existing(Some(child.range), block, scope) },
                        None => Entry::opaque(child.range, scope),
                    }
                })
                .collect();
            let mut transaction = Transaction {
                entries,
                ranking: root_ranking(),
                region_start: region.start,
                root: true,
            };
            for intent in intents {
                transaction.apply(intent)?;
            }
            transaction.align(options.property_alignment);
            let changes = transaction.changes();
            if changes.is_empty() {
                return Ok(Vec::new());
            }
            edit_green_root_children(document, region, &changes, root_ranking())
        }
    }
}

/// Build the direct declarations of a freshly authored owner.
pub fn with_declarations(
    mut block: OwnedBlock,
    intents: &[DeclarationEdit],
    options: DeclarationEditOptions,
) -> Result<OwnedBlock, EditError> {
    edit_owned_declarations(&mut block, intents, options)?;
    Ok(block)
}

/// Freshly authored document metadata properties in order.
pub fn metadata_associations(
    entries: &[(&str, &str)],
    options: DeclarationEditOptions,
) -> Vec<OwnedBlock> {
    let mut blocks = entries
        .iter()
        .map(|(key, value)| crate::declarations::association(*key, *value))
        .collect::<Vec<_>>();
    if options.property_alignment != PropertyAlignment::Never && !blocks.is_empty() {
        align_property_run(&mut blocks, 0);
    }
    blocks
}
