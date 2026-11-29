//! Marker-opaque ordering and mutation of an owner's direct children.
//!
//! The caller decides which children take part in ordering and what their
//! ranks mean; this module only places new children, keeps existing children
//! where they are, and chooses separators from sibling syntax.
use super::*;

/// Caller-provided ordering of an owner's direct children.
///
/// Only children whose marker is listed in `markers` are owned and ranked;
/// other children never take part in ordering and are not materialized.
#[derive(Clone, Copy)]
pub struct ChildRanking<'a> {
    pub markers: &'a [&'a str],
    pub rank: &'a dyn Fn(&OwnedBlock) -> Option<u8>,
}

impl ChildRanking<'_> {
    fn listed(&self, marker: Option<&str>) -> bool {
        marker.is_some_and(|marker| self.markers.contains(&marker))
    }

    /// The rank of `block`, or `None` when its marker is not listed.
    pub fn rank_owned(&self, block: &OwnedBlock) -> Option<u8> {
        let marker = match block {
            OwnedBlock::Parsed { marker, .. } | OwnedBlock::Verbatim { marker, .. } => {
                marker.as_deref()
            }
        };
        if self.listed(marker) {
            (self.rank)(block)
        } else {
            None
        }
    }

    pub(crate) fn rank_syntax(&self, source: &str, block: &Block) -> Option<u8> {
        let marker = match block {
            Block::Parsed(block) => block.mark.as_ref().map(|mark| mark.marker.as_str()),
            Block::Verbatim(block) => block.mark.as_ref().map(|mark| mark.marker.as_str()),
        };
        if self.listed(marker) {
            (self.rank)(&OwnedBlock::from_syntax(source, block))
        } else {
            None
        }
    }
}

/// Where a new ranked child belongs among an owner's direct children.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChildSlot {
    /// Directly after the ranked child at this index.
    After(usize),
    /// Directly before the ranked child at this index, which is not preceded
    /// by another ranked child.
    Before(usize),
    /// The owner has no ranked child: directly after the owner head.
    Head,
}

impl ChildSlot {
    pub(crate) fn index(self) -> usize {
        match self {
            Self::After(index) => index + 1,
            Self::Before(index) => index,
            Self::Head => 0,
        }
    }
}

/// The child slot policy: before the first ranked child with a larger rank,
/// otherwise after the last ranked child, otherwise after the head. A slot
/// directly following another ranked child is anchored to that child so the
/// separators match the run it joins. Existing children never move.
pub(crate) fn child_slot(ranks: impl IntoIterator<Item = Option<u8>>, rank: u8) -> ChildSlot {
    let mut last = None;
    let mut previous_is_ranked = false;
    for (index, item) in ranks.into_iter().enumerate() {
        if let Some(item) = item {
            if item > rank {
                return if previous_is_ranked {
                    ChildSlot::After(index - 1)
                } else {
                    ChildSlot::Before(index)
                };
            }
            last = Some(index);
        }
        previous_is_ranked = item.is_some();
    }
    last.map_or(ChildSlot::Head, ChildSlot::After)
}

/// Index at which a new child of `rank` belongs among `children`.
pub fn ranked_child_slot(children: &[OwnedBlock], rank: u8, ranking: ChildRanking<'_>) -> usize {
    child_slot(children.iter().map(|child| ranking.rank_owned(child)), rank).index()
}

impl OwnedBlock {
    /// Insert `child` at its slot among this owner's direct children and
    /// return its index. Returns `None` (and drops nothing) for a verbatim
    /// block or an unranked child.
    pub fn insert_ranked_child(
        &mut self,
        child: OwnedBlock,
        ranking: ChildRanking<'_>,
    ) -> Option<usize> {
        let rank = ranking.rank_owned(&child)?;
        let Self::Parsed { children, .. } = self else {
            return None;
        };
        let index = child_slot(children.iter().map(|child| ranking.rank_owned(child)), rank).index();
        children.insert(index, child);
        Some(index)
    }

    /// Stable-sort freshly built children by rank: ranked children first in
    /// rank order, followed by unranked children in their given order.
    pub fn with_ranked_children(
        self,
        mut ranked: Vec<OwnedBlock>,
        ranking: ChildRanking<'_>,
    ) -> Self {
        ranked.sort_by_key(|child| ranking.rank_owned(child).unwrap_or(u8::MAX));
        match self {
            Self::Parsed {
                marker,
                head,
                mut children,
                raw,
            } => {
                ranked.append(&mut children);
                Self::Parsed {
                    marker,
                    head,
                    children: ranked,
                    raw,
                }
            }
            verbatim => verbatim,
        }
    }
}

