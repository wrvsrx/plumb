//! Declaration projection of the official profile (standard semantics 2).
//!
//! Direct leaf `@`, `+` and `=` children of a block owner, or direct marked
//! members of an inline owner, project as id, facet and property items. Core
//! syntax keeps them as generic owners; this projection is computed on demand
//! from one owner's direct children/members and never stored in the tree.
use plumb_syntax::{inline_range, plain_scalar, Block, Inline, InlineContent, Mark, ParsedBlock, SourceRange};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Attributes {
    pub range: Option<SourceRange>,
    pub items: Vec<AttrItem>,
}

impl Attributes {
    pub fn id(&self) -> Option<&str> {
        self.items.iter().find_map(|item| match item {
            AttrItem::Id { value, .. } => Some(value.as_str()),
            _ => None,
        })
    }

    pub fn value(&self, key: &str) -> Option<&str> {
        self.items.iter().find_map(|item| match item {
            AttrItem::Pair {
                key: candidate,
                value,
                ..
            } if candidate == key => Some(value.decoded.as_str()),
            _ => None,
        })
    }

    pub fn has_class(&self, class: &str) -> bool {
        self.items
            .iter()
            .any(|item| matches!(item, AttrItem::Class { value, .. } if value == class))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttrItem {
    Id {
        value: String,
        value_range: SourceRange,
        range: SourceRange,
    },
    Class {
        value: String,
        value_range: SourceRange,
        range: SourceRange,
    },
    Pair {
        key: String,
        key_range: SourceRange,
        value: AttrValue,
        range: SourceRange,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttrValue {
    pub decoded: String,
    pub range: SourceRange,
    pub quoted: bool,
}


/// Declarations of a block owner: its direct leaf declaration children.
pub fn block_declarations(block: &ParsedBlock) -> Attributes {
    blocks_declarations(&block.children)
}

/// Declarations among a sequence of sibling blocks, such as the document root.
pub fn blocks_declarations(blocks: &[Block]) -> Attributes {
    attributes_from_items(blocks.iter().filter_map(|block| {
        let Block::Parsed(block) = block else {
            return None;
        };
        if !block.children.is_empty() {
            None
        } else {
            let mut item = declaration_from_content(block.mark.as_ref()?, &block.content)?;
            *attr_range_mut(&mut item) = block.range.clone();
            Some(item)
        }
    }))
}

/// Declarations of an inline owner: its direct marked declaration members.
pub fn inline_declarations(content: &InlineContent) -> Attributes {
    attributes_from_items(content.items.iter().filter_map(|inline| {
        let Inline::Group {
            range,
            mark: Some(mark),
            content,
            ..
        } = inline
        else {
            return None;
        };
        let mut item = declaration_from_content(mark, content)?;
        *attr_range_mut(&mut item) = range.clone();
        Some(item)
    }))
}

/// The plain value and value range of a leaf id or facet block with `marker`.
pub(crate) fn leaf_value_range(child: &Block, marker: &str) -> Option<(String, SourceRange)> {
    let Block::Parsed(child) = child else {
        return None;
    };
    let mark = child.mark.as_ref()?;
    if mark.marker != marker || !child.children.is_empty() {
        return None;
    }
    let elements = child
        .content
        .items
        .iter()
        .filter(|inline| !inline.is_whitespace() && !is_direct_declaration(inline))
        .collect::<Vec<_>>();
    let [element] = elements.as_slice() else {
        return None;
    };
    let value = content_from_element(element);
    Some((plain_scalar(&value)?, value.range.clone()))
}

/// The plain value of a direct leaf id or facet child with `marker`.
fn leaf_value(child: &Block, marker: &str) -> Option<String> {
    leaf_value_range(child, marker).map(|(value, _)| value)
}

/// Whether a block owner declares facet `name` through a direct leaf `+` child.
pub fn has_facet(block: &ParsedBlock, name: &str) -> bool {
    block
        .children
        .iter()
        .any(|child| is_facet(child, name))
}

/// Whether `child` is a direct leaf facet declaration named `name`.
pub fn is_facet(child: &Block, name: &str) -> bool {
    leaf_value(child, "+").as_deref() == Some(name)
}

/// The first explicit id a block owner declares through a direct leaf `@` child.
pub fn declared_id(block: &ParsedBlock) -> Option<String> {
    block.children.iter().find_map(|child| leaf_value(child, "@"))
}

fn attributes_from_items(items: impl Iterator<Item = AttrItem>) -> Attributes {
    let items = items.collect::<Vec<_>>();
    let range = match (items.first(), items.last()) {
        (Some(first), Some(last)) => attr_range(first).start..attr_range(last).end,
        _ => return Attributes::default(),
    };
    Attributes {
        range: Some(range),
        items,
    }
}

fn declaration_from_content(
    mark: &Mark,
    content: &InlineContent,
) -> Option<AttrItem> {
    let elements = content
        .items
        .iter()
        .enumerate()
        .filter(|(_, inline)| !inline.is_whitespace() && !is_direct_declaration(inline))
        .collect::<Vec<_>>();
    match mark.marker.as_str() {
        "@" | "+" if elements.len() == 1 => {
            let value = content_from_element(elements[0].1);
            let value_text = plain_scalar(&value)?;
            let value_range = value.range.clone();
            let range = mark.range.start..value_range.end;
            if mark.marker == "@" {
                Some(AttrItem::Id {
                    value: value_text,
                    value_range,
                    range,
                })
            } else {
                Some(AttrItem::Class {
                    value: value_text,
                    value_range,
                    range,
                })
            }
        }
        "=" if elements.len() >= 2 => {
            let key_content = content_from_element(elements[0].1);
            let key = plain_scalar(&key_content)?;
            if key.is_empty() {
                return None;
            }
            let value_content = content_from_elements(content, &elements[1..]);
            let value_range = value_content.range.clone();
            let value = value_content.plain_text();
            Some(AttrItem::Pair {
                key,
                key_range: key_content.range.clone(),
                value: AttrValue {
                    decoded: value,
                    range: value_range.clone(),
                    quoted: true,
                },
                range: mark.range.start..value_range.end,
            })
        }
        _ => None,
    }
}

fn is_direct_declaration(inline: &Inline) -> bool {
    matches!(
        inline,
        Inline::Group {
            mark: Some(mark),
            ..
        } if matches!(mark.marker.as_str(), "@" | "+" | "=")
    )
}

fn content_from_element(inline: &Inline) -> InlineContent {
    InlineContent::from_items(inline_range(inline).clone(), vec![inline.clone()])
}

fn content_from_elements(content: &InlineContent, elements: &[(usize, &Inline)]) -> InlineContent {
    let (first, last) = (elements.first().unwrap().0, elements.last().unwrap().0);
    let range = inline_range(elements.first().unwrap().1).start
        ..inline_range(elements.last().unwrap().1).end;
    let mut items = Vec::new();
    for inline in &content.items[first..=last] {
        if is_direct_declaration(inline)
            || (inline.is_whitespace() && items.last().is_some_and(Inline::is_whitespace))
        {
            continue;
        }
        items.push(inline.clone());
    }
    InlineContent::from_items(range, items)
}

fn attr_range(item: &AttrItem) -> &SourceRange {
    match item {
        AttrItem::Id { range, .. }
        | AttrItem::Class { range, .. }
        | AttrItem::Pair { range, .. } => range,
    }
}

fn attr_range_mut(item: &mut AttrItem) -> &mut SourceRange {
    match item {
        AttrItem::Id { range, .. }
        | AttrItem::Class { range, .. }
        | AttrItem::Pair { range, .. } => range,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plumb_syntax::parse;

    #[test]
    fn inline_owner_projects_direct_declaration_members() {
        let source = "`node{prefix`!{strong}suffix`@{stable}`={key first `@{nested} second}}\n";
        let parsed = parse(source);
        let Block::Parsed(block) = &parsed.syntax.blocks[0] else {
            panic!("expected parsed block");
        };
        let Inline::Group { content, .. } = &block.content.items[0] else {
            panic!("expected marked group");
        };
        let attrs = inline_declarations(content);
        assert_eq!(attrs.id(), Some("stable"));
        assert_eq!(attrs.value("key"), Some("first second"));
    }

    #[test]
    fn block_owner_projects_direct_leaf_children_only() {
        let source = "`- Item\n `@ item\n `+ task\n `= due later\n `= list\n  `- nested\n\n Body\n";
        let parsed = parse(source);
        let Block::Parsed(block) = &parsed.syntax.blocks[0] else {
            panic!("expected parsed block");
        };
        let attrs = block_declarations(block);
        assert_eq!(attrs.id(), Some("item"));
        assert!(attrs.has_class("task"));
        assert_eq!(attrs.value("due"), Some("later"));
        assert_eq!(attrs.value("list"), None);
        assert!(has_facet(block, "task"));
        assert_eq!(declared_id(block).as_deref(), Some("item"));
        let ranges = attrs
            .items
            .iter()
            .map(|item| &source[attr_range(item).clone()])
            .collect::<Vec<_>>();
        assert_eq!(ranges, ["`@ item\n", "`+ task\n", "`= due later\n"]);
    }
}
