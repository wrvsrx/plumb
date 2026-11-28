//! Direct declarations of the official profile: id, facet and property
//! construction, value shapes, key matching and authoring order.
use std::ops::Range;

use plumb_edit::{
    green_owner_children, owned_children, owned_positional_indices, plain_owned_argument,
    plain_owned_element, ChildRanking, EditError, GreenChild, OwnedBlock, OwnedInline,
};
use plumb_syntax::{GreenDocument, ParsedDocument};

/// Official declaration markers.
pub const ID: &str = "@";
pub const FACET: &str = "+";
pub const PROPERTY: &str = "=";
/// Item marker of a property list value.
pub const LIST_ITEM: &str = "-";
/// Wrapper marker that lets an anonymous raw block own declarations.
const RAW_WRAPPER: &str = "()";

/// Markers whose direct children take part in declaration ordering.
pub const DECLARATION_MARKERS: &[&str] = &[ID, FACET, PROPERTY];

/// Authoring order of direct declarations on a non-document owner
/// (standard semantics 2.1): id, facet, property.
pub fn declaration_ranking() -> ChildRanking<'static> {
    ChildRanking {
        markers: DECLARATION_MARKERS,
        rank: &owned_declaration_rank,
    }
}

fn padded_association(key: impl Into<String>, value: impl Into<String>) -> OwnedBlock {
    let mut block = OwnedBlock::marked(PROPERTY, "");
    block.set_head_text_arguments([key.into(), value.into()]);
    block
}

/// A property whose key is one positional element and whose value is the rest.
pub fn association(key: impl Into<String>, value: impl Into<String>) -> OwnedBlock {
    OwnedBlock::first_rest(PROPERTY, key, value)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnedAttribute {
    Id(String),
    Class(String),
    Pair { key: String, value: OwnedValue },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnedValue {
    Bare(String),
    Quoted(String),
}

/// Value shape of a direct `=` declaration in the owned syntax layer.
///
/// A declaration is authored either as a leaf association carrying one scalar
/// token on its head, or as a `=` owner whose direct `-` children each carry one
/// authored item. Sequence uses direct `+` children with complete scalar content.
/// This layer only owns the spelling, separators and
/// indentation; whether the items are meaningful is not its concern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnedDeclarationValue {
    Scalar(String),
    List(Vec<String>),
    Sequence(Vec<String>),
}

/// A direct `=` declaration located on an owned block.
///
/// Unlike [`OwnedAttribute`], this representation covers the child-bearing list
/// forms (`= key` with direct `-` or `+` children), which have no `AttrItem` range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnedDeclaration {
    pub key: String,
    pub value: OwnedDeclarationValue,
}

impl OwnedDeclaration {
    pub fn scalar(key: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            value: OwnedDeclarationValue::Scalar(value.into()),
        }
    }

    pub fn list<I, S>(key: impl Into<String>, items: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            key: key.into(),
            value: OwnedDeclarationValue::List(items.into_iter().map(Into::into).collect()),
        }
    }

    pub fn sequence<I, S>(key: impl Into<String>, items: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            key: key.into(),
            value: OwnedDeclarationValue::Sequence(items.into_iter().map(Into::into).collect()),
        }
    }

    /// The authored item strings in source order; a scalar is a one-element
    /// sequence.
    pub fn items(&self) -> Vec<&str> {
        match &self.value {
            OwnedDeclarationValue::Scalar(value) => vec![value.as_str()],
            OwnedDeclarationValue::List(items) | OwnedDeclarationValue::Sequence(items) => {
                items.iter().map(String::as_str).collect()
            }
        }
    }

    /// Render this declaration as an owned `=` block, choosing the leaf or the
    /// direct-children spelling from the value shape. Empty keys, empty
    /// scalars, empty lists, and empty items are rejected rather than rendered.
    pub fn into_block(self) -> Result<OwnedBlock, EditError> {
        if self.key.is_empty() {
            return Err(EditError::GeneratedInvalid);
        }
        let sequence = matches!(self.value, OwnedDeclarationValue::Sequence(_));
        match self.value {
            OwnedDeclarationValue::Scalar(value) => {
                if value.is_empty() {
                    return Err(EditError::GeneratedInvalid);
                }
                Ok(padded_association(self.key, value))
            }
            OwnedDeclarationValue::List(items) | OwnedDeclarationValue::Sequence(items) => {
                if items.is_empty() || items.iter().any(String::is_empty) {
                    return Err(EditError::GeneratedInvalid);
                }
                let mut block = OwnedBlock::marked(PROPERTY, "");
                block.set_head_text_arguments([self.key]);
                if let Some(children) = block.children_mut() {
                    children.extend(
                        items
                            .into_iter()
                            .map(|item| OwnedBlock::marked(if sequence { FACET } else { LIST_ITEM }, item)),
                    );
                }
                Ok(block)
            }
        }
    }
}