/// A direct child of an owner in a green revision, owned with its absolute range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GreenChild {
    pub range: Range<usize>,
    pub block: OwnedBlock,
}

fn listed_marker(block: &Block, markers: &[&str]) -> bool {
    let marker = match block {
        Block::Parsed(block) => block.mark.as_ref().map(|mark| mark.marker.as_str()),
        Block::Verbatim(block) => block.mark.as_ref().map(|mark| mark.marker.as_str()),
    };
    marker.is_some_and(|marker| markers.contains(&marker))
}

/// Direct children of a parsed owner whose marker is listed, in source order.
pub fn owned_children(
    parsed: &ParsedDocument,
    owner: Range<usize>,
    markers: &[&str],
) -> Result<Vec<GreenChild>, EditError> {
    let owner =
        parsed_block_with_range(&parsed.syntax.blocks, &owner).ok_or(EditError::InvalidRange)?;
    Ok(owner
        .children
        .iter()
        .filter(|child| listed_marker(child, markers))
        .map(|child| GreenChild {
            range: child.range().clone(),
            block: OwnedBlock::from_syntax(&parsed.source, child),
        })
        .collect())
}

/// Direct children of a green owner whose marker is listed, in source order.
pub fn green_owner_children(
    document: &GreenDocument,
    owner: Range<usize>,
    markers: &[&str],
) -> Result<Vec<GreenChild>, EditError> {
    let (parsed, local, offset) = green_block_target(document, &owner)?;
    let mut children = owned_children(parsed, local, markers)?;
    for child in &mut children {
        child.range = child.range.start + offset..child.range.end + offset;
    }
    Ok(children)
}

/// Insert one new child at its slot among a parsed owner's direct children.
/// Only the new child bytes are inserted; the result is validated.
pub fn insert_owned_child(
    parsed: &ParsedDocument,
    owner: Range<usize>,
    child: &OwnedBlock,
    ranking: ChildRanking<'_>,
) -> Result<TextEdit, EditError> {
    let owner =
        parsed_block_with_range(&parsed.syntax.blocks, &owner).ok_or(EditError::InvalidRange)?;
    let edit = insert_child_edit(parsed, owner, child, ranking)?;
    validate_edited_revision(parsed, &edit)?;
    Ok(edit)
}

/// Insert one new child at its slot among a green owner's direct children.
pub fn insert_green_child(
    document: &GreenDocument,
    owner: Range<usize>,
    child: &OwnedBlock,
    ranking: ChildRanking<'_>,
) -> Result<TextEdit, EditError> {
    let (parsed, local, offset) = green_block_target(document, &owner)?;
    rebase_edit(insert_owned_child(parsed, local, child, ranking)?, offset)
}

pub(crate) fn insert_child_edit(
    parsed: &ParsedDocument,
    owner: &ParsedBlock,
    child: &OwnedBlock,
    ranking: ChildRanking<'_>,
) -> Result<TextEdit, EditError> {
    let rank = ranking.rank_owned(child).ok_or(EditError::GeneratedInvalid)?;
    let source = &parsed.source;
    let slot = child_slot(
        owner
            .children
            .iter()
            .map(|existing| ranking.rank_syntax(source, existing)),
        rank,
    );
    let blocks = std::slice::from_ref(child);
    match slot {
        ChildSlot::After(index) => {
            let anchor = &owner.children[index];
            let anchor_owned = OwnedBlock::from_syntax(source, anchor);
            let text = children_after_text(source, anchor.range(), &anchor_owned, blocks)?;
            TextEdit::replace(parsed, anchor.range().end..anchor.range().end, text)
        }
        ChildSlot::Before(index) => {
            let sibling = &owner.children[index];
            let start = sibling.range().start;
            let text = children_before_text(source, start, sibling, blocks)?;
            TextEdit::replace(parsed, start..start, text)
        }
        ChildSlot::Head => first_child_edit(parsed, owner, child),
    }
}

