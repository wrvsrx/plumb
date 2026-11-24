use std::ops::Range;

use plumb_syntax::{Block, Diagnostic, DiagnosticSeverity, Inline, InlineContent, SemanticDocument};
use crate::declarations::{AttrItem, Attributes};

use crate::{RelativeSemanticRecord, SemanticDiagnostics, SemanticRecordView, SemanticRecords};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MathKind {
    Inline,
    Display,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MathRecord {
    pub range: Range<usize>,
    pub kind: MathKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MathOutput {
    pub records: SemanticRecords<MathRecord>,
    pub diagnostics: SemanticDiagnostics,
}

pub type MathRecordView<'a> = SemanticRecordView<'a, MathRecord>;

impl MathRecordView<'_> {
    pub fn range(self) -> Range<usize> {
        self.record
            .range
            .start
            .checked_add_signed(self.offset)
            .unwrap()
            ..self
                .record
                .range
                .end
                .checked_add_signed(self.offset)
                .unwrap()
    }

    pub fn kind(self) -> MathKind {
        self.record.kind
    }
}

impl MathOutput {
    pub fn math_at_node_start(&self, start: usize) -> Option<MathRecordView<'_>> {
        self.records.view_at_start(start)
    }
}

impl RelativeSemanticRecord for MathRecord {
    fn start(&self) -> usize {
        self.range.start
    }

    fn shift(&mut self, delta: isize) {
        self.range.start = self.range.start.checked_add_signed(delta).unwrap();
        self.range.end = self.range.end.checked_add_signed(delta).unwrap();
    }
}

pub fn analyze_math<'a>(valid: impl Into<SemanticDocument<'a>>) -> MathOutput {
    let valid = valid.into();
    let document = valid.syntax();
    let mut output = MathOutput::default();
    collect_blocks(&document.blocks, None, &mut output);
    output
}

fn collect_blocks(blocks: &[Block], inherited: Option<&Attributes>, output: &mut MathOutput) {
    for block in blocks {
        match block {
            Block::Verbatim(block) => {
                if let Some(mark) = &block.mark {
                    // A raw block owns no declarations; it uses its parent's.
                    let empty = Attributes::default();
                    let attrs = inherited.unwrap_or(&empty);
                    recognize_verbatim(
                        &mark.marker,
                        attrs,
                        block.range.clone(),
                        MathKind::Display,
                        output,
                    );
                }
            }
            Block::Parsed(block) => {
                collect_inlines(&block.content, output);
                let attrs = block
                    .mark
                    .is_some()
                    .then(|| crate::block_declarations(block));
                collect_blocks(&block.children, attrs.as_ref(), output);
            }
        }
    }
}

fn collect_inlines(content: &InlineContent, output: &mut MathOutput) {
    for inline in &content.items {
        collect_inline(inline, output);
    }
}

fn collect_inline(inline: &Inline, output: &mut MathOutput) {
    match inline {
        Inline::Verbatim { range, mark, .. } => {
            if let Some(mark) = mark {
                recognize_verbatim(
                    &mark.marker,
                    &Attributes::default(),
                    range.clone(),
                    MathKind::Inline,
                    output,
                );
            }
        }
        Inline::Group { content, .. } => collect_inlines(content, output),
        Inline::Text { .. } | Inline::Space { .. } | Inline::SoftBreak { .. } => {}
    }
}

fn recognize_verbatim(
    verbatim_kind: &str,
    attrs: &Attributes,
    range: Range<usize>,
    kind: MathKind,
    output: &mut MathOutput,
) {
    if verbatim_kind != "$" {
        return;
    }
    if let Some((language, language_range)) = pair(attrs, "language") {
        if language != "tex" {
            output.diagnostics.push(Diagnostic {
                code: "math.unsupported-language",
                severity: DiagnosticSeverity::Warning,
                message: "math language must be 'tex'".to_string(),
                range: language_range,
                related: Vec::new(),
            });
            return;
        }
    }
    output.records.push(MathRecord { range, kind });
}

fn pair<'a>(attrs: &'a Attributes, wanted: &str) -> Option<(&'a str, Range<usize>)> {
    attrs.items.iter().find_map(|item| match item {
        AttrItem::Pair {
            key, value, range, ..
        } if key == wanted => Some((value.decoded.as_str(), range.clone())),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use plumb_syntax::parse;

    use super::*;

    #[test]
    fn recognizes_verbatim_math_and_ignores_dollar_facets() {
        let source = "Inline `$\"x^2\".\n\n`()\n `@ display\n\n `$\"\n  x^2\n\n`()\n `= language mathml\n\n `$\"\n  <math/>\n\n`div Not raw\n\n `+ $\n\n`span{x `+{$}}\n";
        let parsed = parse(source);
        assert!(parsed.is_valid(), "{:?}", parsed.diagnostics);
        let output = analyze_math(
            parsed
                .valid_syntax()
                .expect("semantic analysis requires valid syntax"),
        );
        assert_eq!(
            output
                .records
                .iter()
                .map(|record| record.kind)
                .collect::<Vec<_>>(),
            [MathKind::Inline, MathKind::Display]
        );
        assert_eq!(
            output
                .diagnostics
                .iter()
                .map(|diagnostic| diagnostic.code)
                .collect::<Vec<_>>(),
            ["math.unsupported-language"]
        );
    }
}
