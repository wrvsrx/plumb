use std::fmt;

use plumb_authoring::{green_property_source, replace_green_property_source};
use plumb_edit::{green_marked_head_source, green_marked_owner_range, replace_green_marked_head_source};

use crate::{DocumentEntry, DocumentEdit, WorkspaceEdit};

const ITEM_MARKERS: &[&str] = &["-", ".", "#"];

#[derive(Debug, Clone, Copy, Default)]
pub enum ItemSourcePart {
    #[default]
    Head,
    Properties,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ItemSourceError {
    StaleRevision,
    Unavailable,
    InvalidSource(String),
}

impl fmt::Display for ItemSourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StaleRevision => f.write_str("the document changed; reopen the item before retrying"),
            Self::Unavailable => f.write_str("the item is not available in this document revision"),
            Self::InvalidSource(error) => f.write_str(error),
        }
    }
}

impl DocumentEntry {
    /// Editable heads use the same visible item roles as the rendered body.
    pub fn can_edit_item_head(&self, start: usize) -> bool {
        let Some(current) = self.current.as_ref().filter(|current| current.revision == self.revision && self.parsed.is_valid()) else {
            return false;
        };
        let output = &current.output;
        output.headings().heading_at_node_start(start).is_some()
            || output.lists().groups.iter()
                .take_while(|group| group.range.start <= start)
                .filter(|group| group.range.contains(&start))
                .any(|group| group.items.binary_search_by_key(&start, |item| item.range.start).is_ok())
    }

    fn check_item_source(&self, revision: i64, start: usize) -> Result<(), ItemSourceError> {
        if revision != self.revision {
            return Err(ItemSourceError::StaleRevision);
        }
        if !self.can_edit_item_head(start) {
            return Err(ItemSourceError::Unavailable);
        }
        Ok(())
    }

    pub fn item_source(&self, revision: i64, start: usize, part: ItemSourcePart) -> Result<String, ItemSourceError> {
        self.check_item_source(revision, start)?;
        let document = self.parsed.green();
        match part {
            ItemSourcePart::Head => green_marked_head_source(document, start, ITEM_MARKERS)
                .map_err(|_| ItemSourceError::Unavailable),
            ItemSourcePart::Properties => {
                let owner = green_marked_owner_range(document, start, ITEM_MARKERS)
                    .map_err(|_| ItemSourceError::Unavailable)?;
                green_property_source(document, owner).map_err(|error| ItemSourceError::InvalidSource(error.to_string()))
            }
        }
    }

    pub fn replace_item_source(
        &self,
        revision: i64,
        start: usize,
        part: ItemSourcePart,
        source: &str,
    ) -> Result<Option<WorkspaceEdit>, ItemSourceError> {
        self.check_item_source(revision, start)?;
        let document = self.parsed.green();
        let edits = match part {
            ItemSourcePart::Head => replace_green_marked_head_source(document, start, ITEM_MARKERS, source)
                .map_err(|error| ItemSourceError::InvalidSource(error.to_string()))?.into_iter().collect(),
            ItemSourcePart::Properties => {
                let owner = green_marked_owner_range(document, start, ITEM_MARKERS)
                    .map_err(|_| ItemSourceError::Unavailable)?;
                replace_green_property_source(document, owner, source)
                    .map_err(|error| ItemSourceError::InvalidSource(error.to_string()))?
            }
        };
        Ok((!edits.is_empty()).then(|| WorkspaceEdit {
            document_changes: vec![DocumentEdit {
                path: self.path.clone(),
                expected_revision: self.revision,
                edits,
            }],
            ..WorkspaceEdit::default()
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use crate::{apply_document_edit, Workspace};

    use super::*;

    #[test]
    fn guarded_item_head_uses_current_overlay_and_body_roles() {
        let path = Path::new("/test/note.plumb");
        let source = "`= tags\n `- hidden\n`# Section\n `- Edit\n  `- Keep\n`|\n `- table row\n";
        let start = source.find("`- Edit").unwrap();
        let mut workspace = Workspace::new();
        let old = workspace.insert(path, 10, source).clone();
        assert_eq!(old.item_source(10, start, ItemSourcePart::Head).as_deref(), Ok("`- Edit"));
        assert!(old.can_edit_item_head(source.find("`# Section").unwrap()));
        assert!(!old.can_edit_item_head(source.find("`- hidden").unwrap()));
        assert!(!old.can_edit_item_head(source.find("`- table row").unwrap()));
        assert_eq!(old.item_source(10, start, ItemSourcePart::Properties).as_deref(), Ok(""));
        assert_eq!(old.item_source(9, start, ItemSourcePart::Properties), Err(ItemSourceError::StaleRevision));
        let properties = old.replace_item_source(10, start, ItemSourcePart::Properties, "`= custom hello").unwrap().unwrap();
        let updated = apply_document_edit(source.into(), path, 10, properties).unwrap();
        assert!(updated.contains("  `= custom hello\n") && updated.contains("  `- Keep\n"));
        let edit = old.replace_item_source(10, start, ItemSourcePart::Head, "`- Updated").unwrap().unwrap();
        assert_eq!(apply_document_edit(source.to_owned(), path, 10, edit).unwrap(), source.replace("Edit", "Updated"));

        let current = workspace.insert(path, 11, source.replace("Edit", "broken {"));
        assert_eq!(current.item_source(10, start, ItemSourcePart::Head), Err(ItemSourceError::StaleRevision));
        assert_eq!(current.item_source(11, start, ItemSourcePart::Head), Err(ItemSourceError::Unavailable));
        assert_eq!(old.item_source(10, start, ItemSourcePart::Head).as_deref(), Ok("`- Edit"));
    }
}