/// Whether `next` may directly follow a sibling with `previous_marker` and
/// `previous_childless` without a blank separator: same-marker siblings after
/// a childless one stay compact.
fn compact_siblings(
    previous_marker: Option<&str>,
    previous_childless: bool,
    next: &OwnedBlock,
) -> bool {
    let next_marker = match next {
        OwnedBlock::Parsed { marker, .. } => marker.as_deref(),
        OwnedBlock::Verbatim { .. } => return false,
    };
    previous_childless && previous_marker.is_some() && previous_marker == next_marker
}

fn owned_compact_prefix(previous: &OwnedBlock, next: &OwnedBlock) -> bool {
    match previous {
        OwnedBlock::Parsed {
            marker,
            children,
            raw: None,
            ..
        } => compact_siblings(marker.as_deref(), children.is_empty(), next),
        _ => false,
    }
}

/// Text inserted at `anchor.end` placing `blocks` directly after the anchor
/// sibling, with the anchor's indentation and canonical separators.
pub(crate) fn children_after_text(
    source: &str,
    anchor: &Range<usize>,
    anchor_block: &OwnedBlock,
    blocks: &[OwnedBlock],
) -> Result<String, EditError> {
    let first = blocks.first().ok_or(EditError::GeneratedInvalid)?;
    let newline = line_ending(source);
    let rendered = format_owned_blocks(blocks, newline)?;
    let indent = " ".repeat(line_indent(source, anchor.start));
    let mut text = String::new();
    if !source[..anchor.end].ends_with(newline) {
        text.push_str(newline);
    }
    if !owned_compact_prefix(anchor_block, first) {
        text.push_str(newline);
    }
    text.push_str(&indent_fragment(&rendered, &indent, newline));
    Ok(text)
}

/// Text inserted at `start` placing `blocks` directly before the sibling that
/// begins there, keeping the sibling at its own line and indentation.
pub(crate) fn children_before_text(
    source: &str,
    start: usize,
    sibling: &Block,
    blocks: &[OwnedBlock],
) -> Result<String, EditError> {
    let last = blocks.last().ok_or(EditError::GeneratedInvalid)?;
    let newline = line_ending(source);
    let line_start = source[..start].rfind('\n').map_or(0, |index| index + 1);
    let indent = &source[line_start..start];
    if !indent.chars().all(|character| character == ' ') {
        return Err(EditError::InvalidRange);
    }
    let rendered = format_owned_blocks(blocks, newline)?;
    let mut text = indent_fragment(&rendered, indent, newline)
        .strip_prefix(indent)
        .ok_or(EditError::GeneratedInvalid)?
        .to_string();
    let marker = match sibling {
        Block::Parsed(block) => block.mark.as_ref().map(|mark| mark.marker.as_str()),
        Block::Verbatim(_) => None,
    };
    // `last` precedes `sibling`: compact when the sibling continues its run.
    let compact = match last {
        OwnedBlock::Parsed {
            marker: last_marker,
            children,
            raw: None,
            ..
        } => children.is_empty() && last_marker.is_some() && last_marker.as_deref() == marker,
        _ => false,
    };
    if !compact {
        text.push_str(newline);
    }
    text.push_str(indent);
    Ok(text)
}

/// Insert `child` as the first direct child of `owner`, directly after its head.
/// A nonempty head keeps a blank separator before the child; an empty head is
/// followed by one line ending (editing contract, spacing between blocks).
fn first_child_edit(
    parsed: &ParsedDocument,
    owner: &ParsedBlock,
    child: &OwnedBlock,
) -> Result<TextEdit, EditError> {
    first_children_edit(parsed, owner, std::slice::from_ref(child))
}

