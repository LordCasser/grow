//! Host-owned draft prompt queue (`QueuePane` buffer).
//!
//! Queued follow-up prompts stay in host memory (zero `journal.jsonl` churn) so
//! users can freely edit, delete, reorder, or clear drafts while a turn runs.
//! Non-held drafts drain automatically via Solaris `"steer"` at the next completed
//! tool-step boundary (or submit as the next user turn when the active turn settles
//! to `Idle`). Explicitly promoting a draft (second Enter / "Send now" / `Ctrl+Enter`)
//! pops it and dispatches a Solaris `"interrupt"` (`cancel_running_tools: false`)
//! directive to preempt active thinking immediately.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftAttachment {
    pub media_type: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftQueueItem {
    pub id: String,
    #[serde(default)]
    pub version: u64,
    pub text: String,
    pub attachments: Vec<DraftAttachment>,
    /// Optional host-expanded `<skill_information>` payload attached to an explicit `/skill`
    /// prompt so model context still receives the expanded skill body when the draft drains
    /// without polluting `QueuePane` editable `text`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_information: Option<String>,
    /// Optional held edit token when the user is actively editing this item in `QueuePane`.
    pub held_by_edit_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftQueueSnapshot {
    pub version: u64,
    pub items: Vec<DraftQueueItem>,
}

#[derive(Debug, Default)]
pub struct DraftQueue {
    version: u64,
    next_id: u64,
    items: VecDeque<DraftQueueItem>,
}

impl DraftQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn snapshot(&self) -> DraftQueueSnapshot {
        DraftQueueSnapshot {
            version: self.version,
            items: self.items.iter().cloned().collect(),
        }
    }

    pub fn enqueue(
        &mut self,
        text: impl Into<String>,
        attachments: Vec<DraftAttachment>,
    ) -> DraftQueueItem {
        self.enqueue_with_skill_info(text, attachments, None)
    }

    pub fn enqueue_with_skill_info(
        &mut self,
        text: impl Into<String>,
        attachments: Vec<DraftAttachment>,
        skill_information: Option<String>,
    ) -> DraftQueueItem {
        self.next_id += 1;
        self.version += 1;
        let item = DraftQueueItem {
            id: format!("q-{}", self.next_id),
            version: 1,
            text: text.into(),
            attachments,
            skill_information,
            held_by_edit_id: None,
        };
        self.items.push_back(item.clone());
        item
    }

    pub fn hold_for_edit(&mut self, id: &str, edit_id: impl Into<String>) -> bool {
        let Some(item) = self.items.iter_mut().find(|i| i.id == id) else {
            return false;
        };
        item.held_by_edit_id = Some(edit_id.into());
        item.version = item.version.saturating_add(1);
        self.version += 1;
        true
    }

    pub fn release_edit(&mut self, id: &str, edit_id: &str) -> bool {
        let Some(item) = self.items.iter_mut().find(|i| i.id == id) else {
            return false;
        };
        if item.held_by_edit_id.as_deref() == Some(edit_id) {
            item.held_by_edit_id = None;
            item.version = item.version.saturating_add(1);
            self.version += 1;
            true
        } else {
            false
        }
    }

    pub fn edit_text(
        &mut self,
        id: &str,
        expected_version: Option<u64>,
        new_text: impl Into<String>,
    ) -> Result<(), &'static str> {
        let Some(item) = self.items.iter_mut().find(|i| i.id == id) else {
            return Err("item not found");
        };
        if let Some(v) = expected_version
            && v != item.version
        {
            return Err("version mismatch");
        }
        item.text = new_text.into();
        item.held_by_edit_id = None;
        item.version = item.version.saturating_add(1);
        self.version += 1;
        Ok(())
    }

    pub fn remove(&mut self, id: &str, expected_version: Option<u64>) -> Result<DraftQueueItem, &'static str> {
        let Some(pos) = self.items.iter().position(|i| i.id == id) else {
            return Err("item not found");
        };
        if let Some(v) = expected_version
            && v != self.items[pos].version
        {
            return Err("version mismatch");
        }
        let removed = self.items.remove(pos).expect("index checked");
        self.version += 1;
        Ok(removed)
    }

    pub fn reorder(&mut self, ordered_ids: &[String]) -> Result<(), &'static str> {
        if ordered_ids.len() != self.items.len() {
            return Err("reorder length mismatch");
        }
        // Validate every ID and reject duplicates BEFORE mutating `self.items` so failed
        // reorders are strictly atomic and never drop queued drafts.
        let mut seen = std::collections::HashSet::with_capacity(ordered_ids.len());
        let mut indices = Vec::with_capacity(ordered_ids.len());
        for id in ordered_ids {
            if !seen.insert(id.as_str()) {
                return Err("duplicate queue item id");
            }
            let Some(pos) = self.items.iter().position(|i| &i.id == id) else {
                return Err("unknown queue item id");
            };
            indices.push(pos);
        }
        let mut slots: Vec<Option<DraftQueueItem>> =
            self.items.drain(..).map(Some).collect();
        let mut reordered = VecDeque::with_capacity(indices.len());
        for idx in indices {
            if let Some(item) = slots[idx].take() {
                reordered.push_back(item);
            }
        }
        self.items = reordered;
        self.version += 1;
        Ok(())
    }

    /// Restore a popped draft back to the front of the queue (e.g. when a submit/steer fails)
    /// without losing user text or attachments.
    pub fn push_front(&mut self, item: DraftQueueItem) {
        self.items.push_front(item);
        self.version += 1;
    }

    pub fn clear(&mut self) {
        if !self.items.is_empty() {
            self.items.clear();
            self.version += 1;
        }
    }

    /// Pop a specific queued item (optionally applying a final `new_text` edit)
    /// for immediate mid-turn `steer` interjection.
    pub fn take_for_steer(&mut self, id: &str, new_text: Option<String>) -> Option<DraftQueueItem> {
        let pos = self.items.iter().position(|i| i.id == id)?;
        let mut item = self.items.remove(pos)?;
        if let Some(text) = new_text {
            item.text = text;
        }
        item.held_by_edit_id = None;
        self.version += 1;
        Some(item)
    }

    /// Pop the next ready (not actively held in the editor) draft when the session hits `Idle`.
    pub fn pop_next_for_idle(&mut self) -> Option<DraftQueueItem> {
        let pos = self.items.iter().position(|i| i.held_by_edit_id.is_none())?;
        let item = self.items.remove(pos)?;
        self.version += 1;
        Some(item)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_supports_edit_hold_reorder_and_steer_pop() {
        let mut q = DraftQueue::new();
        let a = q.enqueue("first", vec![]);
        let b = q.enqueue("second", vec![]);
        assert!(q.hold_for_edit(&a.id, "edit-1"));

        // Held head item is skipped on idle drain while second item drains cleanly!
        let drained = q.pop_next_for_idle().unwrap();
        assert_eq!(drained.id, b.id);

        q.edit_text(&a.id, None, "first-updated").unwrap();
        let c = q.enqueue("third", vec![]);
        q.reorder(&[c.id.clone(), a.id.clone()]).unwrap();

        let steered = q.take_for_steer(&a.id, Some("steered-now".into())).unwrap();
        assert_eq!(steered.text, "steered-now");
        assert_eq!(q.pop_next_for_idle().unwrap().id, c.id);
        assert!(q.is_empty());
    }

    #[test]
    fn reorder_is_atomic_on_unknown_or_duplicate_ids_and_push_front_restores_order() {
        let mut q = DraftQueue::new();
        let a = q.enqueue("first", vec![]);
        let b = q.enqueue("second", vec![]);
        let version_before = q.version();

        // Unknown ID on the second element must NOT drop `a`.
        assert_eq!(
            q.reorder(&[a.id.clone(), "missing".into()]),
            Err("unknown queue item id")
        );
        // Duplicate IDs must also fail without mutating the queue.
        assert_eq!(
            q.reorder(&[a.id.clone(), a.id.clone()]),
            Err("duplicate queue item id")
        );
        assert_eq!(q.version(), version_before);
        let ids: Vec<String> = q.snapshot().items.into_iter().map(|i| i.id).collect();
        assert_eq!(ids, vec![a.id.clone(), b.id.clone()]);

        // Pop + push_front restores the exact head item.
        let popped = q.pop_next_for_idle().unwrap();
        assert_eq!(popped.id, a.id);
        q.push_front(popped);
        let restored: Vec<String> = q.snapshot().items.into_iter().map(|i| i.id).collect();
        assert_eq!(restored, vec![a.id, b.id]);
    }
}