/// Render a validated declaration fragment for authoring/import consumers.
/// The edit layer owns sequence indentation, escaping, and strict validation.
pub fn render_authored_declaration(declaration: OwnedDeclaration) -> Result<String, EditError> {
    declaration.into_block()?.format()
}



impl OwnedAttribute {
    pub fn id(value: impl Into<String>) -> Self {
        Self::Id(value.into())
    }

    pub fn class(value: impl Into<String>) -> Self {
        Self::Class(value.into())
    }

    pub fn bare(key: impl Into<String>, value: impl Into<String>) -> Self {
        Self::Pair {
            key: key.into(),
            value: OwnedValue::Bare(value.into()),
        }
    }

    pub fn quoted(key: impl Into<String>, value: impl Into<String>) -> Self {
        Self::Pair {
            key: key.into(),
            value: OwnedValue::Quoted(value.into()),
        }
    }

    pub fn into_block(self) -> OwnedBlock {
        match self {
            Self::Id(value) => OwnedBlock::marked(ID, value),
            Self::Class(value) => OwnedBlock::marked(FACET, value),
            Self::Pair { key, value } => {
                let value = match value {
                    OwnedValue::Bare(value) | OwnedValue::Quoted(value) => value,
                };
                padded_association(key, value)
            }
        }
    }
}


/// Read access to the direct declarations of an owned block. Writes use the
/// declaration transaction in [`crate::edit_owned_declarations`].
pub trait Declarations {
    /// Leaf id, facet and scalar property declarations in source order.
    fn attributes(&self) -> Vec<OwnedAttribute>;
    /// The property with `key`, in scalar, list or sequence shape.
    fn declaration(&self, key: &str) -> Option<OwnedDeclaration>;
}

impl Declarations for OwnedBlock {
    fn attributes(&self) -> Vec<OwnedAttribute> {
        match self {
            Self::Parsed { children, .. } => {
                children.iter().filter_map(owned_declaration).collect()
            }
            Self::Verbatim { .. } => Vec::new(),
        }
    }

    /// Locate a direct `=` declaration by key on this block, covering both the
    /// leaf scalar form and the child-bearing list form.
    fn declaration(&self, key: &str) -> Option<OwnedDeclaration> {
        let Self::Parsed { children, .. } = self else {
            return None;
        };
        children
            .iter()
            .filter_map(owned_block_declaration)
            .find(|declaration| declaration.key == key)
    }
}

/// Wrap an anonymous raw block so it can own declarations.
pub(crate) fn raw_wrapper(block: OwnedBlock) -> OwnedBlock {
    match block {
        OwnedBlock::Verbatim { marker, text } => OwnedBlock::Parsed {
            marker: marker.or_else(|| Some(RAW_WRAPPER.into())),
            head: Vec::new(),
            children: Vec::new(),
            raw: Some(text),
        },
        parsed => parsed,
    }
}

