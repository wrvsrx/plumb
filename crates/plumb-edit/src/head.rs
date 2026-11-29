use std::{fmt, ops::Range};

use plumb_syntax::{parse, Block, Diagnostic, GreenDocument, GreenShardView, ParsedBlock};

use crate::{line_ending, TextEdit};

#[derive(Debug, PartialEq, Eq)]
pub enum HeadSourceError {
    MissingOwner,
    InvalidFragment,
    Syntax(Vec<Diagnostic>),
    ChangedBoundary,
}

impl fmt::Display for HeadSourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingOwner => f.write_str("the item is not available in this document revision"),
            Self::InvalidFragment => {
                f.write_str("enter exactly one item head, with its original marker and no child blocks")
            }
            Self::Syntax(diagnostics) => {
                for (index, diagnostic) in diagnostics.iter().enumerate() {
                    if index != 0 {
                        writeln!(f)?;
                    }
                    write!(f, "{} (bytes {}–{}): {}", diagnostic.code, diagnostic.range.start,
                        diagnostic.range.end, diagnostic.message)?;
                }
                Ok(())
            }
            Self::ChangedBoundary => f.write_str("the item head would change the surrounding block structure"),
        }
    }
}

/// Locate the complete parsed owner at an exact marked head start.
pub fn green_marked_owner_range(
    document: &GreenDocument,
    start: usize,
    markers: &[&str],
) -> Result<Range<usize>, HeadSourceError> {
    let head = locate(document, start, markers)?;
    Ok(start..head.shard.offset() + head.block.range.end)
}

/// Extract the spelling of one marked head, removing only the owner column.
/// Marker selection is a caller policy; the edit layer interprets no marker.
pub fn green_marked_head_source(
    document: &GreenDocument,
    start: usize,
    markers: &[&str],
) -> Result<String, HeadSourceError> {
    let head = locate(document, start, markers)?;
    head.source()
}

/// Replace only the spelling of one existing head, not its line terminator or
/// children. A detached fragment and its contextual boundaries are validated.
pub fn replace_green_marked_head_source(
    document: &GreenDocument,
    start: usize,
    markers: &[&str],
    source: &str,
) -> Result<Option<TextEdit>, HeadSourceError> {
    let head = locate(document, start, markers)?;
    let fragment = parse(source);
    if !fragment.is_valid() {
        return Err(HeadSourceError::Syntax(fragment.diagnostics));
    }
    let [Block::Parsed(block)] = fragment.syntax.blocks.as_slice() else {
        return Err(HeadSourceError::InvalidFragment);
    };
    if block.range != (0..source.len())
        || !block.children.is_empty()
        || block.mark.as_ref().map(|mark| &mark.marker)
            != head.block.mark.as_ref().map(|mark| &mark.marker)
    {
        return Err(HeadSourceError::InvalidFragment);
    }
    let source = &source[..block.content.range.end];
    if source.replace("\r\n", "\n") == head.source()?.replace("\r\n", "\n") {
        return Ok(None);
    }

    let original = head.shard.shard().parsed();
    let newline = match original.source[head.range.end..].as_bytes() {
        [b'\r', b'\n', ..] => "\r\n",
        [b'\n', ..] => "\n",
        _ => line_ending(&original.source),
    };
    let mut lines = source.split('\n');
    let mut new_text = lines.next().unwrap_or_default().to_owned();
    for line in lines {
        if new_text.ends_with('\r') {
            new_text.pop();
        }
        new_text.push_str(newline);
        new_text.push_str(head.indent);
        new_text.push_str(line);
    }

    let mut updated = original.source.clone();
    updated.replace_range(head.range.clone(), &new_text);
    let verified = parse(&updated);
    let new_head_end = head.range.start + new_text.len();
    let new_owner_end = head.block.range.end - head.range.len() + new_text.len();
    if !verified.is_valid()
        || !owner_at_start(&verified.syntax.blocks, head.range.start).is_some_and(|owner| {
            owner.content.range.end == new_head_end && owner.range.end == new_owner_end
        })
    {
        return Err(HeadSourceError::ChangedBoundary);
    }
    Ok(Some(TextEdit {
        range: start..head.shard.offset() + head.range.end,
        new_text,
    }))
}

struct Head<'a> {
    shard: GreenShardView<'a>,
    block: &'a ParsedBlock,
    range: Range<usize>,
    indent: &'a str,
}

