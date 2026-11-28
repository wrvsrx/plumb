use std::fmt;

use plumb_edit::{green_marked_head_source, replace_green_marked_head_source, HeadSourceError};

use crate::{DocumentEntry, DocumentEdit, WorkspaceEdit};

const ITEM_MARKERS: &[&str] = &["-", ".", "#"];

#[derive(Debug, PartialEq, Eq)]
pub enum ItemHeadError {
    StaleRevision,
    Unavailable,
    InvalidSource(HeadSourceError),
}

impl fmt::Display for ItemHeadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StaleRevision => f.write_str("the document changed; reopen the item before retrying"),
            Self::Unavailable => f.write_str("the item is not available in this document revision"),
            Self::InvalidSource(error) => error.fmt(f),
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

    fn check_item_head(&self, revision: i64, start: usize) -> Result<(), ItemHeadError> {
        if revision != self.revision {
            return Err(ItemHeadError::StaleRevision);
        }
        if !self.can_edit_item_head(start) {
            return Err(ItemHeadError::Unavailable);
        }
        Ok(())
    }

    pub fn item_head_source(&self, revision: i64, start: usize) -> Result<String, ItemHeadError> {
        self.check_item_head(revision, start)?;
        green_marked_head_source(self.parsed.green(), start, ITEM_MARKERS)
            .map_err(|_| ItemHeadError::Unavailable)
    }

    pub fn replace_item_head_source(
        &self,
        revision: i64,
        start: usize,
        source: &str,
    ) -> Result<Option<WorkspaceEdit>, ItemHeadError> {
        self.check_item_head(revision, start)?;
        let edit = replace_green_marked_head_source(self.parsed.green(), start, ITEM_MARKERS, source)
            .map_err(ItemHeadError::InvalidSource)?;
        Ok(edit.map(|edit| WorkspaceEdit {
            document_changes: vec![DocumentEdit {
                path: self.path.clone(),
                expected_revision: self.revision,
                edits: vec![edit],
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
        assert_eq!(old.item_head_source(10, start).as_deref(), Ok("`- Edit"));
        assert!(old.can_edit_item_head(source.find("`# Section").unwrap()));
        assert!(!old.can_edit_item_head(source.find("`- hidden").unwrap()));
        assert!(!old.can_edit_item_head(source.find("`- table row").unwrap()));
        let edit = old.replace_item_head_source(10, start, "`- Updated").unwrap().unwrap();
        assert_eq!(apply_document_edit(source.to_owned(), path, 10, edit).unwrap(), source.replace("Edit", "Updated"));

        let current = workspace.insert(path, 11, source.replace("Edit", "broken {"));
        assert_eq!(current.item_head_source(10, start), Err(ItemHeadError::StaleRevision));
        assert_eq!(current.item_head_source(11, start), Err(ItemHeadError::Unavailable));
        assert_eq!(old.item_head_source(10, start).as_deref(), Ok("`- Edit"));
    }
}