fn first_children_edit(
    parsed: &ParsedDocument,
    owner: &ParsedBlock,
    blocks: &[OwnedBlock],
) -> Result<TextEdit, EditError> {
    let source = &parsed.source;
    let newline = line_ending(source);
    let owner_line_start = source[..owner.range.start]
        .rfind('\n')
        .map_or(0, |index| index + 1);
    let owner_indent = &source[owner_line_start..owner.range.start];
    if !owner_indent.chars().all(|character| character == ' ') {
        return Err(EditError::InvalidRange);
    }
    if let Some(first) = owner.children.first() {
        let start = first.range().start;
        let line_start = source[..start].rfind('\n').map_or(0, |index| index + 1);
        if line_start != owner_line_start {
            let text = children_before_text(source, start, first, blocks)?;
            return TextEdit::replace(parsed, start..start, text);
        }
    }
    let head_end = match (&owner.mark, owner.content.items.is_empty()) {
        (Some(mark), true) => mark.marker_range.end,
        (None, true) => return Err(EditError::InvalidRange),
        (_, false) => owner.content.range.end,
    };
    let indent = " ".repeat(owner_indent.len() + 1);
    let rendered = format_owned_blocks(blocks, newline)?;
    let body = indent_fragment(&rendered, &indent, newline);
    let mut text = String::from(newline);
    if !owner.content.items.is_empty() {
        text.push_str(newline);
    }
    text.push_str(body.strip_suffix(newline).unwrap_or(&body));
    if let Some(first) = owner.children.first() {
        // The first child shares the owner line: move it below the new child.
        text.push_str(newline);
        text.push_str(newline);
        text.push_str(&indent);
        let start = first.range().start;
        return TextEdit::replace(parsed, head_end..start, text);
    }
    TextEdit::replace(parsed, head_end..head_end, text)
}

/// Remove one complete child block, consuming its own lines and one preceding
/// blank separator when present. The result is validated.
pub fn remove_owned_child(
    parsed: &ParsedDocument,
    child: Range<usize>,
) -> Result<TextEdit, EditError> {
    if !has_block_range(&parsed.syntax.blocks, &child) {
        return Err(EditError::InvalidRange);
    }
    let edit = child_removal_edit(parsed, &child)?;
    validate_edited_revision(parsed, &edit)?;
    Ok(edit)
}

/// Remove one complete child block from a green revision.
pub fn remove_green_child(
    document: &GreenDocument,
    child: Range<usize>,
) -> Result<TextEdit, EditError> {
    let (parsed, local, offset) = green_block_target(document, &child)?;
    rebase_edit(remove_owned_child(parsed, local)?, offset)
}

/// Replace one complete child block; the result is validated.
pub fn replace_owned_child(
    parsed: &ParsedDocument,
    child: Range<usize>,
    block: &OwnedBlock,
) -> Result<TextEdit, EditError> {
    let edit = replace_owned_block(parsed, child, block)?;
    validate_edited_revision(parsed, &edit)?;
    Ok(edit)
}

/// Replace one complete child block in a green revision; the result is validated.
pub fn replace_green_child(
    document: &GreenDocument,
    child: Range<usize>,
    block: &OwnedBlock,
) -> Result<TextEdit, EditError> {
    let (parsed, local, offset) = green_block_target(document, &child)?;
    rebase_edit(replace_owned_child(parsed, local, block)?, offset)
}

/// Append `child` after the last direct child of `owner`, using the last
/// child's indentation and a compact separator. The result is validated.
pub fn append_owned_last_child(
    parsed: &ParsedDocument,
    owner: Range<usize>,
    child: &OwnedBlock,
) -> Result<TextEdit, EditError> {
    let owner =
        parsed_block_with_range(&parsed.syntax.blocks, &owner).ok_or(EditError::InvalidRange)?;
    let last = owner
        .children
        .last()
        .map(|child| child.range().clone())
        .ok_or(EditError::GeneratedInvalid)?;
    let source = &parsed.source;
    let newline = line_ending(source);
    let indent = " ".repeat(line_indent(source, last.start));
    let rendered = format_owned_blocks(std::slice::from_ref(child), newline)?;
    let mut text = String::new();
    if !source[..last.end].ends_with(newline) {
        text.push_str(newline);
    }
    text.push_str(&indent_fragment(&rendered, &indent, newline));
    let edit = TextEdit::replace(parsed, last.end..last.end, text)?;
    validate_edited_revision(parsed, &edit)?;
    Ok(edit)
}

/// Append `child` after the last direct child of a green owner.
pub fn append_green_last_child(
    document: &GreenDocument,
    owner: Range<usize>,
    child: &OwnedBlock,
) -> Result<TextEdit, EditError> {
    let (parsed, local, offset) = green_block_target(document, &owner)?;
    rebase_edit(append_owned_last_child(parsed, local, child)?, offset)
}

