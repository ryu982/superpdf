use crate::model::DocumentTab;
use std::collections::HashSet;

const MAX_HISTORY_DEPTH: usize = 30;

#[derive(Debug, Clone)]
pub struct HistoryEntry {
    pub tabs: Vec<DocumentTab>,
    pub active_tab_id: Option<String>,
    pub description: String,
}

#[derive(Debug, Default)]
pub struct HistoryManager {
    undo_stack: Vec<HistoryEntry>,
    redo_stack: Vec<HistoryEntry>,
}

impl HistoryManager {
    pub fn push(&mut self, entry: HistoryEntry) {
        self.undo_stack.push(entry);
        if self.undo_stack.len() > MAX_HISTORY_DEPTH {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }

    pub fn undo(&mut self, current: HistoryEntry) -> Option<HistoryEntry> {
        let prev = self.undo_stack.pop()?;
        self.redo_stack.push(current);
        Some(prev)
    }

    pub fn redo(&mut self, current: HistoryEntry) -> Option<HistoryEntry> {
        let next = self.redo_stack.pop()?;
        self.undo_stack.push(current);
        Some(next)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn clear(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.undo_stack.shrink_to_fit();
        self.redo_stack.shrink_to_fit();
    }

    pub fn tabs_mut(&mut self) -> impl Iterator<Item = &mut DocumentTab> {
        self.undo_stack
            .iter_mut()
            .chain(&mut self.redo_stack)
            .flat_map(|entry| &mut entry.tabs)
    }

    pub fn referenced_source_ids(&self) -> HashSet<String> {
        let mut ids = HashSet::new();
        for entry in self.undo_stack.iter().chain(self.redo_stack.iter()) {
            for tab in &entry.tabs {
                for page in &tab.pages {
                    ids.insert(page.source_id.clone());
                }
            }
        }
        ids
    }
}
