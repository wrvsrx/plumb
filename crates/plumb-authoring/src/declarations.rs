//! Direct declarations of the official profile: id, facet and property
//! construction, value shapes, key matching and authoring order.
use std::ops::Range;

use plumb_edit::{
    align_owned_run_at, align_owned_run_near, align_owned_runs, append_owned_last_child,
    green_owner_children, insert_owned_child, owned_children, owned_positional_indices,
    plain_owned_argument, plain_owned_element, remove_owned_child, replace_owned_child,
    ChildRanking, EditError, GreenChild, OwnedBlock, OwnedInline, TextEdit,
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

fn children_slot(children: &[OwnedBlock], rank: u8) -> usize {
    plumb_edit::ranked_child_slot(children, rank, declaration_ranking())
}

/// Owned alignment columns of a direct property row: leaf `=` owners without
/// inline declaration members align by positional element.
fn property_columns(block: &OwnedBlock) -> Option<usize> {
    let OwnedBlock::Parsed {
        marker: Some(marker),
        head,
        ..
    } = block
    else {
        return None;
    };
    if marker != PROPERTY || head.iter().any(owned_inline_declaration) {
        return None;
    }
    Some(owned_positional_indices(head).len())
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

/// Aligned first/rest properties for freshly authored metadata.
pub fn aligned_associations(entries: &[(&str, &str)]) -> Vec<OwnedBlock> {
    let mut blocks = entries
        .iter()
        .map(|(key, value)| association(*key, *value))
        .collect::<Vec<_>>();
    if blocks.len() >= 2 {
        plumb_edit::align_owned_blocks(&mut blocks, 2);
    }
    blocks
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


/// Declaration access and authoring on owned blocks.
pub trait Declarations: Sized {
    /// Replace the declarations with `attributes` in authoring order.
    fn with_attributes(self, attributes: Vec<OwnedAttribute>) -> Self;
    /// [`Declarations::with_attributes`] followed by aligning property runs.
    fn with_aligned_attributes(self, attributes: Vec<OwnedAttribute>) -> Self;
    /// Leaf id, facet and scalar property declarations in source order.
    fn attributes(&self) -> Vec<OwnedAttribute>;
    /// Keep the leaf declarations accepted by `predicate`.
    fn retain_attributes(&mut self, predicate: impl FnMut(&OwnedAttribute) -> bool);
    /// Insert a new declaration at its authoring slot.
    fn insert_declaration(&mut self, attribute: OwnedAttribute);
    /// Insert several new declarations, each at its authoring slot.
    fn insert_declarations(&mut self, attributes: impl IntoIterator<Item = OwnedAttribute>);
    /// The property with `key`, in scalar, list or sequence shape.
    fn declaration(&self, key: &str) -> Option<OwnedDeclaration>;
    /// Insert or replace the property with `declaration.key`.
    fn set_declaration(&mut self, declaration: OwnedDeclaration) -> Result<bool, EditError>;
    /// Remove the first property with `key`.
    fn remove_declaration(&mut self, key: &str) -> bool;
    /// Append one item to the property list with `key`.
    fn append_declaration_item(
        &mut self,
        key: &str,
        item: impl Into<String>,
    ) -> Result<bool, EditError>;
}

impl Declarations for OwnedBlock {
    /// Replace this block's declarations with `attributes`, written in
    /// authoring order (id, facet, property; stable within a rank).
    fn with_attributes(self, mut attributes: Vec<OwnedAttribute>) -> Self {
        attributes.sort_by_key(owned_attribute_rank);
        match self {
            Self::Parsed {
                marker,
                head,
                mut children,
                raw,
            } => {
                children.retain(|child| owned_declaration(child).is_none());
                let mut declarations = attributes
                    .into_iter()
                    .map(OwnedAttribute::into_block)
                    .collect::<Vec<_>>();
                declarations.append(&mut children);
                Self::Parsed {
                    marker,
                    head,
                    children: declarations,
                    raw,
                }
            }
            Self::Verbatim { marker, text } => {
                if attributes.is_empty() {
                    Self::Verbatim { marker, text }
                } else {
                    Self::Parsed {
                        marker: marker.or_else(|| Some(RAW_WRAPPER.into())),
                        head: Vec::new(),
                        children: attributes
                            .into_iter()
                            .map(OwnedAttribute::into_block)
                            .collect(),
                        raw: Some(text),
                    }
                }
            }
        }
    }

    fn with_aligned_attributes(mut self, attributes: Vec<OwnedAttribute>) -> Self {
        self = self.with_attributes(attributes);
        if let Self::Parsed { children, .. } = &mut self {
            align_owned_runs(children, &property_columns);
        }
        self
    }

    fn attributes(&self) -> Vec<OwnedAttribute> {
        match self {
            Self::Parsed { children, .. } => {
                children.iter().filter_map(owned_declaration).collect()
            }
            Self::Verbatim { .. } => Vec::new(),
        }
    }

    fn retain_attributes(&mut self, mut predicate: impl FnMut(&OwnedAttribute) -> bool) {
        if let Self::Parsed { children, .. } = self {
            let mut retained = Vec::with_capacity(children.len());
            let mut removed_property_positions = Vec::new();
            for child in std::mem::take(children) {
                let Some(attribute) = owned_declaration(&child) else {
                    retained.push(child);
                    continue;
                };
                if predicate(&attribute) {
                    retained.push(child);
                } else if matches!(attribute, OwnedAttribute::Pair { .. }) {
                    removed_property_positions.push(retained.len());
                }
            }
            *children = retained;
            for position in removed_property_positions {
                align_owned_run_near(children, position, &property_columns);
            }
        }
    }

    /// Insert a new direct declaration at its authoring slot without moving
    /// existing declarations (standard semantics 2.1).
    fn insert_declaration(&mut self, attribute: OwnedAttribute) {
        if let Self::Parsed { children, .. } = self {
            let align_properties = matches!(attribute, OwnedAttribute::Pair { .. });
            let index = children_slot(children, owned_attribute_rank(&attribute));
            children.insert(index, attribute.into_block());
            if align_properties {
                align_owned_run_at(children, index, &property_columns);
            }
        } else {
            panic!("anonymous raw blocks have no attributes");
        }
    }

    fn insert_declarations(&mut self, attributes: impl IntoIterator<Item = OwnedAttribute>) {
        for attribute in attributes {
            self.insert_declaration(attribute);
        }
    }

    /// Locate a direct `=` declaration by key on this block, covering both the
    /// leaf scalar form and the child-bearing list form.
    ///
    /// Returns `None` when the block is not a parsed owner, when no direct `=`
    /// child carries the key, or when the matching declaration's value shape is
    /// not a scalar or a list of plain leaf `-` children.
    fn declaration(&self, key: &str) -> Option<OwnedDeclaration> {
        let Self::Parsed { children, .. } = self else {
            return None;
        };
        children
            .iter()
            .filter_map(owned_block_declaration)
            .find(|declaration| declaration.key == key)
    }

    /// Insert or replace a direct `=` declaration on this parsed owner.
    ///
    /// Setting a value identical to the located declaration is a no-op that
    /// returns `Ok(false)`. Otherwise a leaf declaration is converted to list
    /// children or back as the requested value shape requires, and an absent
    /// declaration is inserted after the last direct declaration child.
    /// Verbatim blocks cannot own declarations and return `Ok(false)`.
    fn set_declaration(
        &mut self,
        declaration: OwnedDeclaration,
    ) -> Result<bool, EditError> {
        let replacement = declaration.clone().into_block()?;
        let Self::Parsed { children, .. } = self else {
            return Ok(false);
        };
        if let Some(index) = children.iter().position(|child| {
            owned_declaration_key(child).as_deref() == Some(declaration.key.as_str())
        }) {
            let Some(existing) = owned_block_declaration(&children[index]) else {
                return Err(EditError::GeneratedInvalid);
            };
            if existing.value == declaration.value {
                return Ok(false);
            }
            children[index] = replacement;
            return Ok(true);
        }
        let index = children_slot(children, 2);
        children.insert(index, replacement);
        Ok(true)
    }

    /// Remove the first direct `=` declaration carrying `key`, in either the
    /// leaf or the child-bearing form. Returns whether a declaration was
    /// removed.
    fn remove_declaration(&mut self, key: &str) -> bool {
        let Self::Parsed { children, .. } = self else {
            return false;
        };
        let Some(index) = children
            .iter()
            .position(|child| owned_declaration_key(child).as_deref() == Some(key))
        else {
            return false;
        };
        children.remove(index);
        true
    }

    /// Append one authored item to the declaration's list value.
    ///
    /// A scalar value is promoted to a two-element list, an existing list keeps
    /// its items in order, and an absent declaration becomes the single-item
    /// scalar form. Returns whether the owned tree changed.
    fn append_declaration_item(
        &mut self,
        key: &str,
        item: impl Into<String>,
    ) -> Result<bool, EditError> {
        let item = item.into();
        if key.is_empty() || item.is_empty() {
            return Err(EditError::GeneratedInvalid);
        }
        let Self::Parsed { children, .. } = self else {
            return Ok(false);
        };
        let Some(index) = children
            .iter()
            .position(|child| owned_declaration_key(child).as_deref() == Some(key))
        else {
            let replacement = OwnedDeclaration::scalar(key, item).into_block()?;
            let position =
                children_slot(children, 2);
            children.insert(position, replacement);
            return Ok(true);
        };
        let Some(existing) = owned_block_declaration(&children[index]) else {
            return Err(EditError::GeneratedInvalid);
        };
        let value = match existing.value {
            OwnedDeclarationValue::Scalar(value) => OwnedDeclarationValue::List(vec![value, item]),
            OwnedDeclarationValue::List(mut items) => {
                items.push(item);
                OwnedDeclarationValue::List(items)
            }
            OwnedDeclarationValue::Sequence(mut items) => {
                items.push(item);
                OwnedDeclarationValue::Sequence(items)
            }
        };
        children[index] = OwnedDeclaration {
            key: key.to_string(),
            value,
        }
        .into_block()?;
        Ok(true)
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

pub(crate) fn owned_attribute_rank(attribute: &OwnedAttribute) -> u8 {
    match attribute {
        OwnedAttribute::Id(_) => 0,
        OwnedAttribute::Class(_) => 1,
        OwnedAttribute::Pair { .. } => 2,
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

/// Set a direct property on a parsed owner to a scalar or list value,
/// converting between the leaf and child-bearing spellings as required.
///
/// An existing property is replaced in place; an absent one is inserted at its
/// authoring slot. Unrelated bytes stay identical. Setting an equal value
/// returns `Ok(None)`.
pub fn set_owned_declaration(
    parsed: &ParsedDocument,
    owner: Range<usize>,
    declaration: OwnedDeclaration,
) -> Result<Option<TextEdit>, EditError> {
    let replacement = declaration.clone().into_block()?;
    let children = owned_children(parsed, owner.clone(), &[PROPERTY])?;
    if let Some(child) = property_child(children, &declaration.key) {
        let existing = owned_block_declaration(&child.block).ok_or(EditError::GeneratedInvalid)?;
        if existing.value == declaration.value {
            return Ok(None);
        }
        return replace_owned_child(parsed, child.range, &replacement).map(Some);
    }
    insert_owned_child(parsed, owner, &replacement, declaration_ranking()).map(Some)
}

/// Remove a direct property (leaf or child-bearing) from a parsed owner.
/// Returns `Ok(None)` when the key is absent, so removal is idempotent.
pub fn remove_owned_declaration(
    parsed: &ParsedDocument,
    owner: Range<usize>,
    key: &str,
) -> Result<Option<TextEdit>, EditError> {
    let children = owned_children(parsed, owner, &[PROPERTY])?;
    match property_child(children, key) {
        Some(child) => remove_owned_child(parsed, child.range).map(Some),
        None => Ok(None),
    }
}

/// Append one authored item to a direct property's list value on a parsed
/// owner: a list gains the item after its last item, a scalar is promoted to a
/// list, and an absent property becomes the single-item scalar form.
pub fn append_owned_declaration_item(
    parsed: &ParsedDocument,
    owner: Range<usize>,
    key: &str,
    item: &str,
) -> Result<Option<TextEdit>, EditError> {
    if key.is_empty() || item.is_empty() {
        return Err(EditError::GeneratedInvalid);
    }
    let children = owned_children(parsed, owner.clone(), &[PROPERTY])?;
    let Some(child) = property_child(children, key) else {
        return set_owned_declaration(parsed, owner, OwnedDeclaration::scalar(key, item));
    };
    let existing = owned_block_declaration(&child.block).ok_or(EditError::GeneratedInvalid)?;
    match existing.value {
        OwnedDeclarationValue::Scalar(value) => set_owned_declaration(
            parsed,
            owner,
            OwnedDeclaration::list(key, [value, item.into()]),
        ),
        OwnedDeclarationValue::List(_) => {
            append_owned_last_child(parsed, child.range, &OwnedBlock::marked(LIST_ITEM, item))
                .map(Some)
        }
        OwnedDeclarationValue::Sequence(_) => {
            append_owned_last_child(parsed, child.range, &OwnedBlock::marked(FACET, item))
                .map(Some)
        }
    }
}

fn green_owner<'a>(
    document: &'a GreenDocument,
    owner: &Range<usize>,
) -> Result<(&'a ParsedDocument, Range<usize>, usize), EditError> {
    let shard = document
        .shard_at(owner.start)
        .ok_or(EditError::InvalidRange)?;
    if owner.end > shard.range().end || owner.start > owner.end {
        return Err(EditError::InvalidRange);
    }
    let offset = shard.offset();
    Ok((
        shard.shard().parsed(),
        owner.start - offset..owner.end - offset,
        offset,
    ))
}

fn rebased(edit: Option<TextEdit>, offset: usize) -> Option<TextEdit> {
    edit.map(|mut edit| {
        edit.range = edit.range.start + offset..edit.range.end + offset;
        edit
    })
}

/// Set a direct property by key in a green revision.
pub fn set_green_declaration(
    document: &GreenDocument,
    owner: Range<usize>,
    declaration: OwnedDeclaration,
) -> Result<Option<TextEdit>, EditError> {
    let (parsed, local, offset) = green_owner(document, &owner)?;
    Ok(rebased(set_owned_declaration(parsed, local, declaration)?, offset))
}

/// Remove a direct property by key in a green revision.
pub fn remove_green_declaration(
    document: &GreenDocument,
    owner: Range<usize>,
    key: &str,
) -> Result<Option<TextEdit>, EditError> {
    let (parsed, local, offset) = green_owner(document, &owner)?;
    Ok(rebased(remove_owned_declaration(parsed, local, key)?, offset))
}

/// Append one authored item to a direct property by key in a green revision.
pub fn append_green_declaration_item(
    document: &GreenDocument,
    owner: Range<usize>,
    key: &str,
    item: &str,
) -> Result<Option<TextEdit>, EditError> {
    let (parsed, local, offset) = green_owner(document, &owner)?;
    Ok(rebased(
        append_owned_declaration_item(parsed, local, key, item)?,
        offset,
    ))
}

/// Insert a new direct declaration on a green owner at its authoring slot;
/// existing declarations keep their bytes and order.
pub fn insert_green_block_attribute(
    document: &GreenDocument,
    owner: Range<usize>,
    item: OwnedAttribute,
) -> Result<TextEdit, EditError> {
    plumb_edit::insert_green_child(document, owner, &item.into_block(), declaration_ranking())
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