/// A minimal removal edit for one child block: the block's own lines plus one
/// preceding blank separator when present.
pub(crate) fn child_removal_edit(
    parsed: &ParsedDocument,
    child: &Range<usize>,
) -> Result<TextEdit, EditError> {
    validate_range(&parsed.source, child)?;
    let source = &parsed.source;
    let line_start = source[..child.start]
        .rfind('\n')
        .map_or(0, |index| index + 1);
    let mut start = child.start;
    if source[line_start..child.start]
        .chars()
        .all(|character| character == ' ')
    {
        start = line_start;
    }
    if start > 0 && source.as_bytes().get(start - 1) == Some(&b'\n') {
        let previous_start = source[..start - 1].rfind('\n').map_or(0, |index| index + 1);
        if source[previous_start..start - 1].trim().is_empty() {
            start = previous_start;
        }
    }
    TextEdit::replace(parsed, start..child.end, "")
}

/// Top-level blocks of a green revision with their markers, in source order.
pub fn green_root_markers(document: &GreenDocument) -> Vec<(Range<usize>, Option<String>)> {
    let mut result = Vec::new();
    for shard in document.shards() {
        for block in &shard.shard().parsed().syntax.blocks {
            let marker = match block {
                Block::Parsed(block) => block.mark.as_ref().map(|mark| mark.marker.clone()),
                Block::Verbatim(block) => block.mark.as_ref().map(|mark| mark.marker.clone()),
            };
            let range = block.range().start + shard.offset()..block.range().end + shard.offset();
            result.push((range, marker));
        }
    }
    result
}

/// Top-level blocks of a valid green revision whose marker is listed, owned
/// with absolute ranges across shards, in source order.
pub fn green_root_children(
    document: &GreenDocument,
    markers: &[&str],
) -> Result<Vec<GreenChild>, EditError> {
    if !document.is_valid() {
        return Err(EditError::GeneratedInvalid);
    }
    let mut result = Vec::new();
    for shard in document.shards() {
        let parsed = shard.shard().parsed();
        for block in &parsed.syntax.blocks {
            if !matches!(block, Block::Parsed(_)) || !listed_marker(block, markers) {
                continue;
            }
            result.push(GreenChild {
                range: block.range().start + shard.offset()..block.range().end + shard.offset(),
                block: OwnedBlock::from_syntax(&parsed.source, block),
            });
        }
    }
    Ok(result)
}

/// A direct child with its absolute range. Only children whose marker is
/// listed are owned; other children are opaque siblings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GreenChildEntry {
    pub range: Range<usize>,
    pub block: Option<OwnedBlock>,
    pub second_column: Option<usize>,
}

/// All direct children of a green parsed owner in source order.
pub fn green_owner_child_entries(
    document: &GreenDocument,
    owner: Range<usize>,
    markers: &[&str],
    alignment: Option<AlignmentPolicy<'_>>,
) -> Result<Vec<GreenChildEntry>, EditError> {
    let (parsed, local, offset) = green_block_target(document, &owner)?;
    let owner =
        parsed_block_with_range(&parsed.syntax.blocks, &local).ok_or(EditError::InvalidRange)?;
    Ok(owner
        .children
        .iter()
        .map(|child| GreenChildEntry {
            range: child.range().start + offset..child.range().end + offset,
            block: listed_marker(child, markers)
                .then(|| OwnedBlock::from_syntax(&parsed.source, child)),
            second_column: alignment.and_then(|policy| source_second_column(parsed, child, policy)),
        })
        .collect())
}

/// All top-level blocks of a valid green revision in source order; listed
/// parsed blocks are owned.
pub fn green_root_child_entries(
    document: &GreenDocument,
    markers: &[&str],
    alignment: Option<AlignmentPolicy<'_>>,
) -> Result<Vec<GreenChildEntry>, EditError> {
    if !document.is_valid() {
        return Err(EditError::GeneratedInvalid);
    }
    let mut result = Vec::new();
    for shard in document.shards() {
        let parsed = shard.shard().parsed();
        for block in &parsed.syntax.blocks {
            result.push(GreenChildEntry {
                range: block.range().start + shard.offset()..block.range().end + shard.offset(),
                block: (matches!(block, Block::Parsed(_)) && listed_marker(block, markers))
                    .then(|| OwnedBlock::from_syntax(&parsed.source, block)),
                second_column: alignment.and_then(|policy| source_second_column(parsed, block, policy)),
            });
        }
    }
    Ok(result)
}