pub(crate) fn owned_declaration(block: &OwnedBlock) -> Option<OwnedAttribute> {
    let OwnedBlock::Parsed {
        marker: Some(marker),
        head,
        children,
        raw: None,
    } = block
    else {
        return None;
    };
    if !children.is_empty() {
        return None;
    }
    match marker.as_str() {
        ID => {
            let elements = owned_positional_indices(head);
            (elements.len() == 1)
                .then(|| plain_owned_element(&head[elements[0]]))
                .flatten()
                .map(OwnedAttribute::Id)
        }
        FACET => {
            let elements = owned_positional_indices(head);
            (elements.len() == 1)
                .then(|| plain_owned_element(&head[elements[0]]))
                .flatten()
                .map(OwnedAttribute::Class)
        }
        PROPERTY => {
            let elements = owned_positional_indices(head);
            let key = plain_owned_element(head.get(*elements.first()?)?)?;
            let value_start = *elements.get(1)?;
            let value_end = *elements.last()?;
            let value = plain_owned_argument(
                &head[value_start..=value_end]
                    .iter()
                    .filter(|inline| {
                        !matches!(inline, OwnedInline::ArgumentSeparator)
                            && !owned_inline_declaration(inline)
                    })
                    .cloned()
                    .collect::<Vec<_>>(),
            )?;
            (!key.is_empty() && !value.is_empty()).then_some(OwnedAttribute::Pair {
                key,
                value: OwnedValue::Bare(value),
            })
        }
        _ => None,
    }
}

pub(crate) fn owned_inline_declaration(inline: &OwnedInline) -> bool {
    matches!(
        inline,
        OwnedInline::Element { kind, .. } if matches!(kind.as_str(), ID | FACET | PROPERTY)
    )
}

/// The `=` key of a direct declaration child, whether or not this layer can
/// represent its value shape.
pub(crate) fn owned_declaration_key(block: &OwnedBlock) -> Option<String> {
    let OwnedBlock::Parsed {
        marker: Some(marker),
        head,
        children,
        raw: None,
        ..
    } = block
    else {
        return None;
    };
    if marker != PROPERTY {
        return None;
    }
    if !children.is_empty() {
        return plain_owned_argument(head).filter(|key| !key.is_empty());
    }
    let element = head.get(*owned_positional_indices(head).first()?)?;
    let key = plain_owned_element(element)?;
    (!key.is_empty()).then_some(key)
}

/// Decode a direct `=` declaration child into the representative value shape.
pub(crate) fn owned_block_declaration(block: &OwnedBlock) -> Option<OwnedDeclaration> {
    let OwnedBlock::Parsed {
        marker: Some(marker),
        head,
        children,
        raw: None,
    } = block
    else {
        return None;
    };
    if marker != PROPERTY {
        return None;
    }
    let key = owned_declaration_key(block)?;
    if children.is_empty() {
        let elements = owned_positional_indices(head);
        let value_start = *elements.get(1)?;
        let value_end = *elements.last()?;
        let value = plain_owned_argument(
            &head[value_start..=value_end]
                .iter()
                .filter(|inline| {
                    !matches!(inline, OwnedInline::ArgumentSeparator)
                        && !owned_inline_declaration(inline)
                })
                .cloned()
                .collect::<Vec<_>>(),
        )?;
        if value.is_empty() {
            return None;
        }
        return Some(OwnedDeclaration {
            key,
            value: OwnedDeclarationValue::Scalar(value),
        });
    }
    let sequence = children.iter().all(
        |child| matches!(child, OwnedBlock::Parsed { marker: Some(marker), .. } if marker == FACET),
    );
    let items = children
        .iter()
        .map(|child| owned_declaration_item(child, if sequence { FACET } else { LIST_ITEM }))
        .collect::<Option<Vec<_>>>()?;
    if items.is_empty() {
        return None;
    }
    Some(OwnedDeclaration {
        key,
        value: if sequence {
            OwnedDeclarationValue::Sequence(items)
        } else {
            OwnedDeclarationValue::List(items)
        },
    })
}

pub(crate) fn owned_declaration_item(block: &OwnedBlock, expected_marker: &str) -> Option<String> {
    let OwnedBlock::Parsed {
        marker: Some(marker),
        head,
        children,
        raw: None,
    } = block
    else {
        return None;
    };
    if marker != expected_marker || !children.is_empty() {
        return None;
    }
    let item = plain_owned_argument(head)?;
    (!item.is_empty()).then_some(item)
}