impl Head<'_> {
    fn source(&self) -> Result<String, HeadSourceError> {
        let original = &self.shard.shard().parsed().source[self.range.clone()];
        let mut lines = original.split_inclusive('\n');
        let mut source = lines.next().unwrap_or_default().to_owned();
        for line in lines {
            source.push_str(line.strip_prefix(self.indent).ok_or(HeadSourceError::ChangedBoundary)?);
        }
        Ok(source)
    }
}

fn locate<'a>(document: &'a GreenDocument, start: usize, markers: &[&str]) -> Result<Head<'a>, HeadSourceError> {
    document.valid_syntax().ok_or(HeadSourceError::MissingOwner)?;
    let shard = document.shard_at(start).ok_or(HeadSourceError::MissingOwner)?;
    let local = start - shard.offset();
    let parsed = shard.shard().parsed();
    let block = owner_at_start(&parsed.syntax.blocks, local).ok_or(HeadSourceError::MissingOwner)?;
    if !block.mark.as_ref().is_some_and(|mark| markers.contains(&mark.marker.as_str())) {
        return Err(HeadSourceError::MissingOwner);
    }
    let line = parsed.source[..local].rfind('\n').map_or(0, |index| index + 1);
    let indent = &parsed.source[line..local];
    if indent.bytes().any(|byte| byte != b' ') {
        return Err(HeadSourceError::ChangedBoundary);
    }
    Ok(Head { shard, block, range: local..block.content.range.end, indent })
}

pub(crate) fn owner_at_start(mut siblings: &[Block], start: usize) -> Option<&ParsedBlock> {
    loop {
        let index = siblings.partition_point(|block| block.range().start <= start).checked_sub(1)?;
        let Block::Parsed(block) = &siblings[index] else { return None; };
        if block.range.start == start {
            return Some(block);
        }
        if !block.range.contains(&start) {
            return None;
        }
        siblings = &block.children;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apply_text_edits;

    const MARKERS: &[&str] = &["-", "."];

    #[test]
    fn head_source_removes_only_external_indent_and_preserves_all_non_head_bytes() {
        let original = "`# Archive\r\n   `- 中文  `\" a  b\"\r\n      wrap  here\r\n    `@ kept\r\n    `- Nested\r\n   `- Neighbor\r\n`- Outside\r\n";
        let document = GreenDocument::parse(original);
        let start = original.find("`- 中文").unwrap();
        let source = green_marked_head_source(&document, start, MARKERS).unwrap();
        assert_eq!(source, "`- 中文  `\" a  b\"\r\n   wrap  here");
        assert_eq!(replace_green_marked_head_source(&document, start, MARKERS, &source.replace("\r\n", "\n")), Ok(None));
        let edit = replace_green_marked_head_source(&document, start, MARKERS, "`- Updated\n  wrapped\n").unwrap().unwrap();
        let updated = apply_text_edits(original.to_owned(), vec![edit]).unwrap();
        assert_eq!(updated, "`# Archive\r\n   `- Updated\r\n     wrapped\r\n    `@ kept\r\n    `- Nested\r\n   `- Neighbor\r\n`- Outside\r\n");
    }

    #[test]
    fn fragment_must_be_exactly_one_valid_head_with_original_marker() {
        let document = GreenDocument::parse("`- Old\n `- Child\n`- Sibling\n");
        for source in ["", "ordinary", "`. Different", "`- New\n`- Extra", "`- New\n `- Child", "`- New\n\n", "\n`- New", " `- New", "`- New {broken"] {
            assert!(replace_green_marked_head_source(&document, 0, MARKERS, source).is_err(), "{source:?}");
        }
        assert!(matches!(replace_green_marked_head_source(&document, 0, MARKERS, "`- New {broken"), Err(HeadSourceError::Syntax(_))));
        assert_eq!(green_marked_head_source(&document, 1, MARKERS), Err(HeadSourceError::MissingOwner));
        assert_eq!(green_marked_head_source(&GreenDocument::parse("`- Invalid {"), 0, MARKERS), Err(HeadSourceError::MissingOwner));
        let eof = GreenDocument::parse("`-");
        assert_eq!(green_marked_head_source(&eof, 0, MARKERS).as_deref(), Ok("`-"));
        assert_eq!(replace_green_marked_head_source(&eof, 0, MARKERS, "`- New").unwrap().unwrap().new_text, "`- New");
    }
}