/// Apply an owner child transaction to the direct children of one parsed
/// owner in a valid green revision.
///
/// Replacements and removals address complete direct children by absolute
/// range. New children are placed by `ranking` among all remaining direct
/// children (listed or not); several new children in one slot are stably
/// sorted by rank. Only replaced and inserted children are rendered; removal
/// consumes the child's lines and one preceding blank separator. Edits are
/// returned in source order without overlap and validated as one batch.
pub fn edit_green_owner_children(
    document: &GreenDocument,
    owner: Range<usize>,
    changes: &[ChildEdit],
    ranking: ChildRanking<'_>,
) -> Result<Vec<TextEdit>, EditError> {
    edit_owner_children(document, owner, changes, ranking, false)
}

/// Apply a child transaction only if all unedited direct children keep their
/// exact source ranges (rebased by the edits) under the original owner.
pub fn edit_green_owner_children_preserving_unedited(
    document: &GreenDocument,
    owner: Range<usize>,
    changes: &[ChildEdit],
    ranking: ChildRanking<'_>,
) -> Result<Vec<TextEdit>, EditError> {
    edit_owner_children(document, owner, changes, ranking, true)
}

fn edit_owner_children(
    document: &GreenDocument,
    owner: Range<usize>,
    changes: &[ChildEdit],
    ranking: ChildRanking<'_>,
    preserve_unedited: bool,
) -> Result<Vec<TextEdit>, EditError> {
    if !document.is_valid() {
        return Err(EditError::GeneratedInvalid);
    }
    let (parsed, local, offset) = green_block_target(document, &owner)?;
    let owner_block =
        parsed_block_with_range(&parsed.syntax.blocks, &local).ok_or(EditError::InvalidRange)?;
    let source = &parsed.source;
    let children = &owner_block.children;
    // Per syntax child: removed, replacement.
    let mut removed = vec![false; children.len()];
    let mut replaced: Vec<Option<OwnedBlock>> = vec![None; children.len()];
    let mut edits = Vec::new();
    let mut additions = Vec::new();
    let local_index = |range: &Range<usize>| -> Result<usize, EditError> {
        let start = range.start.checked_sub(offset).ok_or(EditError::InvalidRange)?;
        let end = range.end.checked_sub(offset).ok_or(EditError::InvalidRange)?;
        children
            .iter()
            .position(|child| *child.range() == (start..end))
            .ok_or(EditError::InvalidRange)
    };
    for change in changes {
        match change {
            ChildEdit::Insert(block) => additions.push(block.clone()),
            ChildEdit::Replace { range, block } => {
                let index = local_index(range)?;
                if removed[index] || replaced[index].is_some() {
                    return Err(EditError::OverlappingEdits);
                }
                edits.push(replace_owned_block(parsed, children[index].range().clone(), block)?);
                replaced[index] = Some(block.clone());
            }
            ChildEdit::Remove(range) => {
                let index = local_index(range)?;
                if removed[index] || replaced[index].is_some() {
                    return Err(EditError::OverlappingEdits);
                }
                edits.push(child_removal_edit(parsed, children[index].range())?);
                removed[index] = true;
            }
        }
    }
    let remaining = (0..children.len())
        .filter(|index| !removed[*index])
        .collect::<Vec<_>>();
    let ranks = remaining
        .iter()
        .map(|index| match &replaced[*index] {
            Some(block) => ranking.rank_owned(block),
            None => ranking.rank_syntax(source, &children[*index]),
        })
        .collect::<Vec<_>>();
    let mut slots: Vec<(ChildSlot, Vec<OwnedBlock>)> = Vec::new();
    for block in additions {
        let rank = ranking.rank_owned(&block).ok_or(EditError::GeneratedInvalid)?;
        let slot = child_slot(ranks.iter().copied(), rank);
        match slots.iter_mut().find(|(existing, _)| *existing == slot) {
            Some((_, blocks)) => blocks.push(block),
            None => slots.push((slot, vec![block])),
        }
    }
    for (slot, mut blocks) in slots {
        blocks.sort_by_key(|block| ranking.rank_owned(block));
        edits.push(match slot {
            ChildSlot::After(index) => {
                let child = &children[remaining[index]];
                let anchor = replaced[remaining[index]]
                    .clone()
                    .unwrap_or_else(|| OwnedBlock::from_syntax(source, child));
                let text = children_after_text(source, child.range(), &anchor, &blocks)?;
                TextEdit::replace(parsed, child.range().end..child.range().end, text)?
            }
            ChildSlot::Before(index) => {
                let child = &children[remaining[index]];
                let start = child.range().start;
                let text = children_before_text(source, start, child, &blocks)?;
                TextEdit::replace(parsed, start..start, text)?
            }
            ChildSlot::Head => match remaining.first() {
                Some(0) => first_children_edit(parsed, owner_block, &blocks)?,
                Some(first) => {
                    let child = &children[*first];
                    let start = child.range().start;
                    let text = children_before_text(source, start, child, &blocks)?;
                    TextEdit::replace(parsed, start..start, text)?
                }
                None if children.is_empty() => first_children_edit(parsed, owner_block, &blocks)?,
                None => {
                    // Every child is removed: insert directly after the head.
                    let empty = ParsedBlock {
                        children: Vec::new(),
                        ..owner_block.clone()
                    };
                    first_children_edit(parsed, &empty, &blocks)?
                }
            },
        });
    }
    let edits = merge_touching_insertions(edits);
    if !edits.is_empty() {
        let edited = apply_text_edits(source.clone(), edits.clone())?;
        let updated = plumb_syntax::parse(edited);
        if !updated.is_valid() {
            return Err(EditError::GeneratedInvalid);
        }
        if preserve_unedited {
            let owner = crate::head::owner_at_start(&updated.syntax.blocks, local.start)
                .ok_or(EditError::GeneratedInvalid)?;
            let added = changes.iter().filter(|change| matches!(change, ChildEdit::Insert(_))).count();
            if owner.content.range != owner_block.content.range
                || owner.children.len() != remaining.len() + added
            {
                return Err(EditError::GeneratedInvalid);
            }
            let mut next_edits = edits.iter().peekable();
            let mut delta = 0isize;
            for index in remaining.into_iter().filter(|index| replaced[*index].is_none()) {
                let old = children[index].range();
                while let Some(edit) = next_edits.next_if(|edit| edit.range.end <= old.start) {
                    delta += edit.new_text.len() as isize - edit.range.len() as isize;
                }
                if next_edits.peek().is_some_and(|edit| edit.range.start < old.end) {
                    return Err(EditError::GeneratedInvalid);
                }
                let range = old.start.checked_add_signed(delta).ok_or(EditError::InvalidRange)?
                    ..old.end.checked_add_signed(delta).ok_or(EditError::InvalidRange)?;
                if owner.children.binary_search_by_key(&range.start, |block| block.range().start)
                    .ok().is_none_or(|index| owner.children[index].range() != &range)
                {
                    return Err(EditError::GeneratedInvalid);
                }
            }
        }
    }
    edits
        .into_iter()
        .map(|edit| rebase_edit(edit, offset))
        .collect()
}