/// Authoring rank of a direct declaration child on a non-document owner
/// (standard semantics 2.1): id, then facet, then property. Other children are
/// not declarations and take no part in ordering.
pub(crate) fn owned_declaration_rank(block: &OwnedBlock) -> Option<u8> {
    match block {
        OwnedBlock::Parsed {
            marker: Some(marker),
            children,
            raw: None,
            ..
        } => match marker.as_str() {
            ID if children.is_empty() => Some(0),
            FACET if children.is_empty() => Some(1),
            PROPERTY => Some(2),
            _ => None,
        },
        _ => None,
    }
}


/// The first direct property child of `owner` carrying `key`.
fn property_child(children: Vec<GreenChild>, key: &str) -> Option<GreenChild> {
    children
        .into_iter()
        .find(|child| owned_declaration_key(&child.block).as_deref() == Some(key))
}

/// Locate a direct property by key on a parsed owner block, covering both the
/// leaf scalar form and the child-bearing list form.
pub fn owned_declaration_at(
    parsed: &ParsedDocument,
    owner: Range<usize>,
    key: &str,
) -> Result<Option<OwnedDeclaration>, EditError> {
    let children = owned_children(parsed, owner, &[PROPERTY])?;
    Ok(property_child(children, key).and_then(|child| owned_block_declaration(&child.block)))
}

/// Locate a direct property by key in a green revision.
pub fn green_declaration_at(
    document: &GreenDocument,
    owner: Range<usize>,
    key: &str,
) -> Result<Option<OwnedDeclaration>, EditError> {
    let children = green_owner_children(document, owner, &[PROPERTY])?;
    Ok(property_child(children, key).and_then(|child| owned_block_declaration(&child.block)))
}

/// The owner an explicit id would be added to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GreenBlockAttributeTarget {
    pub range: Range<usize>,
    pub seed: String,
    pub has_id: bool,
}

/// The deepest marked owner covering `offset`. A property and its value subtree
/// belong to the enclosing owner. The seed is the head plain text, or the
/// marker for an empty head.
pub fn green_block_attribute_target(
    document: &GreenDocument,
    offset: usize,
) -> Option<GreenBlockAttributeTarget> {
    use plumb_syntax::Block;
    let shard = document.shard_at(offset)?;
    let local_offset = offset.checked_sub(shard.offset())?;
    let parsed = shard.shard().parsed();
    let mut pending = parsed
        .syntax
        .blocks
        .iter()
        .map(|block| (block, 0usize))
        .collect::<Vec<_>>();
    let mut result = None;
    let mut result_position = (0usize, 0usize);
    while let Some((block, depth)) = pending.pop() {
        let range = block.range();
        if !(range.start <= local_offset && local_offset < range.end) {
            continue;
        }
        let Block::Parsed(parsed_block) = block else {
            continue;
        };
        if let Some(mark) = &parsed_block.mark {
            if mark.marker == PROPERTY {
                continue;
            }
            if result.is_none() || (depth, parsed_block.range.start) > result_position {
                let title = parsed_block.content.plain_text();
                let has_id = parsed_block.children.iter().any(|child| {
                    matches!(child, Block::Parsed(child)
                        if child.mark.as_ref().is_some_and(|mark| mark.marker == ID))
                        && matches!(
                            owned_declaration(&OwnedBlock::from_syntax(&parsed.source, child)),
                            Some(OwnedAttribute::Id(_))
                        )
                });
                result = Some(GreenBlockAttributeTarget {
                    range: parsed_block.range.start + shard.offset()
                        ..parsed_block.range.end + shard.offset(),
                    seed: if title.trim().is_empty() {
                        mark.marker.clone()
                    } else {
                        title.trim().to_string()
                    },
                    has_id,
                });
                result_position = (depth, parsed_block.range.start);
            }
        }
        pending.extend(parsed_block.children.iter().map(|child| (child, depth + 1)));
    }
    result
}