/// Former name of [`ChildEdit`] for document root transactions.
pub type RootChildEdit = ChildEdit;

/// One change in an owner child transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChildEdit {
    /// Replace the complete top-level block at `range`.
    Replace { range: Range<usize>, block: OwnedBlock },
    /// Remove the complete top-level block at `range`.
    Remove(Range<usize>),
    /// Insert a new top-level block at its slot in the transaction region.
    Insert(OwnedBlock),
}

/// Apply a document root child transaction against one valid green revision.
///
/// Existing children are replaced or removed in place and never move. New
/// children are placed by `ranking` among the listed top-level children inside
/// `region`; an empty region inserts at its start. Edits are returned in source
/// order without overlap, an insertion touching a replacement is merged into one
/// edit, and the batch is validated against the next green revision.
pub fn edit_green_root_children(
    document: &GreenDocument,
    region: Range<usize>,
    changes: &[ChildEdit],
    ranking: ChildRanking<'_>,
) -> Result<Vec<TextEdit>, EditError> {
    let source = document.source();
    validate_range(source, &region)?;
    let newline = line_ending(source);
    let children = green_root_children(document, ranking.markers)?;
    let mut edits = Vec::new();
    let mut current: Vec<(Range<usize>, Option<OwnedBlock>, bool)> = children
        .iter()
        .map(|child| {
            let terminated = source[..child.range.end].ends_with(newline);
            (child.range.clone(), Some(child.block.clone()), terminated)
        })
        .collect();
    let mut additions = Vec::new();
    for change in changes {
        fn entry<'a, T>(
            current: &'a mut [(Range<usize>, T, bool)],
            range: &Range<usize>,
        ) -> Result<&'a mut (Range<usize>, T, bool), EditError> {
            current
                .iter_mut()
                .find(|(existing, ..)| existing == range)
                .ok_or(EditError::InvalidRange)
        }
        match change {
            ChildEdit::Insert(block) => additions.push(block.clone()),
            ChildEdit::Replace { range, block } => {
                let entry = entry(&mut current, range)?;
                let edit = replace_green_block(document, range.clone(), block)?;
                entry.2 = edit.new_text.ends_with(newline);
                entry.1 = Some(block.clone());
                edits.push(edit);
            }
            ChildEdit::Remove(range) => {
                let entry = entry(&mut current, range)?;
                entry.1 = None;
                edits.push(TextEdit::replace_source(source, range.clone(), "")?);
            }
        }
    }
    let anchors = current
        .into_iter()
        .filter(|(range, ..)| region.start <= range.start && range.end <= region.end)
        .filter_map(|(range, block, terminated)| block.map(|block| (range, block, terminated)))
        .collect::<Vec<_>>();

    let mut slots: Vec<(ChildSlot, Vec<OwnedBlock>)> = Vec::new();
    for block in additions {
        let rank = ranking.rank_owned(&block).ok_or(EditError::GeneratedInvalid)?;
        let slot = child_slot(
            anchors.iter().map(|(_, anchor, _)| ranking.rank_owned(anchor)),
            rank,
        );
        match slots.iter_mut().find(|(existing, _)| *existing == slot) {
            Some((_, blocks)) => blocks.push(block),
            None => slots.push((slot, vec![block])),
        }
    }
    for (slot, mut blocks) in slots {
        blocks.sort_by_key(|block| ranking.rank_owned(block));
        edits.push(match slot {
            ChildSlot::After(index) => {
                let (range, anchor, terminated) = &anchors[index];
                let mut text = children_after_text(source, range, anchor, &blocks)?;
                if *terminated && !source[..range.end].ends_with(newline) {
                    text = text
                        .strip_prefix(newline)
                        .ok_or(EditError::GeneratedInvalid)?
                        .to_owned();
                }
                TextEdit::replace_source(source, range.end..range.end, text)?
            }
            ChildSlot::Before(index) => {
                let (range, _, _) = &anchors[index];
                let (parsed, local, _) = green_block_target(document, range)?;
                let sibling =
                    block_with_range(&parsed.syntax.blocks, &local).ok_or(EditError::InvalidRange)?;
                let text = children_before_text(&parsed.source, local.start, sibling, &blocks)?;
                TextEdit::replace_source(source, range.start..range.start, text)?
            }
            ChildSlot::Head => {
                let mut text = format_owned_blocks(&blocks, newline)?;
                if !source.is_empty() {
                    text.push_str(newline);
                }
                TextEdit::replace_source(source, region.start..region.start, text)?
            }
        });
    }
    let edits = merge_touching_insertions(edits);

    if let (Some(first), Some(last)) = (edits.first(), edits.last()) {
        let changed = apply_text_edits(source.to_owned(), edits.clone())?;
        let new_end = last
            .range
            .end
            .checked_add_signed(changed.len() as isize - source.len() as isize)
            .ok_or(EditError::InvalidRange)?;
        let parsed = document.reparse_from_change(
            changed,
            plumb_syntax::SourceChange {
                old_range: first.range.start..last.range.end,
                new_range: first.range.start..new_end,
            },
        );
        if !parsed.document.is_valid() {
            return Err(EditError::GeneratedInvalid);
        }
    }
    Ok(edits)
}

/// Merge each empty-range insertion with an edit touching the same position so
/// the batch has strictly increasing, non-touching starts. An insertion at an
/// edit's start precedes it; an insertion at an edit's end follows it.
fn merge_touching_insertions(mut edits: Vec<TextEdit>) -> Vec<TextEdit> {
    edits.sort_by_key(|edit| (edit.range.start, !edit.range.is_empty(), edit.range.end));
    let mut merged: Vec<TextEdit> = Vec::with_capacity(edits.len());
    for edit in edits {
        if let Some(previous) = merged.last_mut() {
            if previous.range.is_empty() && previous.range.start == edit.range.start {
                previous.new_text.push_str(&edit.new_text);
                previous.range = edit.range;
                continue;
            }
            if edit.range.is_empty() && previous.range.end == edit.range.start {
                previous.new_text.push_str(&edit.new_text);
                continue;
            }
        }
        merged.push(edit);
    }
    merged
}
