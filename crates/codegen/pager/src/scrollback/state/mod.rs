//! ScrollbackState - unified state for v3 scrollback pane.
//!
//! This combines entries, scroll position, selection, and turn-based navigation
//! into a single clean state object.

mod coordination;
pub mod groups;
mod layout;
mod nav;
mod selection;
mod timeline;
mod types;
pub mod verb_group;

pub(crate) use layout::ScrollAnchor;
pub use layout::compute_paint_window;
pub use timeline::TimelineEntry;
pub use types::*;

use layout::LayoutCache;

use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::time::{Duration, Instant};

use indexmap::IndexMap;
use ratatui::layout::Rect;

use super::block::{BlockContent, RenderBlock};
use super::blocks::tool::{EditToolCallBlock, ToolCallBlock};
use super::entry::{EntryId, ScrollbackEntry};
use super::layout::HorizontalLayout;
use super::selection::SelectionBox;
use super::sticky::{PromptDescriptor, StickyHeaderLayout, compute_sticky_layout};
use super::types::DisplayMode;
use super::wrappers::EntryRenderer;
use crate::appearance::AppearanceConfig;
use crate::render::Renderable;
use crate::theme::Theme;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PushBlockOutcome {
    pub(crate) entry_id: EntryId,
    pub(crate) inserted: bool,
}

/// Lifecycle of a scroll-up warm-up that a resize postponed until the width
/// settles. Settling is measured in FRAMES, not `prepare_layout` calls: one
/// frame prepares layout several times, so a call-based rule would run the
/// warm-up during the very resize that deferred it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum DeferredWarmAbove {
    #[default]
    Idle,
    Deferred,
    Armed,
}

/// Minimal-mode bookkeeping for the append-only native terminal scrollback.
///
/// This state is deliberately separate from transcript, viewport, selection,
/// and layout state. The `committed` set is authoritative; the cursor is only
/// a lower-bound scan hint, and the ring is the bounded expansion history.
#[derive(Debug, Default)]
struct MinimalCommitState {
    /// Entry IDs already emitted into the terminal's native scrollback. An ID
    /// set survives positional shifts caused by `shift_remove` / `remove_from`.
    committed: HashSet<EntryId>,

    /// Lowest entry index that might still be uncommitted. This is only a
    /// lower-bound hint; the ID set remains authoritative. When entry
    /// positions shift, it must never move above an uncommitted entry.
    commit_scan_cursor: usize,

    /// Bounded history of folded entries that can be re-printed by expand.
    commit_expand_ring: VecDeque<EntryId>,

    /// Entry whose native-terminal write failed during the current frame.
    ///
    /// The normal read-only frontier predicts which committable entries the
    /// later write pass will consume. Once a write actually fails, that
    /// prediction is no longer true: this entry must remain in the live tail
    /// until the next frame retries it. Keeping the failed identity beside the
    /// committed set makes every frontier consumer agree without inventing a
    /// second, renderer-local cursor.
    failed_frontier: Option<EntryId>,
}

impl MinimalCommitState {
    const EXPAND_RING_CAP: usize = 256;

    fn merge_committed_from(&mut self, other: Self) {
        // Preserve the existing reconnect behavior: only committed IDs from
        // the live tail join the original state's frontier.
        self.committed.extend(other.committed);
    }

    fn set_scan_cursor(&mut self, cursor: usize, entry_count: usize) {
        self.commit_scan_cursor = cursor.min(entry_count);
    }

    fn scan_cursor(&self) -> usize {
        self.commit_scan_cursor
    }

    fn remove(&mut self, id: EntryId) {
        self.committed.remove(&id);
        if self.failed_frontier == Some(id) {
            self.failed_frontier = None;
        }
    }

    fn is_committed(&self, id: EntryId) -> bool {
        self.committed.contains(&id)
    }

    fn mark_committed(&mut self, id: EntryId) {
        self.committed.insert(id);
        if self.failed_frontier == Some(id) {
            self.failed_frontier = None;
        }
    }

    fn failed_frontier(&self) -> Option<EntryId> {
        self.failed_frontier
    }

    fn set_failed_frontier(&mut self, id: Option<EntryId>) {
        self.failed_frontier = id;
    }

    fn remove_at(&mut self, id: EntryId, index: Option<usize>) {
        self.remove(id);
        if let Some(index) = index
            && index < self.commit_scan_cursor
        {
            self.commit_scan_cursor -= 1;
        }
    }

    fn clamp_cursor(&mut self, entry_count: usize) {
        self.commit_scan_cursor = self.commit_scan_cursor.min(entry_count);
    }

    fn clear(&mut self) {
        self.committed.clear();
        self.commit_scan_cursor = 0;
        self.commit_expand_ring.clear();
        self.failed_frontier = None;
    }

    fn record_for_expand(&mut self, id: EntryId) {
        self.commit_expand_ring.push_back(id);
        while self.commit_expand_ring.len() > Self::EXPAND_RING_CAP {
            self.commit_expand_ring.pop_front();
        }
    }

    fn take_expandable(&mut self, entries: &IndexMap<EntryId, ScrollbackEntry>) -> Option<EntryId> {
        while let Some(id) = self.commit_expand_ring.pop_back() {
            if entries.contains_key(&id) {
                return Some(id);
            }
        }
        None
    }
}

/// Unified scrollback state for the v3 pager.
#[derive(Debug)]
pub struct ScrollbackState {
    // Content
    /// All entries in the scrollback, keyed by EntryId for O(1) lookup.
    /// IndexMap preserves insertion order for rendering.
    entries: IndexMap<EntryId, ScrollbackEntry>,

    /// Derived O(1) index for immutable domain events. Long replay streams can
    /// contain thousands of notices/subagent lifecycle facts; scanning the
    /// complete transcript for every event turns reconnect into O(n²).
    immutable_event_entries: HashMap<String, EntryId>,

    /// Next entry ID to assign.
    next_id: u64,

    /// Set of currently running entry IDs.
    /// Used for O(running) visible animation checks.
    running: HashSet<EntryId>,

    /// Entry IDs whose finish-flash (accent stays bright for
    /// [`FINISH_FLASH_DURATION_MS`] after completion) may still be active.
    /// Lets UI-deadline maintenance check O(flashing) recently-finished entries
    /// instead of scanning every entry's `finished_at`.
    /// Pushed by `finish_running_with_time`, drained by [`Self::maintain`].
    flashing: Vec<EntryId>,

    /// Set of entry IDs with potentially stale cached heights.
    /// Used for incremental layout updates - only these entries need height recomputation.
    dirty_heights: HashSet<EntryId>,

    /// Minimal-mode native-scrollback bookkeeping. Transcript content and all
    /// interactive view state remain owned directly by this state.
    minimal_commit: MinimalCommitState,

    // Scroll
    /// Scroll offset in rows from top.
    ///
    /// `usize` (not `u16`): a long session can render well past 65 535 rows, so
    /// the cumulative scroll position must match `virtual_y` (`Vec<usize>`).
    /// A `u16` here stranded the bottom of very long sessions.
    scroll_offset: usize,

    /// Total content height (cached, updated on render).
    ///
    /// `usize` for the same reason as `scroll_offset`: the summed height of a
    /// long session can exceed `u16::MAX`.
    total_height: usize,

    /// Viewport height (set on render). Stays `u16` — a terminal is never
    /// 65 535 rows tall.
    viewport_height: u16,

    /// Whether auto-scroll is enabled (follow new content).
    follow_mode: bool,

    /// Keep the current content at the viewport top until it overflows.
    /// This lets dispatch_send_prompt place a prompt at the viewport top while
    /// still enabling follow for new content below it.
    follow_preserve_scroll: bool,

    /// Content identity across estimate/exact changes and cache invalidation.
    /// The last resolved offset distinguishes a layout shift from an explicit
    /// reposition (including fold anchoring), which must establish a new anchor.
    follow_anchor: Option<(ScrollAnchor, usize)>,

    // Selection
    /// Currently selected entry index.
    selected: Option<usize>,

    /// Selection box to be rendered by the frame (computed during render).
    /// This is stored here so the frame can render it after the scrollback pane.
    selection_box: Option<SelectionBox>,

    // Turns
    /// Detected turns in the conversation.
    turns: Vec<Turn>,

    /// Index of the currently viewed turn.
    current_turn: Option<usize>,

    /// View mode: all turns or single turn.
    view_mode: ViewMode,

    // Cache
    /// Last width used for rendering (to detect resize).
    // Width change invalidates the entire layout cache and triggers a full
    // recompute of entry heights. Resize events are debounced at the event-loop
    // level so only the final width triggers a rebuild.
    last_width: u16,

    /// Layout cache for navigation (entry heights, prompt descriptors).
    layout_cache: Option<LayoutCache>,

    // Sticky modes
    /// Display mode applied to thinking blocks when they finish running.
    /// Defaults to `Collapsed` (auto-collapse on finish).
    /// Toggled by `expand_all_thinking()` (Ctrl+E) between `Expanded` and `Collapsed`.
    thinking_display_mode: DisplayMode,

    // Appearance
    /// Current appearance configuration (hot-reloadable).
    appearance: AppearanceConfig,

    // Batching
    /// When > 0, `push()` defers turn indexing and appends estimated layouts.
    /// Call `begin_batch()` before bulk insertions and `end_batch()` after.
    batch_depth: u32,

    /// True when gap_after values may need recomputation (display_mode changed,
    /// entries added/removed). Streaming content mutations (`push_chunk_to_*`)
    /// leave this false, enabling an O(1) incremental virtual_y patch instead
    /// of an O(n) full rebuild.
    gaps_may_be_dirty: bool,

    warm_above: DeferredWarmAbove,

    /// Set of group-start EntryIds whose group has been manually expanded
    /// by the user (pressing l/Enter on the group header). When a group's
    /// first entry ID is in this set, the fold pass (`groups::apply`) marks
    /// its span expanded instead of hiding entries.
    expanded_groups: HashSet<EntryId>,

    /// Stable permission audit entity that remains open until the primary
    /// agent completes a turn. New decisions mutate this one entry, so
    /// unrelated transcript rows stay in order and cannot split the group.
    active_permission_group: Option<EntryId>,
    /// Monotonic primary-turn boundary for permission aggregation. Unlike an
    /// entry ID this survives cursor-found reconnect staging even when the
    /// staging half contains no permission block of its own.
    permission_epoch: u64,

    // Link map
    /// Monotonically increasing counter, bumped when visible link positions or
    /// policy inputs change. Used by `VisibleLinkMap::is_stale()` to skip rebuilds.
    generation: u64,

    /// Bumped only when entries are added/removed or an entry's content changes
    /// — never on display toggles (fold/raw/group), appearance, scroll, or
    /// viewport. A stable invalidation key for content-derived caches that must
    /// survive view changes, unlike `generation`.
    content_generation: u64,

    /// Test-only count of full `rebuild_layout` calls, so reveal tests can
    /// assert the fast path skips the O(history) rebuild for visible matches.
    #[cfg(test)]
    layout_rebuilds: usize,

    /// Height override for the inline-edited entry: measurement reports this
    /// instead of the block's natural height so the layout reserves room for
    /// the live edit textarea. Cleared when editing ends.
    pub(super) inline_edit_height: Option<(EntryId, u16)>,

    /// Session/worktree cwd (`AgentSession.cwd`) for Expanded tool paths.
    cwd: Option<std::path::PathBuf>,
}

impl Default for ScrollbackState {
    fn default() -> Self {
        Self::new()
    }
}

impl ScrollbackState {
    /// Authoritative command facts win over an out-of-order RPC error or
    /// transient progress. This does not deduplicate durable notices.
    pub(crate) fn has_command_result(&self, invocation_id: &str) -> bool {
        self.iter_entries().any(|(_, entry)| {
            matches!(&entry.block,
            RenderBlock::Notice(notice)
                if notice.command_invocation_id.as_deref() == Some(invocation_id))
        })
    }

    /// Create a new empty state.
    pub fn new() -> Self {
        Self {
            entries: IndexMap::new(),
            immutable_event_entries: HashMap::new(),
            next_id: 1, // Start at 1 so 0 can be a sentinel
            running: HashSet::new(),
            flashing: Vec::new(),
            dirty_heights: HashSet::new(),
            minimal_commit: MinimalCommitState::default(),
            scroll_offset: 0,
            total_height: 0,
            viewport_height: 0,
            follow_mode: true,
            follow_preserve_scroll: false,
            follow_anchor: None,
            selected: None,
            selection_box: None,
            turns: Vec::new(),
            current_turn: None,
            view_mode: ViewMode::AllTurns,
            last_width: 0,
            layout_cache: None,
            thinking_display_mode: DisplayMode::Collapsed,
            appearance: AppearanceConfig::default(),
            batch_depth: 0,
            gaps_may_be_dirty: false,
            warm_above: DeferredWarmAbove::Idle,
            expanded_groups: HashSet::new(),
            active_permission_group: None,
            permission_epoch: 0,
            generation: 0,
            content_generation: 0,
            #[cfg(test)]
            layout_rebuilds: 0,
            inline_edit_height: None,
            cwd: None,
        }
    }

    pub fn cwd(&self) -> Option<&std::path::Path> {
        self.cwd.as_deref()
    }

    /// Update session cwd; invalidates cwd-dependent paint, layout, and link maps.
    pub fn set_cwd(&mut self, cwd: Option<std::path::PathBuf>) {
        if self.cwd == cwd {
            return;
        }
        self.cwd = cwd;
        for entry in self.entries.values_mut() {
            entry.invalidate_cache();
        }
        self.dirty_heights = self.entries.keys().copied().collect();
        self.layout_cache = None;
        self.gaps_may_be_dirty = true;
        self.bump_generation();
    }

    /// Create an empty state that continues this one's identity: same
    /// appearance and user view preferences, `EntryId` allocation resumes from
    /// this state's counter, and the invalidation generations continue (one
    /// past this state's, since the content visibly changes at the swap).
    /// Scroll position and selection deliberately reset with the content.
    ///
    /// Used by the reconnect session-reload to stage replay into fresh state
    /// while the pre-outage content is stashed for a possible restore: keeping
    /// the id space shared means `EntryId`s referenced across the swap (e.g.
    /// `SubagentInfo::scrollback_entry_id`) dangle harmlessly instead of
    /// aliasing an unrelated entry, and lets
    /// [`Self::append_entries_from`] merge without collisions. The generation
    /// continuity keeps equality-cached consumers (`VisibleLinkMap::is_stale`,
    /// the search index) from mistaking the swapped-in state for the one they
    /// indexed.
    pub fn fresh_continuation(&self) -> Self {
        let mut fresh = Self::new();
        fresh.next_id = self.next_id;
        fresh.appearance = self.appearance.clone();
        fresh.thinking_display_mode = self.thinking_display_mode;
        fresh.view_mode = self.view_mode;
        fresh.follow_mode = self.follow_mode;
        fresh.cwd = self.cwd.clone();
        fresh.permission_epoch = self.permission_epoch;
        fresh.generation = self.generation.wrapping_add(1);
        fresh.content_generation = self.content_generation.wrapping_add(1);
        fresh
    }

    /// Lowest `EntryId` value a future [`push`](Self::push) may assign.
    pub(crate) fn id_floor(&self) -> u64 {
        self.next_id
    }

    /// Ensure future `EntryId`s are allocated at or above `floor`.
    ///
    /// Called when a stashed state is swapped back in after a
    /// [`fresh_continuation`](Self::fresh_continuation) sibling allocated ids,
    /// so ids handed out by the discarded sibling are never reused.
    pub(crate) fn raise_id_floor(&mut self, floor: u64) {
        self.next_id = self.next_id.max(floor);
    }

    /// Advance the invalidation generations strictly past a discarded
    /// [`fresh_continuation`](Self::fresh_continuation) sibling's, so caches
    /// keyed on counter equality (link map, search index) that last saw the
    /// sibling cannot mistake this state for it after a restore swap.
    pub(crate) fn raise_invalidation_floor(&mut self, sibling: (u64, u64)) {
        self.generation = self.generation.max(sibling.0);
        self.content_generation = self.content_generation.max(sibling.1);
        self.bump_content_generation();
    }

    /// The invalidation-generation pair, for [`Self::raise_invalidation_floor`].
    pub(crate) fn invalidation_generations(&self) -> (u64, u64) {
        (self.generation, self.content_generation)
    }

    /// Whether a [`begin_batch`](Self::begin_batch) is currently open.
    pub(crate) fn in_batch(&self) -> bool {
        self.batch_depth > 0
    }

    /// Append all entries from `tail` (a
    /// [`fresh_continuation`](Self::fresh_continuation) sibling of this state)
    /// after the existing content, preserving their `EntryId`s so tracker
    /// references into the tail stay valid.
    ///
    /// Used by the cursor-found reconnect reload: nothing was replayed, so the
    /// pre-outage transcript is kept and only the post-cursor live tail that
    /// accumulated in the staging state is attached below it.
    pub(crate) fn append_entries_from(&mut self, mut tail: ScrollbackState) {
        debug_assert!(
            tail.next_id >= self.next_id,
            "append_entries_from requires a fresh_continuation sibling (shared id space)"
        );
        self.merge_coordination_rows_from_tail(&mut tail);
        // Cursor-tail replay may repeat notices or a parent-message receipt
        // already present in the pre-reload transcript. Preserve the original
        // row and native commit state when joining the tail, just as push_block does.
        let repeated_events = tail
            .entries
            .iter()
            .filter_map(|(id, entry)| {
                let event_id = match &entry.block {
                    RenderBlock::Notice(notice) => notice.event_id.as_deref(),
                    RenderBlock::ToolCall(ToolCallBlock::Other(block))
                        if block.immutable_event_id().is_some_and(|event_id| {
                            event_id.starts_with("parent-message:")
                                && block.communication_body().is_some()
                        }) =>
                    {
                        block.immutable_event_id()
                    }
                    _ => None,
                }?;
                let original = self.immutable_event_entries.get(event_id)?;
                Some((*id, *original))
            })
            .collect::<Vec<_>>();
        for (tail_id, original_id) in repeated_events {
            if tail.is_committed(tail_id) {
                self.minimal_commit.mark_committed(original_id);
            }
            tail.remove_entry(tail_id);
        }
        // A cursor tail can repeat a lifecycle that started before the
        // reconnect. Keep the original row identity and apply the tail's
        // latest state, while a terminal original remains authoritative over
        // delayed progress.
        let image_recovery_rows = self
            .entries
            .iter()
            .filter_map(|(id, entry)| match &entry.block {
                RenderBlock::ImageRecovery(block) => Some((block.operation_id.clone(), *id)),
                _ => None,
            })
            .collect::<HashMap<_, _>>();
        let repeated_recoveries = tail
            .entries
            .iter()
            .filter_map(|(tail_id, tail_entry)| {
                let RenderBlock::ImageRecovery(tail_block) = &tail_entry.block else {
                    return None;
                };
                image_recovery_rows
                    .get(&tail_block.operation_id)
                    .copied()
                    .map(|original_id| (*tail_id, original_id))
            })
            .collect::<Vec<_>>();
        for (tail_id, original_id) in repeated_recoveries {
            let incoming = tail
                .get_by_id(tail_id)
                .and_then(|entry| match &entry.block {
                    RenderBlock::ImageRecovery(block) => Some(block.clone()),
                    _ => None,
                });
            if let Some(incoming) = incoming {
                let should_apply = self
                    .get_by_id(original_id)
                    .and_then(|entry| match &entry.block {
                        RenderBlock::ImageRecovery(existing) => {
                            Some(existing.running || !incoming.running)
                        }
                        _ => None,
                    })
                    .unwrap_or(false);
                if should_apply {
                    if let Some(original) = self.get_by_id_mut(original_id)
                        && let Some(existing) = original.block.as_image_recovery_mut()
                    {
                        existing.prompt_id = incoming.prompt_id;
                        existing.message = incoming.message;
                        existing.running = incoming.running;
                        existing.failed = incoming.failed;
                        original.invalidate_cache();
                    }
                    self.set_entry_running(original_id, incoming.running);
                }
            }
            if tail.is_committed(tail_id) {
                self.minimal_commit.mark_committed(original_id);
            }
            tail.remove_entry(tail_id);
        }
        let tail_permission_groups = tail
            .entries
            .iter()
            .filter_map(|(id, entry)| match &entry.block {
                RenderBlock::SubagentPermission(group) => Some((*id, group.epoch())),
                _ => None,
            })
            .collect::<Vec<_>>();
        let tail_permission_epoch = tail.permission_epoch;
        let tail_active_permission_group = tail.active_permission_group;
        self.entries.extend(tail.entries);
        self.rebuild_immutable_event_index();
        self.running.extend(tail.running);
        self.dirty_heights.extend(tail.dirty_heights);
        // Carry the tail's committed frontier: with a per-entry flag this
        // traveled with the entry; as an id-set it must be merged explicitly so
        // already-committed tail blocks are not re-emitted after the reload.
        self.minimal_commit
            .merge_committed_from(tail.minimal_commit);
        self.expanded_groups.extend(tail.expanded_groups);
        self.merge_permission_groups_from_tail(
            tail_permission_groups,
            tail_permission_epoch,
            tail_active_permission_group,
        );
        self.next_id = self.next_id.max(tail.next_id);
        // The tail (live during the window) is what equality-cached consumers
        // last saw — the merged state must read as newer than both halves.
        self.generation = self.generation.max(tail.generation);
        self.content_generation = self.content_generation.max(tail.content_generation);
        self.rebuild_turns();
        self.gaps_may_be_dirty = true;
        self.invalidate_layout_cache();
        self.bump_content_generation();
    }

    /// Replace the installed history prefix, leaving the live tail and its
    /// entry ids in place. History ids already present keep their fold state.
    /// Existing ids keep their native commit facts. New history rows stay
    /// pending for the initial Latest baseline; later pages install new ids
    /// without making them pending native output.
    ///
    /// A live row whose id the incoming history already carries (a user echo
    /// adopted by its `messageId`) keeps exactly one entry: the merge places
    /// it at the history position with the live value and preserves its native
    /// commit fact, while removing it from live-tail accounting.
    pub(crate) fn replace_history_prefix(
        &mut self,
        mut history: ScrollbackState,
        prefix_len: usize,
        commit_history: bool,
    ) {
        let anchor = if !self.follow_mode || self.follow_preserve_scroll {
            self.capture_scroll_anchor()
        } else {
            None
        };
        let selected_id = self
            .selected
            .and_then(|index| self.entries.get_index(index).map(|(_, entry)| entry.id));
        let prefix_len = prefix_len.min(self.entries.len());
        let preserved = self
            .entries
            .iter()
            .take(prefix_len)
            .map(|(id, entry)| {
                (
                    *id,
                    (entry.display_mode, entry.display_mode_pinned, entry.raw),
                )
            })
            .collect::<HashMap<_, _>>();
        let tail = self
            .entries
            .iter()
            .skip(prefix_len)
            .map(|(id, entry)| (*id, entry.clone()))
            .collect::<Vec<_>>();
        // Rows the history already adopted are displayed once at the history
        // position; only the remaining rows are the live tail for the
        // running/commit/cursor accounting below.
        let tail_ids = tail
            .iter()
            .map(|(id, _)| *id)
            .filter(|id| !history.entries.contains_key(id))
            .collect::<HashSet<_>>();
        let tail_running = self
            .running
            .iter()
            .copied()
            .filter(|id| tail_ids.contains(id))
            .collect::<HashSet<_>>();
        // Capture identity and native facts before removing the old prefix,
        // including live echoes the incoming history adopts out of the tail.
        let prior_ids = self.entries.keys().copied().collect::<HashSet<_>>();
        let prior_committed = self.minimal_commit.committed.clone();
        let tail_committed = prior_committed
            .iter()
            .copied()
            .filter(|id| tail_ids.contains(id))
            .collect::<Vec<_>>();
        for (id, entry) in history.entries.iter_mut() {
            if let Some((mode, pinned, raw)) = preserved.get(id) {
                entry.display_mode = *mode;
                entry.display_mode_pinned = *pinned;
                entry.raw = *raw;
            }
        }
        let history_ids = history.entries.keys().copied().collect::<Vec<_>>();
        let mut merged = IndexMap::with_capacity(history.entries.len() + tail.len());
        merged.extend(history.entries);
        merged.extend(tail);
        self.entries = merged;
        self.running = tail_running;
        self.next_id = self.next_id.max(history.next_id);
        for id in self
            .minimal_commit
            .committed
            .iter()
            .copied()
            .filter(|id| !tail_ids.contains(id))
            .collect::<Vec<_>>()
        {
            self.minimal_commit.remove(id);
        }
        for id in history_ids {
            if prior_committed.contains(&id) || (commit_history && !prior_ids.contains(&id)) {
                self.minimal_commit.mark_committed(id);
            }
        }
        for id in tail_committed {
            self.minimal_commit.mark_committed(id);
        }
        let history_len = self.entries.len().saturating_sub(tail_ids.len());
        let scan_cursor = if commit_history {
            self.entries
                .keys()
                .take(history_len)
                .position(|id| !self.minimal_commit.is_committed(*id))
                .unwrap_or(history_len)
        } else {
            0
        };
        self.minimal_commit
            .set_scan_cursor(scan_cursor, self.entries.len());
        self.rebuild_immutable_event_index();
        self.rebuild_turns();
        self.invalidate_layout_cache();
        self.selected = selected_id.and_then(|id| self.index_of_id(id));
        if let Some(anchor) = anchor {
            self.prepare_layout(self.last_width.max(1), self.viewport_height.max(1));
            self.restore_scroll_anchor(anchor);
        }
        self.bump_content_generation();
    }

    /// Worker-built seed rows have their own ID space. Give them fresh IDs
    /// above every ID the live view has issued, including already removed rows.
    pub(crate) fn prepend_child_seed_history(&mut self, mut history: ScrollbackState) {
        let mut next_id = self.next_id;
        history.entries = history
            .entries
            .into_values()
            .map(|mut entry| {
                let id = EntryId::new(next_id);
                next_id += 1;
                entry.id = id;
                (id, entry)
            })
            .collect();
        history.next_id = next_id;
        self.replace_history_prefix(history, 0, false);
    }

    /// Replace `entries[start..start+replace_len]` with worker-built `history` rows (re-assigned
    /// fresh `EntryId`s above `self.next_id`), preserving both leading entries and any live tail,
    /// while capturing and restoring [`ScrollAnchor`] so the visible viewport never jumps.
    pub(crate) fn replace_history_range(
        &mut self,
        mut history: ScrollbackState,
        start: usize,
        replace_len: usize,
    ) {
        let anchor = if !self.follow_mode || self.follow_preserve_scroll {
            self.capture_scroll_anchor()
        } else {
            None
        };
        let selected_id = self
            .selected
            .and_then(|index| self.entries.get_index(index).map(|(_, entry)| entry.id));

        let mut next_id = self.next_id;
        let fresh_entries: Vec<(EntryId, ScrollbackEntry)> = history
            .entries
            .into_values()
            .map(|mut entry| {
                let id = EntryId::new(next_id);
                next_id += 1;
                entry.id = id;
                (id, entry)
            })
            .collect();
        history.next_id = next_id;

        let total = self.entries.len();
        let clamped_start = start.min(total);
        let clamped_end = clamped_start.saturating_add(replace_len).min(total);

        let mut merged =
            IndexMap::with_capacity(clamped_start + fresh_entries.len() + (total - clamped_end));
        let mut idx = 0usize;
        let mut kept_ids = HashSet::new();
        for (id, entry) in self.entries.drain(..) {
            if idx == clamped_start {
                for (fid, fentry) in fresh_entries.iter() {
                    merged.insert(*fid, fentry.clone());
                }
            }
            if idx < clamped_start || idx >= clamped_end {
                kept_ids.insert(id);
                merged.insert(id, entry);
            }
            idx += 1;
        }
        if clamped_start == total {
            for (fid, fentry) in fresh_entries {
                merged.insert(fid, fentry);
            }
        }

        self.entries = merged;
        self.running.retain(|id| kept_ids.contains(id));
        self.next_id = self.next_id.max(next_id);
        self.minimal_commit
            .committed
            .retain(|id| self.entries.contains_key(id));
        self.minimal_commit.set_scan_cursor(0, self.entries.len());
        self.rebuild_immutable_event_index();
        self.rebuild_turns();
        self.invalidate_layout_cache();
        self.selected = selected_id.and_then(|id| self.index_of_id(id));
        if let Some(anchor) = anchor {
            self.prepare_layout(self.last_width.max(1), self.viewport_height.max(1));
            self.restore_scroll_anchor(anchor);
        }
        self.bump_content_generation();
    }

    /// Insert worker-built `history` rows at `insert_offset` (e.g. appending a newer history page
    /// right after the current history prefix and before any live tail) while preserving scroll anchor.
    pub(crate) fn insert_history_at_offset(
        &mut self,
        history: ScrollbackState,
        insert_offset: usize,
    ) {
        self.replace_history_range(history, insert_offset, 0);
    }

    /// Update the appearance configuration.
    pub fn set_appearance(&mut self, appearance: AppearanceConfig) {
        let prev_edit_expanded = self.appearance.scrollback.blocks.edit.expanded_by_default;
        let next_edit_expanded = appearance.scrollback.blocks.edit.expanded_by_default;
        self.appearance = appearance;
        if prev_edit_expanded != next_edit_expanded {
            for entry in self.entries.values_mut() {
                if entry.display_mode_pinned {
                    continue;
                }
                if let RenderBlock::ToolCall(ToolCallBlock::Edit(edit)) = &entry.block {
                    entry.display_mode = edit_default_display_mode(next_edit_expanded, edit);
                }
            }
        }
        // Invalidate caches since appearance affects rendering
        self.layout_cache = None;
        self.gaps_may_be_dirty = true;
        // Mark all entries as having dirty heights
        self.dirty_heights = self.entries.keys().copied().collect();
        for entry in self.entries.values_mut() {
            entry.invalidate_cache();
        }
        self.bump_generation();
    }

    /// Remeasure every entry when a process-wide visibility flag flips
    /// (e.g. show thinking blocks) without changing `AppearanceConfig`.
    /// Eagerly rebuilds when `last_width` is known; clears dirty markers so
    /// the next `prepare_layout` does not re-enter the incremental path.
    pub fn invalidate_heights(&mut self) {
        for entry in self.entries.values_mut() {
            entry.invalidate_cache();
        }
        self.rebuild_layout();
        self.fixup_hidden_selection();
        // rebuild_layout already remeasured; leave Case 2 empty so follow
        // mode is not re-run as if heights were still streaming-dirty.
        self.dirty_heights.clear();
        self.gaps_may_be_dirty = false;
        self.bump_generation();
    }

    /// Mark entry `id` structurally dirty: height re-measure plus gap/fold
    /// recompute on the next `prepare_layout`. For in-place block swaps that
    /// can change fold membership (e.g. a tool refinement changing its
    /// verb-group kind), where a plain cache invalidation is not enough.
    pub fn mark_structurally_dirty(&mut self, id: EntryId) {
        self.dirty_heights.insert(id);
        self.gaps_may_be_dirty = true;
    }

    /// Get current appearance config.
    pub fn appearance(&self) -> &AppearanceConfig {
        &self.appearance
    }

    /// Expire transient scrollback UI state at an explicit UI deadline.
    /// Returns true when a visible entry needs one final static repaint.
    pub fn maintain(&mut self, now: Instant) -> bool {
        let mut needs_redraw = false;
        if !self.flashing.is_empty() {
            let flash_dur = Duration::from_millis(FINISH_FLASH_DURATION_MS);
            let mut still_flashing = std::mem::take(&mut self.flashing);
            still_flashing.retain(|id| {
                let Some(idx) = self.entries.get_index_of(id) else {
                    // Entry was removed (rewind/clear) — nothing to repaint.
                    return false;
                };
                let active = self
                    .entries
                    .get_index(idx)
                    .and_then(|(_, e)| e.finished_at)
                    .is_some_and(|t| now.saturating_duration_since(t) < flash_dur);
                if !active && self.entry_index_in_viewport(idx) {
                    needs_redraw = true;
                }
                active
            });
            self.flashing = still_flashing;
        }

        needs_redraw
    }

    /// Whether any entry is still marked running (visible or not).
    pub fn has_running_entries(&self) -> bool {
        !self.running.is_empty()
    }

    /// Whether any running entry is inside the current viewport window.
    /// Conservative: with no layout yet (before the first draw), every
    /// entry counts as visible.
    fn any_running_in_viewport(&self) -> bool {
        self.running.iter().any(|id| {
            self.entries
                .get_index_of(id)
                .is_some_and(|idx| self.entry_index_in_viewport(idx))
        })
    }

    /// Check whether visible time-based pixels need motion frames.
    /// Returns `true` if there is a running entry inside the viewport window.
    /// Off-screen running entries don't need ticks — the wave phase simply
    /// resumes when they scroll back in (any scroll input re-arms the tick
    /// via the pager's visible-frame scheduler).
    ///
    /// Use this to decide whether to start the animation timer.
    pub fn needs_animation(&self) -> bool {
        !self.running.is_empty() && self.any_running_in_viewport()
    }

    /// Earliest finish-flash expiry, for the UI-state deadline scheduler.
    pub fn next_ui_deadline(&self) -> Option<Instant> {
        let duration = Duration::from_millis(FINISH_FLASH_DURATION_MS);
        self.flashing
            .iter()
            .filter_map(|id| self.entries.get(id).and_then(|e| e.finished_at))
            .filter_map(|at| at.checked_add(duration))
            .min()
    }

    // Link map generation

    /// Current link-map generation. Incremented when positions or link-policy
    /// inputs change and invalidate the visible link map.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Bump the generation counter (marks the current `VisibleLinkMap` stale).
    fn bump_generation(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    /// Generation that moves only when the entry set or an entry's content
    /// changes — not on fold/raw/group display toggles, appearance, scroll, or
    /// viewport. Stable invalidation key for content-derived caches (e.g. a
    /// search index) that must not rebuild on view changes, unlike `generation`.
    pub fn content_generation(&self) -> u64 {
        self.content_generation
    }

    /// Bump `content_generation` (and `generation` with it, since content
    /// changes also move visible links). Display-only changes (fold/raw/group),
    /// appearance, scroll, and viewport call `bump_generation` directly so
    /// `content_generation` stays put.
    fn bump_content_generation(&mut self) {
        self.content_generation = self.content_generation.wrapping_add(1);
        self.bump_generation();
    }
    // Batching

    /// Begin a batch of insertions. While batching, `push()` defers turn
    /// indexing and extends existing layouts with cheap height estimates.
    /// Frames can still measure the visible viewport before `end_batch()`.
    pub fn begin_batch(&mut self) {
        self.batch_depth += 1;
    }

    /// End a batch. Runs the deferred `rebuild_turns()` and
    /// `invalidate_layout_cache()` once for all insertions.
    pub fn end_batch(&mut self) {
        self.batch_depth = self.batch_depth.saturating_sub(1);
        if self.batch_depth == 0 {
            self.rebuild_turns();
            self.invalidate_layout_cache();
        }
    }

    // Content Management

    /// Add an entry, assigning it a unique ID.
    ///
    /// Returns the assigned EntryId which can be used to access this entry later.
    pub fn push(&mut self, entry: ScrollbackEntry) -> EntryId {
        let id = EntryId::new(self.next_id);
        self.next_id += 1;

        let mut entry = entry;
        entry.id = id;

        self.apply_edit_default_display_mode(&mut entry);

        // Track if this entry is running
        if entry.is_running {
            self.running.insert(id);
        }

        if let Some(event_id) = entry.block.immutable_event_id() {
            self.immutable_event_entries.insert(event_id.to_owned(), id);
        }
        self.entries.insert(id, entry);
        if self.batch_depth == 0 {
            self.rebuild_turns();
        }
        // Keep already measured history across replay frames. During a batch,
        // append only an estimate; viewport settling handles exact measurement.
        let new_idx = self.entries.len() - 1;
        if !self.extend_layout_cache_with_new_entry(new_idx) {
            self.gaps_may_be_dirty = true;
            if self.in_batch() {
                // A missing cache will rebuild on the next frame. Avoid
                // collecting every old entry into dirty_heights per insertion.
                self.layout_cache = None;
            } else {
                self.invalidate_layout_cache();
            }
        } else if self.appearance.scrollback.display.group_max_visible > 0
            || crate::appearance::cache::load_group_tool_verbs()
        {
            // A collapsed tool can extend a truncated or folded group. Mark
            // heights as well so prepare_layout takes its structural path.
            if let Some((_, new_e)) = self.entries.get_index(new_idx)
                && new_e.block.is_groupable()
                && (new_e.display_mode == DisplayMode::Collapsed
                    || new_e.block.is_tool_call()
                    || new_e.block.is_thinking()
                    || new_e.block.is_subagent())
            {
                self.gaps_may_be_dirty = true;
                self.dirty_heights.insert(id);
            }
        }
        self.bump_content_generation();
        id
    }

    /// Add a block (convenience wrapper).
    ///
    /// Returns the assigned EntryId.
    pub fn push_block(&mut self, block: RenderBlock) -> EntryId {
        self.push_block_if_absent(block).entry_id
    }

    /// Append one immutable domain event and report whether this call created
    /// the row. Callers that attach presentation state must never guess from
    /// "the last entry": replay dedup may have returned an older matching row.
    pub(crate) fn push_block_if_absent(&mut self, block: RenderBlock) -> PushBlockOutcome {
        if let Some(event_id) = block.immutable_event_id()
            && let Some(entry_id) = self.immutable_event_entries.get(event_id)
        {
            return PushBlockOutcome {
                entry_id: *entry_id,
                inserted: false,
            };
        }
        PushBlockOutcome {
            entry_id: self.push(ScrollbackEntry::new(block)),
            inserted: true,
        }
    }

    /// Append a permission audit event to the primary turn's current audit
    /// group. Intervening UI entries do not end the group: the group is one
    /// stable aggregate entity whose member list remains mutable until a real
    /// primary turn completion seals it.
    pub fn push_subagent_permission(
        &mut self,
        event: super::blocks::SubagentPermissionEvent,
    ) -> EntryId {
        if let Some(id) = self.active_permission_group
            && let Some(entry) = self.entries.get_mut(&id)
            && let RenderBlock::SubagentPermission(group) = &mut entry.block
            && group.epoch() == self.permission_epoch
        {
            assert!(group.push(event, self.permission_epoch));
            entry.invalidate_cache();
            self.mark_structurally_dirty(id);
            self.bump_content_generation();
            return id;
        }

        let entry = ScrollbackEntry::running(RenderBlock::subagent_permission(
            super::blocks::SubagentPermissionBlock::new_in_epoch(event, self.permission_epoch),
        ));
        let id = self.push(entry);
        self.active_permission_group = Some(id);
        id
    }

    /// Close the current permission audit group after the primary agent's
    /// turn has genuinely completed. Starting a turn alone does not close it:
    /// permission events that arrive while that turn is in flight still belong
    /// to the prior audit period until the terminal signal wins.
    pub fn seal_subagent_permission_group(&mut self) {
        if let Some(id) = self.active_permission_group.take() {
            self.finish_running(id);
        }
        self.permission_epoch = self.permission_epoch.saturating_add(1);
    }

    fn merge_permission_groups_from_tail(
        &mut self,
        tail_groups: Vec<(EntryId, u64)>,
        tail_epoch: u64,
        tail_active: Option<EntryId>,
    ) {
        let original_epoch = self.permission_epoch;
        let original_active = self.active_permission_group;

        if let Some(current_id) = original_active {
            for (tail_id, _epoch) in tail_groups
                .iter()
                .copied()
                .filter(|(_, epoch)| *epoch == original_epoch)
            {
                let Some(tail_entry) = self.entries.shift_remove(&tail_id) else {
                    continue;
                };
                let RenderBlock::SubagentPermission(tail_block) = tail_entry.block else {
                    continue;
                };
                if let Some(current) = self.entries.get_mut(&current_id)
                    && let RenderBlock::SubagentPermission(current_block) = &mut current.block
                {
                    let tail_epoch = tail_block.epoch();
                    assert!(current_block.extend(tail_block.take_members(), tail_epoch));
                    current.invalidate_cache();
                    self.running.remove(&tail_id);
                    self.dirty_heights.remove(&tail_id);
                    self.mark_structurally_dirty(current_id);
                }
            }
        }

        if tail_epoch > original_epoch {
            if let Some(id) = original_active {
                self.finish_running(id);
            }
            self.active_permission_group = None;
        }
        self.permission_epoch = self.permission_epoch.max(tail_epoch);

        if let Some(tail_active) = tail_active
            && let Some(RenderBlock::SubagentPermission(group)) =
                self.entries.get(&tail_active).map(|entry| &entry.block)
            && group.epoch() == self.permission_epoch
        {
            self.active_permission_group = Some(tail_active);
        } else if tail_epoch == original_epoch && original_active.is_none() {
            self.active_permission_group = tail_groups.iter().find_map(|(id, epoch)| {
                (*epoch == self.permission_epoch && self.entries.contains_key(id)).then_some(*id)
            });
        }
    }

    /// Add a finalized block positioned immediately **before** the entry `anchor`,
    /// instead of at the end. Falls back to [`Self::push_block`] when `anchor` is
    /// no longer present.
    ///
    /// # Precondition
    ///
    /// **`anchor` must not already be committed.** A terminal's native
    /// scrollback is append-only, so inserting above a block already printed
    /// there would emit the new block below content that logically follows it.
    pub fn insert_block_before(&mut self, anchor: EntryId, block: RenderBlock) -> EntryId {
        let Some(index) = self.entries.get_index_of(&anchor) else {
            return self.push_block(block);
        };
        debug_assert!(
            !self.minimal_commit.is_committed(anchor),
            "insert_block_before: anchor {anchor:?} is already committed — the inserted \
             block would print out of order in native scrollback"
        );

        let id = EntryId::new(self.next_id);
        self.next_id += 1;
        let mut entry = ScrollbackEntry::new(block);
        entry.id = id;
        self.apply_edit_default_display_mode(&mut entry);
        if entry.is_running {
            self.running.insert(id);
        }
        if let Some(event_id) = entry.block.immutable_event_id() {
            self.immutable_event_entries.insert(event_id.to_owned(), id);
        }
        self.entries.shift_insert(index, id, entry);

        if let Some(selected) = self.selected.as_mut()
            && *selected >= index
        {
            *selected += 1;
        }
        self.minimal_commit.clamp_cursor(index);

        if self.batch_depth == 0 {
            self.rebuild_turns();
        }
        self.gaps_may_be_dirty = true;
        self.invalidate_layout_cache();
        self.bump_content_generation();
        id
    }

    /// Fresh Edit entries at the block's Collapsed default adopt the
    /// state-owned materialize policy. An explicit non-Collapsed mode
    /// survives; an explicit Collapsed is indistinguishable from the
    /// default and may be upgraded by the effective expanded default.
    fn apply_edit_default_display_mode(&self, entry: &mut ScrollbackEntry) {
        if let RenderBlock::ToolCall(ToolCallBlock::Edit(edit)) = &entry.block
            && entry.display_mode == DisplayMode::Collapsed
        {
            entry.display_mode = edit_default_display_mode(
                self.appearance.scrollback.blocks.edit.expanded_by_default,
                edit,
            );
        }
    }

    /// Remove an entry by EntryId. No-op if the id is not present.
    ///
    /// Used by the cancel-with-restore flow to undo the user prompt block
    /// that was pushed at turn start. Returns `true` if an entry was removed.
    pub fn remove_entry(&mut self, id: EntryId) -> bool {
        // Capture the index before the removal shifts everything after it down.
        let removed_index = self.entries.get_index_of(&id);
        let Some(removed_entry) = self.entries.shift_remove(&id) else {
            return false;
        };
        self.unindex_immutable_event(&removed_entry);
        self.running.remove(&id);
        self.dirty_heights.remove(&id);
        self.minimal_commit.remove_at(id, removed_index);
        self.expanded_groups.remove(&id);
        if self.active_permission_group == Some(id) {
            self.active_permission_group = None;
        }
        if let Some(sel) = self.selected
            && sel >= self.entries.len()
        {
            self.selected = self.entries.len().checked_sub(1);
        }
        // Clamping alone is not enough here — see the cursor's contract.
        self.minimal_commit.clamp_cursor(self.entries.len());
        self.rebuild_turns();
        self.gaps_may_be_dirty = true;
        self.invalidate_layout_cache();
        self.bump_content_generation();
        true
    }

    pub fn remove_from(&mut self, index: usize) -> Vec<ScrollbackEntry> {
        let mut removed = Vec::new();
        while self.entries.len() > index {
            if let Some((id, entry)) = self.entries.pop() {
                self.unindex_immutable_event(&entry);
                self.running.remove(&id);
                self.dirty_heights.remove(&id);
                self.minimal_commit.remove(id);
                self.expanded_groups.remove(&id);
                if self.active_permission_group == Some(id) {
                    self.active_permission_group = None;
                }
                removed.push(entry);
            }
        }
        removed.reverse();
        if let Some(sel) = self.selected
            && sel >= self.entries.len()
        {
            self.selected = self.entries.len().checked_sub(1);
        }
        // Clamp the minimal-mode commit cursor: `remove_from` (rewind / trailing
        // auth-error strip) pops the tail, which could otherwise leave the
        // cursor past the end and silently skip future commits.
        self.minimal_commit.clamp_cursor(self.entries.len());
        self.rebuild_turns();
        self.gaps_may_be_dirty = true;
        self.invalidate_layout_cache();
        self.bump_content_generation();
        removed
    }

    /// Find the EntryId of the last real tool call block in the scrollback.
    ///
    /// Skips `ToolCallBlock::Lifecycle` entries (e.g. `user_prompt_submit`)
    /// so that tool-associated hooks only attach to actual tool calls.
    pub fn last_tool_call_entry_id(&self) -> Option<EntryId> {
        self.entries.iter().rev().find_map(|(id, entry)| {
            if let RenderBlock::ToolCall(ref tcb) = entry.block {
                // Skip lifecycle event blocks (e.g. user_prompt_submit) — they
                // are not real tool calls and shouldn't receive tool hooks.
                if matches!(tcb, ToolCallBlock::Lifecycle(_))
                    || matches!(tcb, ToolCallBlock::Other(block) if block.coordination.is_some())
                {
                    return None;
                }
                Some(*id)
            } else {
                None
            }
        })
    }

    /// Attach hook data to a tool call entry.
    pub fn attach_hooks(
        &mut self,
        id: EntryId,
        phase: super::blocks::tool::HookPhase,
        hook_entries: Vec<super::blocks::tool::HookRunEntry>,
    ) {
        if let Some(entry) = self.entries.get_mut(&id) {
            let data = entry.hook_data.get_or_insert_with(Default::default);
            match phase {
                super::blocks::tool::HookPhase::Pre => data.pre_hooks.extend(hook_entries),
                super::blocks::tool::HookPhase::Post => data.post_hooks.extend(hook_entries),
            }
            entry.invalidate_cache();
            // Structural, not just a height change: hook chrome removes the
            // row from verb-group membership (`run_step`), so a folded run
            // must re-run its folds to surface the `[hooks: N/M]` row.
            self.mark_structurally_dirty(id);
        }
    }

    /// Push a standalone lifecycle hook block (`session_start`, replayed
    /// `stop`, …): a collapsed tool-like row with the event name as header
    /// and the runs as fold-out detail.
    pub fn push_lifecycle_hooks(
        &mut self,
        event_name: String,
        hook_entries: Vec<super::blocks::tool::HookRunEntry>,
    ) -> EntryId {
        use super::blocks::tool::{LifecycleEventBlock, ToolCallHookData};
        let block = LifecycleEventBlock::new(&event_name);
        let mut entry = super::entry::ScrollbackEntry::new(RenderBlock::ToolCall(
            ToolCallBlock::Lifecycle(block),
        ));
        entry.hook_data = Some(ToolCallHookData {
            pre_hooks: Vec::new(),
            post_hooks: Vec::new(),
            lifecycle: vec![(event_name, hook_entries)],
        });
        self.push(entry)
    }

    /// Accumulate unanchored snapshot facts in one collapsed, inspectable row.
    /// These facts have no reliable position in the ACP transcript; retaining
    /// their identities is preferable to pretending they just executed.
    pub fn append_hook_history(
        &mut self,
        entry_id: Option<EntryId>,
        label: String,
        runs: Vec<super::blocks::tool::HookRunEntry>,
        annotations: Vec<String>,
    ) -> EntryId {
        let id = entry_id
            .filter(|id| self.entries.contains_key(id))
            .unwrap_or_else(|| {
                self.push_block(RenderBlock::ToolCall(ToolCallBlock::Lifecycle(
                    super::blocks::tool::LifecycleEventBlock::new("Restored hooks"),
                )))
            });
        let entry = self.entries.get_mut(&id).expect("history entry exists");
        entry
            .hook_data
            .get_or_insert_with(Default::default)
            .lifecycle
            .push((label.clone(), runs));
        if let RenderBlock::ToolCall(ToolCallBlock::Lifecycle(block)) = &mut entry.block {
            block.annotations.extend(
                annotations
                    .into_iter()
                    .map(|message| format!("{label}: {message}")),
            );
        }
        entry.invalidate_cache();
        self.mark_structurally_dirty(id);
        id
    }

    /// The most recent turn-terminal marker ("Turn completed/cancelled/
    /// failed") that can accept a live `stop`/`stop_failure` batch arriving
    /// after the marker (viewer order). The walk skips blocks appended after
    /// the marker. A stamped batch needs the marker to carry the same prompt
    /// id. An unstamped batch is positional (tail only) and stops at ANY
    /// terminal-event marker — without a pid there is no proof it belongs
    /// further back. A same-name repeat (e.g. the session-end `stop`) is
    /// always refused.
    pub fn latest_turn_marker_accepting(
        &self,
        event_name: &str,
        batch_prompt_id: Option<&str>,
    ) -> Option<EntryId> {
        for (position_from_tail, (id, entry)) in self.entries.iter().rev().enumerate() {
            let RenderBlock::SessionEvent(b) = &entry.block else {
                continue;
            };
            if !b.event.is_turn_terminal() {
                continue;
            }
            if b.stop_hooks.iter().any(|(name, _)| name == event_name) {
                return None;
            }
            let accept = match (batch_prompt_id, b.prompt_id.as_deref()) {
                (Some(batch), Some(marker)) => batch == marker,
                (Some(_), None) => false,
                (None, _) => position_from_tail == 0,
            };
            return accept.then_some(*id);
        }
        None
    }

    /// Merge a stop/stop_failure hook batch into a turn-terminal marker
    /// entry and collapse it so the right-justified summary — not the
    /// fold-out detail — is the resting state. Returns `false` unless the
    /// entry is a turn-terminal session event the batch can be attributed to
    /// (see [`Self::latest_turn_marker_accepting`]); re-checked here so a
    /// stray caller can't attach hooks to the wrong entry.
    pub fn attach_stop_hooks_to_marker(
        &mut self,
        id: EntryId,
        event_name: String,
        hook_entries: Vec<super::blocks::tool::HookRunEntry>,
        batch_prompt_id: Option<&str>,
    ) -> bool {
        let Some(entry) = self.entries.get_mut(&id) else {
            return false;
        };
        let RenderBlock::SessionEvent(ref mut block) = entry.block else {
            return false;
        };
        if !block.event.is_turn_terminal() {
            return false;
        }
        let attributable = match (batch_prompt_id, block.prompt_id.as_deref()) {
            (Some(batch), Some(marker)) => batch == marker,
            (Some(_), None) => false,
            (None, _) => true,
        };
        if !attributable {
            return false;
        }
        block.stop_hooks.push((event_name, hook_entries));
        if !entry.display_mode_pinned {
            entry.display_mode = DisplayMode::Collapsed;
        }
        entry.invalidate_cache();
        self.mark_structurally_dirty(id);
        true
    }

    /// Push a text chunk to an agent message entry.
    ///
    /// This is the preferred way to append streaming content because it:
    /// 1. Appends the chunk to the agent message
    /// 2. Invalidates the entry's render cache
    /// 3. Marks the entry's height as dirty for incremental layout updates
    ///
    /// Returns true if the chunk was successfully appended, false if the entry
    /// doesn't exist or isn't an agent message.
    ///
    /// # Example
    /// ```ignore
    /// let id = state.push_block(RenderBlock::agent_message(""));
    /// state.set_last_running(true);
    ///
    /// // In streaming loop:
    /// state.push_chunk_to_agent(id, "Hello ");
    /// state.push_chunk_to_agent(id, "world!");
    /// ```
    pub fn push_chunk_to_agent(&mut self, id: EntryId, chunk: &str) -> bool {
        if let Some(entry) = self.entries.get_mut(&id)
            && let RenderBlock::AgentMessage(ref mut msg) = entry.block
        {
            msg.push_chunk(chunk);
            entry.invalidate_cache();
            self.dirty_heights.insert(id);
            self.bump_content_generation();
            return true;
        }
        false
    }

    /// Push a chunk to an agent message entry without rendering markdown yet.
    pub fn push_chunk_to_agent_deferred(&mut self, id: EntryId, chunk: &str) -> bool {
        if let Some(entry) = self.entries.get_mut(&id)
            && let RenderBlock::AgentMessage(ref mut msg) = entry.block
        {
            msg.push_chunk_deferred(chunk);
            entry.invalidate_cache();
            self.dirty_heights.insert(id);
            self.bump_content_generation();
            return true;
        }
        false
    }

    /// Push streaming output to an execute block entry.
    ///
    /// `output` is the full accumulated output bytes (not a delta).
    /// We replace the block's output entirely on each call (the shell sends
    /// the full buffer each tick, not incremental deltas).
    ///
    /// Returns true if successful, false if the entry doesn't exist or isn't an execute block.
    pub fn set_execute_output(&mut self, id: EntryId, output: &str) -> bool {
        if let Some(entry) = self.entries.get_mut(&id)
            && let RenderBlock::ToolCall(ToolCallBlock::Execute(ref mut exec)) = entry.block
        {
            // Replace output entirely — shell sends full accumulated buffer each tick.
            // The shell now sends clean output (no ANSI codes) when the client sets
            // grow/bashOutputNoColor: true, so no stripping is needed.
            exec.output = Some(output.to_string());
            entry.invalidate_cache();
            self.dirty_heights.insert(id);
            self.bump_content_generation();
            return true;
        }
        false
    }

    /// Push a text chunk to a thinking block entry.
    ///
    /// Similar to `push_chunk_to_agent()`, this handles all necessary cache
    /// invalidation for streaming thinking content.
    ///
    /// Returns true if successful, false if the entry doesn't exist or isn't a thinking block.
    pub fn push_chunk_to_thinking(&mut self, id: EntryId, chunk: &str) -> bool {
        if let Some(entry) = self.entries.get_mut(&id)
            && let RenderBlock::Thinking(ref mut block) = entry.block
        {
            block.push_chunk(chunk);
            entry.invalidate_cache();
            self.dirty_heights.insert(id);
            self.bump_content_generation();
            return true;
        }
        false
    }

    /// Push a chunk to a thinking entry without rendering markdown yet.
    pub fn push_chunk_to_thinking_deferred(&mut self, id: EntryId, chunk: &str) -> bool {
        if let Some(entry) = self.entries.get_mut(&id)
            && let RenderBlock::Thinking(ref mut block) = entry.block
        {
            block.push_chunk_deferred(chunk);
            entry.invalidate_cache();
            self.dirty_heights.insert(id);
            self.bump_content_generation();
            return true;
        }
        false
    }

    /// Append incremental output delta to an execute tool call entry.
    ///
    /// Used when the shell sends incremental `output_delta` instead of full buffers.
    /// Delegates to `push_chunk_to_execute` which handles cache invalidation.
    ///
    /// Returns true if successful, false if the entry doesn't exist or isn't an execute block.
    pub fn append_execute_output(&mut self, id: EntryId, delta: &str) -> bool {
        self.push_chunk_to_execute(id, delta)
    }

    /// Push an output chunk to an execute tool call entry.
    ///
    /// Similar to `push_chunk_to_agent()`, this handles all necessary cache
    /// invalidation for streaming command output.
    ///
    /// Returns true if successful, false if the entry doesn't exist or isn't an execute block.
    pub fn push_chunk_to_execute(&mut self, id: EntryId, chunk: &str) -> bool {
        if let Some(entry) = self.entries.get_mut(&id)
            && let RenderBlock::ToolCall(ToolCallBlock::Execute(ref mut block)) = entry.block
        {
            block.push_output(chunk);
            entry.invalidate_cache();
            // Always mark dirty - word wrap may change line count even for same-line appends.
            // HashSet dedup makes this cheap when called repeatedly.
            self.dirty_heights.insert(id);
            self.bump_content_generation();
            return true;
        }
        false
    }

    /// Mark an entry's height as dirty, requiring recomputation on next prepare_layout().
    ///
    /// Use this when you modify an entry's content directly (e.g., via get_by_id_mut())
    /// and the change might affect its rendered height.
    pub fn mark_height_dirty(&mut self, id: EntryId) {
        self.dirty_heights.insert(id);
        self.gaps_may_be_dirty = true;
        self.layout_cache = None;
        self.bump_content_generation();
    }

    /// Set (or clear) the inline-edit height override for an entry. Marks
    /// affected entries height-dirty; no-op when unchanged (called per frame).
    pub fn set_inline_edit_height(&mut self, override_h: Option<(EntryId, u16)>) {
        if self.inline_edit_height == override_h {
            return;
        }
        if let Some((old_id, _)) = self.inline_edit_height {
            self.mark_height_dirty(old_id);
        }
        if let Some((new_id, _)) = override_h {
            self.mark_height_dirty(new_id);
        }
        self.inline_edit_height = override_h;
    }

    /// Current inline-edit height override, if any.
    pub fn inline_edit_height(&self) -> Option<(EntryId, u16)> {
        self.inline_edit_height
    }

    /// Get number of entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Check if empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Clear all entries.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.immutable_event_entries.clear();
        self.running.clear();
        self.flashing.clear();
        self.dirty_heights.clear();
        self.minimal_commit.clear();
        self.expanded_groups.clear();
        self.active_permission_group = None;
        self.permission_epoch = self.permission_epoch.saturating_add(1);
        // Note: we don't reset next_id to avoid ID reuse
        self.selected = None;
        self.turns.clear();
        self.current_turn = None;
        self.scroll_offset = 0;
        self.follow_anchor = None;
        self.invalidate_layout_cache();
        self.bump_content_generation();
    }

    // ── Minimal-mode committed frontier ──────────────────────────────────
    //
    // These support `crate::minimal`'s commit pipeline (print finalized blocks
    // into native scrollback). The authoritative state is the `committed`
    // id-set; `commit_scan_cursor` is only a lower-bound hint to keep the
    // per-frame scan O(new). Reached from the minimal crate via
    // `minimal_api::{is_committed, mark_committed, commit_scan_cursor, …}`.

    /// Lowest entry index that may still be uncommitted (minimal-mode hint).
    pub(crate) fn commit_scan_cursor(&self) -> usize {
        self.minimal_commit.scan_cursor()
    }

    /// Start a new visible Minimal screen epoch after changing Agent views.
    /// Native history from older epochs remains in the terminal scrollback.
    pub(crate) fn reset_minimal_native_frontier(&mut self) {
        self.minimal_commit.clear();
    }

    /// Advance the commit scan cursor, clamped to the current entry count.
    pub(crate) fn set_commit_scan_cursor(&mut self, cursor: usize) {
        self.minimal_commit
            .set_scan_cursor(cursor, self.entries.len());
    }

    /// Whether the entry `id` was already emitted into native scrollback.
    pub(crate) fn is_committed(&self, id: EntryId) -> bool {
        self.minimal_commit.is_committed(id)
    }

    /// Mark the entry at `index` as committed to native scrollback.
    /// No-op if the index is out of range.
    pub(crate) fn mark_committed(&mut self, index: usize) {
        if let Some((&id, _)) = self.entries.get_index(index) {
            self.minimal_commit.mark_committed(id);
        }
    }

    /// Reconcile a successful full reconnect replay with Minimal's native
    /// terminal history.
    ///
    /// Native commits are an ordered, contiguous prefix. A full replay assigns
    /// fresh [`EntryId`]s, but rewind or a concurrent client may have replaced
    /// part of the old history with a different branch. Inherit the frontier
    /// only across the longest semantically identical prefix; comparing counts
    /// would incorrectly mark the replacement branch as already printed.
    /// Entries after the first mismatch remain eligible for the normal commit
    /// pass. Initial session resume is a different path and does not call this
    /// method.
    pub(crate) fn reconcile_minimal_native_frontier_from(&mut self, previous: &Self) {
        let old_entries = previous.entries.values().collect::<Vec<_>>();
        let new_entries = self.entries.values().collect::<Vec<_>>();
        // Parent receipts are retained independently of the model transcript.
        // A cache-free load can publish them after ACP replay. Match already
        // printed receipts by durable ID without treating that movement as a
        // changed conversation branch; other durable notices keep prefix rules.
        let committed_receipts = old_entries
            .iter()
            .filter_map(|entry| {
                let id = entry.block.immutable_event_id()?;
                (id.starts_with("parent-message:")
                    && previous.minimal_commit.is_committed(entry.id)
                    && self.immutable_event_entries.contains_key(id))
                .then_some(id)
            })
            .collect::<std::collections::HashSet<_>>();
        let mut old_index = 0;
        let mut committed_prefix = 0;
        while committed_prefix < new_entries.len() {
            let new = new_entries[committed_prefix];
            if new
                .block
                .immutable_event_id()
                .is_some_and(|id| committed_receipts.contains(id))
            {
                committed_prefix += 1;
                continue;
            }
            let Some(old) = old_entries.get(old_index) else {
                break;
            };
            if !previous.minimal_commit.is_committed(old.id) {
                break;
            }
            if old
                .block
                .immutable_event_id()
                .is_some_and(|id| committed_receipts.contains(id))
            {
                old_index += 1;
                continue;
            }
            if old.block.replay_equivalent(&new.block) {
                old_index += 1;
                committed_prefix += 1;
                continue;
            }
            // Local/ad-hoc notices are intentionally absent from a full
            // session replay. They may already sit in native terminal history
            // between two durable transcript facts, so ignore them only on
            // the old side while aligning the rebuilt projection. Skipping a
            // durable or model-derived block would hide a real branch change.
            if matches!(
                &old.block,
                super::block::RenderBlock::Notice(notice) if notice.event_id.is_none()
            ) {
                old_index += 1;
                continue;
            }
            break;
        }
        self.minimal_commit
            .committed
            .extend(self.entries.keys().take(committed_prefix).copied());
        self.minimal_commit.committed.extend(
            committed_receipts
                .iter()
                .filter_map(|id| self.immutable_event_entries.get(*id).copied()),
        );
        self.minimal_commit.failed_frontier = None;
        self.minimal_commit.commit_scan_cursor = committed_prefix;
    }

    fn unindex_immutable_event(&mut self, entry: &ScrollbackEntry) {
        let Some(event_id) = entry.block.immutable_event_id() else {
            return;
        };
        if self.immutable_event_entries.get(event_id) == Some(&entry.id) {
            self.immutable_event_entries.remove(event_id);
        }
    }

    fn rebuild_immutable_event_index(&mut self) {
        self.immutable_event_entries.clear();
        for (id, entry) in &self.entries {
            if let Some(event_id) = entry.block.immutable_event_id() {
                self.immutable_event_entries
                    .entry(event_id.to_owned())
                    .or_insert(*id);
            }
        }
    }

    /// Entry whose native-terminal write failed during the current frame.
    pub(crate) fn minimal_failed_frontier(&self) -> Option<EntryId> {
        self.minimal_commit.failed_frontier()
    }

    /// Set or clear the current-frame native-terminal write failure.
    pub(crate) fn set_minimal_failed_frontier(&mut self, id: Option<EntryId>) {
        self.minimal_commit.set_failed_frontier(id);
    }

    /// Record that the entry `id` was committed to native scrollback in a folded
    /// display mode (collapsed reasoning / truncated tool output), so `Ctrl+E` /
    /// `/expand` can later re-print it in full. Bounded:
    /// the oldest entry is dropped once the ring is full.
    pub(crate) fn record_committed_for_expand(&mut self, id: EntryId) {
        self.minimal_commit.record_for_expand(id);
    }

    /// Pop the most-recently committed folded entry whose entry still exists,
    /// for `Ctrl+E` / `/expand` to re-print fully. Returns `None` when nothing
    /// folded remains to expand. Stale IDs (entries removed by rewind / clear)
    /// are skipped.
    pub(crate) fn take_expandable_committed(&mut self) -> Option<EntryId> {
        self.minimal_commit.take_expandable(&self.entries)
    }

    /// Get entry by index.
    pub fn get(&self, index: usize) -> Option<&ScrollbackEntry> {
        self.entries.get_index(index).map(|(_, v)| v)
    }

    /// Get entry by index mutably.
    pub fn get_mut(&mut self, index: usize) -> Option<&mut ScrollbackEntry> {
        self.entries.get_index_mut(index).map(|(_, v)| v)
    }

    /// Get the last entry.
    pub fn last(&self) -> Option<&ScrollbackEntry> {
        self.entries.last().map(|(_, v)| v)
    }

    /// Get the last entry mutably.
    pub fn last_mut(&mut self) -> Option<&mut ScrollbackEntry> {
        self.entries.last_mut().map(|(_, v)| v)
    }

    /// Mark the last entry as running.
    ///
    /// When entering running state (`running = true`), also starts timing
    /// on tool call blocks via `ToolCallBlock::start_timing()`. This is
    /// the single point where block timing begins — constructors default
    /// to `started_at = None`.
    pub fn set_last_running(&mut self, running: bool) {
        if let Some(id) = self.entries.last().map(|(_, entry)| entry.id) {
            self.set_entry_running(id, running);
        }
    }

    pub fn set_entry_running(&mut self, id: EntryId, running: bool) {
        self.set_entry_running_with_clock(id, running, true);
    }

    /// Historical activity is an unresolved recorded state, not a timer
    /// starting when the transcript happens to be viewed.
    pub(crate) fn set_entry_running_with_clock(&mut self, id: EntryId, running: bool, clock: bool) {
        let Some(entry) = self.entries.get_mut(&id) else {
            return;
        };
        let was_running = entry.is_running;
        entry.is_running = running;
        entry.invalidate_cache();
        if running && !was_running {
            if clock && let RenderBlock::ToolCall(ref mut tc) = entry.block {
                tc.start_timing();
            }
            self.running.insert(entry.id);
        } else if !running && was_running {
            self.running.remove(&entry.id);
        }
        if running != was_running {
            self.mark_structurally_dirty(id);
        }
    }

    /// Get entry by ID. O(1) average via IndexMap.
    ///
    /// Returns None if the entry doesn't exist (was removed or ID is invalid).
    pub fn get_by_id(&self, id: EntryId) -> Option<&ScrollbackEntry> {
        self.entries.get(&id)
    }

    /// Get entry by ID mutably. O(1) average via IndexMap.
    ///
    /// Returns None if the entry doesn't exist (was removed or ID is invalid).
    pub fn get_by_id_mut(&mut self, id: EntryId) -> Option<&mut ScrollbackEntry> {
        self.entries.get_mut(&id)
    }

    /// Replace `entry_id`'s tool-call block in place — the single owner of
    /// the display-mode policy for lifecycle swaps (tracker refinement and
    /// completion):
    ///
    /// - Edit-to-Edit swaps keep the entry's current mode, so a manual
    ///   expand of the one-liner survives later refinements and completion.
    ///   Exception: when the swap first turns the summary untrusted (a later
    ///   Diff revealed a multi-file call), the entry escalates to Expanded —
    ///   the one-liner it was collapsed to no longer tells the truth. The
    ///   escalation fires only on that rising edge, so a user's collapse of
    ///   an already-untrusted block sticks.
    /// - Pinned (user-folded) entries keep their mode under
    ///   `respect_manual_folds`.
    /// - Any other swap (e.g. the eager `Other` placeholder refining into
    ///   its real kind) resets to the new block's default, with Edits routed
    ///   through the same materialize policy as `push`.
    ///
    /// Stamps `started_at` on the new block, invalidates the entry's render
    /// cache, and marks the entry structurally dirty when its verb-group
    /// kind changed. Returns false when the entry no longer exists.
    pub(crate) fn replace_tool_block(
        &mut self,
        entry_id: EntryId,
        mut block: RenderBlock,
        started_at: Option<Instant>,
    ) -> bool {
        let respect_manual_folds = self.appearance.scrollback.scroll.respect_manual_folds;
        let expanded_by_default = self.appearance.scrollback.blocks.edit.expanded_by_default;
        let Some(entry) = self.entries.get_mut(&entry_id) else {
            return false;
        };
        if let RenderBlock::ToolCall(new_tc) = &mut block
            && let Some(t) = started_at
        {
            new_tc.set_started_at(t);
        }
        let kind_changed = verb_group::verb_group_kind_changed(&entry.block, &block);
        let (edit_to_edit, untrusted_rising, untrusted_falling) = match (&entry.block, &block) {
            (
                RenderBlock::ToolCall(ToolCallBlock::Edit(old)),
                RenderBlock::ToolCall(ToolCallBlock::Edit(new)),
            ) => (
                true,
                new.is_success() && new.summary_untrusted && !old.summary_untrusted,
                old.summary_untrusted && !new.summary_untrusted,
            ),
            _ => (false, false, false),
        };
        block.set_raw_mode(entry.raw);
        entry.block = block;
        let respect_manual_folds = respect_manual_folds
            || (crate::appearance::cache::load_group_tool_verbs()
                && !matches!(
                    verb_group::run_step(entry, true),
                    verb_group::RunStep::Break
                ));
        if edit_to_edit {
            // Keep the current mode: the entry was already an Edit, so any
            // change since materialization is a user gesture — except on the
            // untrusted rising edge (Expanded is truthful) or falling edge
            // (a pending placeholder without raw_input just settled with a
            // real file path, so re-apply the configured default). Pins win.
            if !(respect_manual_folds && entry.display_mode_pinned) {
                if untrusted_rising {
                    entry.display_mode = DisplayMode::Expanded;
                } else if untrusted_falling
                    && let RenderBlock::ToolCall(ToolCallBlock::Edit(edit)) = &entry.block
                {
                    entry.display_mode = edit_default_display_mode(expanded_by_default, edit);
                }
            }
        } else if respect_manual_folds && entry.display_mode_pinned {
            tracing::debug!(
                entry_id = entry_id.value(),
                would_be_mode = ?entry.block.default_display_mode(),
                "scrollback.finish.pin_suppressed_override"
            );
        } else {
            entry.display_mode = match &entry.block {
                RenderBlock::ToolCall(ToolCallBlock::Edit(edit)) => {
                    edit_default_display_mode(expanded_by_default, edit)
                }
                block => block.default_display_mode(),
            };
        }
        entry.invalidate_cache();
        if kind_changed {
            self.mark_structurally_dirty(entry_id);
        }
        true
    }

    /// Get the index of an entry by its ID. O(1) average via IndexMap.
    pub fn index_of_id(&self, id: EntryId) -> Option<usize> {
        self.entries.get_index_of(&id)
    }

    /// Capture a width-stable bookmark of the viewport-top content, to re-pin
    /// it after a resize/re-wrap (the `/jump` capture-and-restore). `None` when
    /// there's no layout to anchor to.
    pub(crate) fn capture_scroll_bookmark(&self) -> Option<ScrollAnchor> {
        self.capture_scroll_anchor()
    }

    /// Re-pin the viewport to a bookmark from [`Self::capture_scroll_bookmark`].
    pub(crate) fn restore_scroll_bookmark(&mut self, bookmark: ScrollAnchor) {
        self.restore_scroll_anchor(bookmark);
    }

    /// Mark an entry as finished (no longer running).
    ///
    /// If the entry has been running for less than `MIN_RUNNING_DURATION_MS`,
    /// the finish is deferred so the animated "running" state is visible.
    pub fn finish_running(&mut self, id: EntryId) {
        self.finish_running_with_time(id, None);
    }

    /// Finish foreground presentation left behind by the old turn tracker.
    ///
    /// Used when a transcript is restored/merged after a reconnect reload:
    /// entries left running by the pre-outage turn are unknown to the fresh
    /// tracker, so `finish_turn` alone would leave them animating forever.
    /// Passive inquiries have their own lifecycle and authoritative reload
    /// projection; foreground completion cannot end their timing or animation.
    pub(crate) fn finish_all_running(&mut self) {
        let ids: Vec<EntryId> = self.running.iter().copied().filter(|id| {
            !matches!(self.entries.get(id).map(|entry| &entry.block),
                Some(RenderBlock::ToolCall(ToolCallBlock::Other(block))) if block.coordination.is_some())
        }).collect();
        for id in ids {
            self.finish_running(id);
        }
    }

    /// Mark an entry as no longer running, with optional thinking time.
    ///
    /// For thinking blocks, the thinking_time_ms will be displayed in collapsed mode.
    pub fn finish_running_with_time(&mut self, id: EntryId, thinking_time_ms: Option<i64>) {
        self.running.remove(&id);
        // Track the finish-flash window so `tick()` checks O(flashing)
        // entries instead of scanning the whole scrollback per tick.
        if self.entries.contains_key(&id) && !self.flashing.contains(&id) {
            self.flashing.push(id);
        }
        let thinking_mode = self.thinking_display_mode;
        let respect_manual_folds = self.appearance.scrollback.scroll.respect_manual_folds;
        let group_activities = crate::appearance::cache::load_group_tool_verbs();
        if let Some(entry) = self.get_by_id_mut(id) {
            entry.is_running = false;
            entry.finished_at = Some(Instant::now());
            // Finish streaming renderers (final safety re-render)
            match &mut entry.block {
                RenderBlock::AgentMessage(msg) => msg.finish(),
                RenderBlock::Thinking(thinking) => {
                    // finish() freezes the local started_at timer into
                    // elapsed_time_ms. Only use server time as a fallback
                    // when no local timer exists (e.g., during replay).
                    thinking.finish();
                    if thinking.elapsed_time_ms().is_none()
                        && let Some(time_ms) = thinking_time_ms
                    {
                        thinking.set_elapsed_time_ms(Some(time_ms));
                    }
                }
                RenderBlock::ToolCall(ToolCallBlock::Execute(b)) => b.finish(),
                RenderBlock::ToolCall(ToolCallBlock::Read(b)) => b.finish(),
                RenderBlock::ToolCall(ToolCallBlock::Edit(b)) => b.finish(),
                RenderBlock::ToolCall(ToolCallBlock::Search(b)) => b.finish(),
                RenderBlock::ToolCall(ToolCallBlock::ListDir(b)) => b.finish(),
                RenderBlock::ToolCall(ToolCallBlock::WebFetch(b)) => b.finish(),
                RenderBlock::ToolCall(ToolCallBlock::Other(b)) => b.finish(),
                _ => {}
            }
            // Let the block decide what display mode to adopt on finish.
            // For thinking blocks, use the sticky `thinking_display_mode`
            // so Ctrl+E is respected across the session — except an
            // already-Expanded thinking block keeps its mode. Entries the
            // user manually folded (pinned) keep their fold choice.
            let is_thinking = entry.block.is_thinking();
            if entry.display_mode_pinned
                && (respect_manual_folds
                    || (group_activities
                        && !matches!(
                            verb_group::run_step(entry, true),
                            verb_group::RunStep::Break
                        )))
            {
                // Truncated is the running form of a folded thought.
                if is_thinking && entry.display_mode == DisplayMode::Truncated {
                    entry.display_mode = entry.block.collapse_mode(false);
                }
                let would_be_mode = if is_thinking {
                    (entry.display_mode != DisplayMode::Expanded).then_some(thinking_mode)
                } else {
                    entry.block.finished_display_mode()
                };
                if let Some(would_be_mode) = would_be_mode {
                    tracing::debug!(
                        entry_id = id.value(),
                        ?would_be_mode,
                        "scrollback.finish.pin_suppressed_override"
                    );
                }
            } else if is_thinking {
                if entry.display_mode != DisplayMode::Expanded {
                    entry.display_mode = thinking_mode;
                }
            } else if let Some(mode) = entry.block.finished_display_mode() {
                // A Collapsed entry keeps its fold (no snap-open). Best
                // effort: the tracker's Completed refinement may reset the
                // mode to the block default before this runs; surviving a
                // reset is the fold-pin system's job (respect_manual_folds).
                if entry.display_mode != DisplayMode::Collapsed {
                    entry.display_mode = mode;
                }
            }
            entry.invalidate_cache();
        }
        // Mark height dirty since collapsed mode has different height.
        // display_mode may have changed, so gaps need recomputation.
        self.dirty_heights.insert(id);
        self.gaps_may_be_dirty = true;

        self.bump_content_generation();
    }

    /// Mark an entry as awaiting (or no longer awaiting) user input.
    ///
    /// Used by `AgentView` to flag tool-call entries that are blocked on a
    /// permission prompt or `ask_user_question`. The renderer swaps the wave
    /// "loading" animation for a pulsing-circle bullet on flagged entries.
    ///
    /// Returns `true` if the flag actually changed (caller may want to
    /// trigger a redraw). Returns `false` if the entry doesn't exist or
    /// already had the requested value.
    pub fn set_pending_user_input(&mut self, id: EntryId, pending: bool) -> bool {
        let Some(entry) = self.get_by_id_mut(id) else {
            return false;
        };
        if entry.is_pending_user_input == pending {
            return false;
        }
        entry.is_pending_user_input = pending;
        // No `invalidate_cache()` — the cached output is identical, only
        // the post-pass bullet styling differs frame to frame.
        // The flip changes visibility inside the existing activity span.
        // Re-project without changing membership or its expansion key.
        self.mark_structurally_dirty(id);
        true
    }

    /// Clear the pending-user-input flag from every entry.
    ///
    /// Called by `AgentView` before re-syncing flags from the current
    /// permission/question queues so stale marks don't linger.
    pub fn clear_all_pending_user_input(&mut self) {
        // Real transitions are structural (mirrors `set_pending_user_input`):
        // un-flagging returns a row to verb-group membership, and this clear
        // is the only false-ward path when a resolved permission simply stops
        // being re-marked by the next sync. Steady-state flags re-cycle
        // through clear+re-mark each frame while a prompt is open; that costs
        // one gap/fold pass per frame, the same order as this walk.
        let flagged: Vec<EntryId> = self
            .entries
            .iter()
            .filter_map(|(id, e)| e.is_pending_user_input.then_some(*id))
            .collect();
        for id in flagged {
            if let Some(entry) = self.entries.get_mut(&id) {
                entry.is_pending_user_input = false;
            }
            self.mark_structurally_dirty(id);
        }
    }

    /// Whether any entry is currently flagged as awaiting user input.
    ///
    /// Used by the animation driver: a flagged entry needs ticks even when
    /// nothing is `running` (the tool is paused on the user, not the model).
    pub fn has_pending_user_input(&self) -> bool {
        self.entries.values().any(|e| e.is_pending_user_input)
    }

    /// Invalidate all running entries for re-render.
    ///
    /// Call this periodically (e.g., every second) to update dynamic content
    /// like "[Running for Xs]" timers. This is O(running_count), not O(total).
    pub fn tick_running(&mut self) {
        let running_ids: Vec<EntryId> = self.running.iter().copied().collect();
        for id in running_ids {
            if let Some(entry) = self.get_by_id_mut(id) {
                entry.invalidate_cache();
            }
        }
    }

    /// Start a new streaming agent message.
    ///
    /// Creates an empty AgentMessageBlock in streaming mode and returns its EntryId.
    /// Use `get_by_id_mut()` to access the entry and push chunks.
    pub fn start_streaming_agent(&mut self) -> EntryId {
        let block = RenderBlock::agent_message_streaming();
        let entry = ScrollbackEntry::running(block);
        self.push(entry)
    }

    /// Get an entry by index (immutable).
    pub fn entry(&self, index: usize) -> Option<&ScrollbackEntry> {
        self.entries.get_index(index).map(|(_, v)| v)
    }

    /// Iterate over all entries mutably.
    pub fn entries_mut(&mut self) -> indexmap::map::ValuesMut<'_, EntryId, ScrollbackEntry> {
        self.entries.values_mut()
    }

    // Widget Helpers (used by ScrollbackPane widget)

    /// Prepare layout for rendering.
    ///
    /// Call this BEFORE rendering when the viewport might have changed.
    /// This is the ONE place where pre-render layout mutations happen:
    /// - Updates viewport dimensions
    /// - Recomputes layout cache if needed (heights, prompt descriptors)
    /// - Computes total_height from the cached virtual-Y prefix
    /// - Handles follow mode (auto-scroll to bottom)
    /// - Settles lazy viewport measurements (may further adjust heights/scroll)
    ///
    /// Returns true if the cache was rebuilt (Case 1/2) — not counting the lazy
    /// settle pass, which can also adjust heights/scroll. The sole caller ignores it.
    ///
    /// # Example
    /// ```ignore
    /// // In render loop:
    /// state.prepare_layout(area.width, area.height);
    /// pane.render_with_scratch(area, buf, &state, &mut scratch);
    /// ```
    pub fn prepare_layout(&mut self, width: u16, height: u16) -> bool {
        // Bump generation when viewport dimensions change — screen coordinates
        // of visible links shift, so the VisibleLinkMap must be rebuilt.
        if height != self.viewport_height || width != self.last_width {
            self.bump_generation();
        }

        // Update viewport height
        self.viewport_height = height;

        // Case 1: Cache missing or width changed - full rebuild
        if self.layout_cache.is_none() || width != self.last_width {
            // A width change re-wraps every entry, so the absolute wrapped-row
            // scroll_offset would point at different content after the rebuild
            // (the resize jump). While the old cache is still valid, anchor the
            // viewport-top content; restore it below. Bottom follow re-pins
            // itself, while follow-preserve resolves its retained content anchor
            // in follow_scroll_to_bottom after the rebuild.
            let scroll_anchor =
                if width != self.last_width && !self.follow_mode && self.scroll_offset > 0 {
                    self.capture_scroll_anchor()
                } else {
                    None
                };

            let width_changed = width != self.last_width;
            let resized = width_changed && self.last_width != 0;
            if width_changed {
                for entry in self.entries.values_mut() {
                    entry.invalidate_width_caches();
                }
                self.last_width = width;
            }
            // Full rebuild produces cheap height ESTIMATES for every entry.
            self.ensure_layout_cache(width);
            self.compute_total_height_from_cache();
            // The full rebuild refreshed gaps and group projection; subsequent
            // exact measurements can patch only their changed prefix suffixes.
            self.gaps_may_be_dirty = false;
            // Re-pin the anchored content to the viewport top now that virtual_y
            // is rebuilt at the new width (before settle clamps / re-pins to it).
            if let Some(anchor) = scroll_anchor {
                self.restore_scroll_anchor(anchor);
            }
            self.fixup_hidden_selection();
            self.handle_follow_mode();
            // Upgrade the on-screen entries to EXACT heights (O(viewport), not
            // O(history)) and re-pin the viewport to the measured content.
            self.settle_visible_measurements(width);
            // Pre-measure a few pages above the bottom so the first scroll-up is
            // glitch-free (no-op unless bottom-pinned).
            //
            // Warming three off-screen pages on every event of a drag, only
            // to throw the work away at the next width, profiled as the single
            // largest cost of a resize — hence the deferral.
            if resized {
                self.warm_above = DeferredWarmAbove::Deferred;
            } else {
                self.warm_above = DeferredWarmAbove::Idle;
                self.warm_measure_pages_above(width);
            }
            self.dirty_heights.clear();
            self.gaps_may_be_dirty = false;
            return true;
        }

        // Case 2: Some entries have dirty heights - incremental update
        if !self.dirty_heights.is_empty() {
            if self.in_batch() {
                // Batch appends may have extended the cache since the last
                // frame. Include their estimates before applying height deltas.
                self.compute_total_height_from_cache();
            }
            let changes = self.update_dirty_entry_heights(width);
            self.dirty_heights.clear();

            if !changes.is_empty() {
                if self.gaps_may_be_dirty {
                    // Structural change (fold/expand/add/remove): full rebuild
                    self.rebuild_virtual_y_from_heights();
                    self.gaps_may_be_dirty = false;
                    self.compute_total_height_from_cache();
                    self.fixup_hidden_selection();
                } else {
                    // Fast path (streaming): only heights changed, gaps are stable.
                    // Patch virtual_y from the earliest dirty entry and derive
                    // the current view's total from its prefix endpoints.
                    self.patch_virtual_y_for_dirty(&changes);
                    self.compute_total_height_from_cache();
                }
            } else if self.gaps_may_be_dirty {
                // Heights didn't change, but structural state is dirty (e.g.,
                // a new entry was pushed that extends a group needing truncation).
                // Must rebuild to apply group truncation even though heights are stable.
                self.rebuild_virtual_y_from_heights();
                self.gaps_may_be_dirty = false;
                self.compute_total_height_from_cache();
                self.fixup_hidden_selection();
            } else {
                // No heights changed, but visible range may have shifted
                self.compute_total_height_from_cache();
            }

            self.handle_follow_mode();
            // A scroll/content change may have brought estimated entries into
            // view (e.g. streaming while scrolled up); measure them exactly.
            self.settle_visible_measurements(width);
            self.run_pending_warm_above(width);
            return !changes.is_empty();
        }

        // Case 3: The visible range can change between renders (view mode switch,
        // turn navigation), so re-derive its total from the cached prefix.
        self.compute_total_height_from_cache();
        // Handle follow mode even when nothing changed structurally.
        // Needed after fold_selected_impl clears dirty_heights — the fold leaves
        // the cache clean, but follow/preserve state may need to react to the new
        // total_height (e.g., consume preserve on overflow).
        if self.follow_mode {
            self.handle_follow_mode();
        }
        // Scroll-up (no dirty heights) reveals estimated off-screen entries —
        // this is the on-demand measurement path for plain scrolling.
        self.settle_visible_measurements(width);
        self.run_pending_warm_above(width);
        false
    }

    /// Mark the start of a frame that will draw this scrollback. Hosts must
    /// call this once per frame; it is the only signal of a frame boundary
    /// [`DeferredWarmAbove`] has.
    pub fn begin_frame(&mut self) {
        if self.warm_above == DeferredWarmAbove::Deferred {
            self.warm_above = DeferredWarmAbove::Armed;
        }
    }

    fn run_pending_warm_above(&mut self, width: u16) {
        if self.warm_above == DeferredWarmAbove::Armed {
            self.warm_above = DeferredWarmAbove::Idle;
            self.warm_measure_pages_above(width);
        }
    }

    /// Invalidate caches if width changed.
    pub fn invalidate_if_width_changed(&mut self, width: u16) {
        if width != self.last_width {
            for entry in self.entries.values_mut() {
                entry.invalidate_cache();
            }
            self.last_width = width;
            self.layout_cache = None;
            self.gaps_may_be_dirty = true;
            // Mark all heights as dirty
            self.dirty_heights = self.entries.keys().copied().collect();
        }
    }

    /// Get current scroll offset.
    pub fn scroll_offset(&self) -> usize {
        self.scroll_offset
    }

    pub fn capture_viewport_snapshot(&self) -> ViewportSnapshot {
        ViewportSnapshot {
            scroll_offset: self.scroll_offset,
            follow_mode: self.follow_mode,
            follow_preserve_scroll: self.follow_preserve_scroll,
            viewport_height: self.viewport_height,
            last_width: self.last_width,
            selected: self.selected,
            current_turn: self.current_turn,
            view_mode: self.view_mode,
            total_height: self.total_height,
        }
    }

    pub fn restore_viewport_snapshot(&mut self, snap: ViewportSnapshot) {
        self.scroll_offset = snap.scroll_offset;
        self.follow_mode = snap.follow_mode;
        self.follow_preserve_scroll = snap.follow_preserve_scroll;
        // A guest viewport may have armed a different transient pin. The
        // restored viewport establishes its own anchor after layout rebuild.
        self.follow_anchor = None;
        self.viewport_height = snap.viewport_height;
        self.last_width = snap.last_width;
        self.selected = snap.selected;
        self.current_turn = snap.current_turn;
        self.view_mode = snap.view_mode;
        self.invalidate_layout_cache();
    }

    /// Set viewport height.
    pub fn set_viewport_height(&mut self, height: u16) {
        self.viewport_height = height;
    }

    /// Set total content height.
    pub fn set_total_height(&mut self, height: usize) {
        self.total_height = height;
    }

    /// Set the scroll offset directly (e.g., from a scrollbar click).
    ///
    /// Clamps to `[0, max_offset]` and disables follow mode since the user
    /// is explicitly positioning the viewport.
    pub fn set_scroll_offset(&mut self, offset: usize) {
        let max_offset = self
            .total_height
            .saturating_sub(self.viewport_height as usize);
        self.scroll_offset = offset.min(max_offset);
        self.follow_mode = false;
        self.bump_generation();
    }

    /// Get mutable reference to an entry.
    pub fn entry_mut(&mut self, index: usize) -> Option<&mut ScrollbackEntry> {
        self.entries.get_index_mut(index).map(|(_, v)| v)
    }

    /// Whether group truncation replaces or hides this entry's content at the
    /// current layout (a "N more" header, or a hidden member at height 0) —
    /// i.e. the entry's own content is not what's on screen.
    pub fn entry_content_hidden_by_group(&self, idx: usize) -> bool {
        let Some(cache) = self.layout_cache.as_ref() else {
            return false;
        };
        let Some(info) = cache.entries.get(idx) else {
            return false;
        };
        (info.is_group_header() && !info.has_group_content()) || info.height == 0
    }

    /// Whether entry `idx` overlaps the current viewport (cached offsets + the
    /// current scroll). A visible entry is already exact (the prior settle covers
    /// the visible window), so callers can skip re-measuring it.
    fn entry_overlaps_viewport(&self, idx: usize) -> bool {
        if !self.visible_entry_range().contains(&idx) {
            return false;
        }
        let Some((top, bottom)) = self.viewport_virtual_bounds() else {
            return false;
        };
        let Some(cache) = self.layout_cache.as_ref() else {
            return false;
        };
        let Some(&entry_top) = cache.virtual_y.get(idx) else {
            return false;
        };
        let Some(info) = cache.entries.get(idx) else {
            return false;
        };
        let entry_bottom = entry_top + info.height as usize;
        entry_top < bottom && entry_bottom > top
    }
}

/// Display mode a freshly materialized Edit block adopts (fresh `push`, or a
/// kind upgrade in `replace_tool_block`): failed edits collapse; summaries
/// the one-liner can't truthfully compress expand; otherwise the resolved
/// appearance default decides.
fn edit_default_display_mode(expanded_by_default: bool, edit: &EditToolCallBlock) -> DisplayMode {
    if edit.is_success() && (edit.summary_untrusted || expanded_by_default) {
        DisplayMode::Expanded
    } else {
        DisplayMode::Collapsed
    }
}

#[cfg(test)]
pub(super) mod test_util {
    use super::*;
    use ratatui::style::Color;

    pub(super) fn stub_block(text: &str) -> RenderBlock {
        RenderBlock::stub(text, Color::Blue)
    }

    pub(super) fn user_block(text: &str) -> RenderBlock {
        RenderBlock::user_prompt(text)
    }

    pub(super) fn tool_block(summary: &str) -> RenderBlock {
        RenderBlock::tool_call("Execute", summary, true)
    }

    pub(super) fn agent_block(text: &str) -> RenderBlock {
        RenderBlock::agent_message(text)
    }

    pub(super) fn tall_agent_block() -> RenderBlock {
        let text = (1..=10)
            .map(|i| format!("paragraph {i}"))
            .collect::<Vec<_>>()
            .join("\n\n");
        RenderBlock::agent_message(text)
    }

    /// Helper: create a collapsed groupable stub block.
    pub(super) fn collapsed_groupable(text: &str) -> ScrollbackEntry {
        ScrollbackEntry::new(RenderBlock::stub(text, Color::Blue))
            .with_display_mode(DisplayMode::Collapsed)
    }

    /// Helper: push N collapsed tool calls and return their IDs.
    pub(super) fn push_tool_calls(state: &mut ScrollbackState, n: usize) -> Vec<EntryId> {
        (0..n)
            .map(|i| state.push_block(RenderBlock::tool_call(format!("Tool{i}"), "info", true)))
            .collect()
    }

    /// Helper: get the group_header_count for entry at index `idx`.
    pub(super) fn header_count_at(state: &mut ScrollbackState, idx: usize) -> u16 {
        state.prepare_layout(80, 40);
        state
            .layout_cache
            .as_ref()
            .and_then(|c| c.entries.get(idx))
            .map(|e| e.group_header_count)
            .unwrap_or(0)
    }

    /// Helper: get cached height for entry at index `idx`.
    pub(super) fn cached_height_at(state: &ScrollbackState, idx: usize) -> u16 {
        state
            .layout_cache
            .as_ref()
            .and_then(|c| c.entries.get(idx))
            .map(|e| e.height)
            .unwrap_or(u16::MAX)
    }

    pub(super) struct ScrollTestHarness {
        pub(super) state: ScrollbackState,
        pub(super) width: u16,
        pub(super) height: u16,
    }

    impl ScrollTestHarness {
        pub(super) fn new(width: u16, height: u16) -> Self {
            let mut state = ScrollbackState::new();
            let mut appearance = crate::appearance::AppearanceConfig::default();
            appearance.scrollback.blocks.prompt.vpad = false;
            state.set_appearance(appearance);
            Self {
                state,
                width,
                height,
            }
        }

        pub(super) fn frame(&mut self) {
            self.state.prepare_layout(self.width, self.height);
        }

        pub(super) fn push_prompt(&mut self, text: &str) -> EntryId {
            let id = self.state.push_block(RenderBlock::user_prompt(text));
            self.frame();
            id
        }

        pub(super) fn push_thinking(&mut self, initial_text: &str) -> EntryId {
            let id = self.state.push_block(RenderBlock::thinking(initial_text));
            if let Some(entry) = self.state.entries.get_mut(&id) {
                entry.is_running = true;
                entry.set_display_mode(DisplayMode::Truncated);
            }
            self.state.running.insert(id);
            self.frame();
            id
        }

        pub(super) fn push_tool(&mut self, text: &str) -> EntryId {
            let id = self.state.push(collapsed_groupable(text));
            self.frame();
            id
        }

        pub(super) fn push_agent(&mut self, text: &str) -> EntryId {
            let id = self.state.push_block(RenderBlock::agent_message(text));
            self.frame();
            id
        }

        pub(super) fn stream_thinking(&mut self, id: EntryId, chunk: &str) {
            self.state.push_chunk_to_thinking(id, chunk);
            self.frame();
        }

        pub(super) fn select(&mut self, idx: usize) {
            self.state.set_selected(Some(idx));
        }

        /// Send with page-flip on (default product behavior).
        pub(super) fn send_prompt(&mut self, text: &str) -> EntryId {
            let id = self.state.push_block(RenderBlock::user_prompt(text));
            let prompt_idx = self.state.len().saturating_sub(1);
            self.state.follow_new_turn(Some(prompt_idx), true);
            self.frame();
            id
        }

        pub(super) fn toggle_fold(&mut self) {
            self.state.toggle_fold_selected();
        }

        #[allow(dead_code)]
        pub(super) fn scroll_offset(&self) -> usize {
            self.state.scroll_offset
        }
        pub(super) fn max_offset(&self) -> usize {
            self.state
                .total_height
                .saturating_sub(self.state.viewport_height as usize)
        }
        pub(super) fn is_follow(&self) -> bool {
            self.state.follow_mode
        }
        pub(super) fn is_preserve(&self) -> bool {
            self.state.follow_preserve_scroll
        }

        pub(super) fn assert_entry_at_top(&self, idx: usize, msg: &str) {
            let cache = self
                .state
                .layout_cache
                .as_ref()
                .expect("cache must be valid");
            let range = self.state.visible_entry_range();
            let base_y = cache.virtual_y[range.start];
            let entry_y = cache.virtual_y[idx] - base_y;
            assert_eq!(
                entry_y, self.state.scroll_offset,
                "{msg}: entry {idx} at vy={entry_y} should be at scroll_offset={}",
                self.state.scroll_offset
            );
        }

        pub(super) fn assert_at_bottom(&self, msg: &str) {
            let max = self.max_offset();
            assert_eq!(
                self.state.scroll_offset, max,
                "{msg}: scroll_offset={} should be at max_offset={max}",
                self.state.scroll_offset
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_util::*;
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn test_empty_state() {
        let state = ScrollbackState::new();
        assert!(state.is_empty());
        assert_eq!(state.len(), 0);
        assert_eq!(state.turn_count(), 0);
    }

    #[test]
    fn parent_message_minimal_reloads_preserve_native_commit_and_new_receipts() {
        use crate::scrollback::blocks::communication::{
            CommunicationBody, CommunicationSectionKind,
        };
        use crate::scrollback::blocks::tool::{OtherToolCallBlock, ToolCallBlock};
        let receipt = |id: &str| {
            let body = CommunicationBody::new()
                .with_section(CommunicationSectionKind::Message, format!("Message: {id}"));
            let block = OtherToolCallBlock::new("Message from parent", "Received")
                .with_communication_body(body)
                .with_immutable_event_id(format!("parent-message:{id}"));
            RenderBlock::ToolCall(ToolCallBlock::Other(block))
        };
        let mut original = ScrollbackState::new();
        let first = original.push_block(receipt("one"));
        original.mark_committed(0);
        let mut full = original.fresh_continuation();
        let replayed = full.push_block(receipt("one"));
        let missed = full.push_block(receipt("two"));
        full.reconcile_minimal_native_frontier_from(&original);
        assert!(full.is_committed(replayed));
        assert!(!full.is_committed(missed));

        let mut tail = original.fresh_continuation();
        tail.push_block(receipt("one"));
        let new_receipt = tail.push_block(receipt("two"));
        original.append_entries_from(tail);
        assert_eq!(original.len(), 2);
        assert!(original.is_committed(first));
        assert!(!original.is_committed(new_receipt));

        let mut before = ScrollbackState::new();
        before.push_block(RenderBlock::agent_message("before receipt"));
        before.push_block(receipt("moved"));
        before.push_block(RenderBlock::agent_message("after receipt"));
        for index in 0..before.len() {
            before.mark_committed(index);
        }
        let mut recovered = before.fresh_continuation();
        let first_message = recovered.push_block(RenderBlock::agent_message("before receipt"));
        let last_message = recovered.push_block(RenderBlock::agent_message("after receipt"));
        let restored_receipt = recovered.push_block(receipt("moved"));
        let new_receipt = recovered.push_block(receipt("new"));
        recovered.reconcile_minimal_native_frontier_from(&before);
        for entry in [first_message, last_message, restored_receipt] {
            assert!(
                recovered.is_committed(entry),
                "cache-free receipt projection must not reprint history"
            );
        }
        assert!(!recovered.is_committed(new_receipt));

        // A process can hold the earlier Notice projection while a full
        // reload rebuilds the same durable receipt using tool-row chrome.
        use crate::scrollback::blocks::{NoticeCategory, NoticeTone};
        let mut prior = ScrollbackState::new();
        let old = prior.push_block(RenderBlock::terminal_notice(
            "parent-message:converted",
            NoticeTone::Info,
            NoticeCategory::Coordination,
            "Message from parent",
            Some("body".into()),
        ));
        prior.mark_committed(0);
        let mut converted = ScrollbackState::new();
        let current = converted.push_block(receipt("converted"));
        converted.reconcile_minimal_native_frontier_from(&prior);
        assert!(prior.is_committed(old));
        assert!(converted.is_committed(current));
    }

    #[test]
    fn immutable_ui_events_deduplicate_by_event_id_only() {
        use crate::scrollback::blocks::{NoticeCategory, NoticeTone};

        let mut state = ScrollbackState::new();
        let first = state.push_block(RenderBlock::terminal_notice(
            "session-7",
            NoticeTone::Success,
            NoticeCategory::Control,
            "Agent switched",
            None,
        ));
        let duplicate = state.push_block(RenderBlock::terminal_notice(
            "session-7",
            NoticeTone::Success,
            NoticeCategory::Control,
            "Agent switched again",
            None,
        ));
        assert_eq!(duplicate, first);
        assert_eq!(state.len(), 1);

        state.push_block(RenderBlock::notice("same local text"));
        state.push_block(RenderBlock::notice("same local text"));
        assert_eq!(
            state.len(),
            3,
            "ad-hoc local notices have no durable identity"
        );
    }

    #[test]
    fn immutable_event_index_tracks_removal_clear_and_reinsert() {
        use crate::scrollback::blocks::{NoticeCategory, NoticeTone};

        let event = || {
            RenderBlock::terminal_notice(
                "control-7",
                NoticeTone::Success,
                NoticeCategory::Control,
                "Model switched",
                None,
            )
        };
        let mut state = ScrollbackState::new();
        let first = state.push_block(event());
        assert_eq!(state.immutable_event_entries.get("control-7"), Some(&first));

        assert!(state.remove_entry(first));
        assert!(!state.immutable_event_entries.contains_key("control-7"));
        let second = state.push_block(event());
        assert_ne!(second, first);
        assert_eq!(state.len(), 1);

        state.clear();
        assert!(state.immutable_event_entries.is_empty());
        state.push_block(event());
        assert_eq!(state.len(), 1);
    }

    #[test]
    fn minimal_replay_frontier_stops_at_a_divergent_branch() {
        use crate::scrollback::blocks::UserPromptBlock;

        fn prompt(id: &str, text: &str) -> RenderBlock {
            RenderBlock::UserPrompt(UserPromptBlock::new(text).with_message_id(id))
        }

        let mut previous = ScrollbackState::new();
        previous.push_block(prompt("p1", "first"));
        previous.push_block(RenderBlock::agent_message("old answer"));
        previous.push_block(prompt("p2", "old branch"));
        for index in 0..previous.len() {
            previous.mark_committed(index);
        }
        previous.set_commit_scan_cursor(previous.len());

        let mut replay = previous.fresh_continuation();
        let first = replay.push_block(prompt("p1", "first"));
        let answer = replay.push_block(RenderBlock::agent_message("old answer"));
        let replacement = replay.push_block(prompt("p3", "replacement branch"));
        replay.reconcile_minimal_native_frontier_from(&previous);

        assert!(replay.is_committed(first));
        assert!(replay.is_committed(answer));
        assert!(!replay.is_committed(replacement));
        assert_eq!(replay.commit_scan_cursor(), 2);
    }

    #[test]
    fn minimal_replay_frontier_skips_committed_local_notices() {
        let mut previous = ScrollbackState::new();
        previous.push_block(RenderBlock::agent_message("one"));
        previous.push_block(RenderBlock::notice("local command result"));
        previous.push_block(RenderBlock::agent_message("two"));
        for index in 0..previous.len() {
            previous.mark_committed(index);
        }
        previous.set_commit_scan_cursor(previous.len());

        let mut replay = previous.fresh_continuation();
        let one = replay.push_block(RenderBlock::agent_message("one"));
        let two = replay.push_block(RenderBlock::agent_message("two"));
        replay.reconcile_minimal_native_frontier_from(&previous);

        assert!(replay.is_committed(one));
        assert!(replay.is_committed(two));
        assert_eq!(replay.commit_scan_cursor(), 2);
    }

    #[test]
    fn minimal_replay_frontier_does_not_skip_durable_notices() {
        use crate::scrollback::blocks::{NoticeCategory, NoticeTone};

        let mut previous = ScrollbackState::new();
        previous.push_block(RenderBlock::agent_message("one"));
        previous.push_block(RenderBlock::terminal_notice(
            "control-1",
            NoticeTone::Success,
            NoticeCategory::Control,
            "applied",
            None,
        ));
        previous.push_block(RenderBlock::agent_message("two"));
        for index in 0..previous.len() {
            previous.mark_committed(index);
        }

        let mut replay = previous.fresh_continuation();
        let one = replay.push_block(RenderBlock::agent_message("one"));
        let two = replay.push_block(RenderBlock::agent_message("two"));
        replay.reconcile_minimal_native_frontier_from(&previous);

        assert!(replay.is_committed(one));
        assert!(!replay.is_committed(two));
        assert_eq!(replay.commit_scan_cursor(), 1);
    }

    #[test]
    fn minimal_replay_frontier_inherits_only_committed_common_prefix() {
        let mut previous = ScrollbackState::new();
        previous.push_block(RenderBlock::agent_message("one"));
        previous.push_block(RenderBlock::thinking("two"));
        previous.push_block(RenderBlock::agent_message("three"));
        previous.mark_committed(0);
        previous.mark_committed(1);
        previous.set_commit_scan_cursor(2);

        let mut replay = previous.fresh_continuation();
        let one = replay.push_block(RenderBlock::agent_message("one"));
        let two = replay.push_block(RenderBlock::thinking("two"));
        let three = replay.push_block(RenderBlock::agent_message("three"));
        replay.reconcile_minimal_native_frontier_from(&previous);

        assert!(replay.is_committed(one));
        assert!(replay.is_committed(two));
        assert!(!replay.is_committed(three));
        assert_eq!(replay.commit_scan_cursor(), 2);
    }

    /// State with an explicit pager.toml-shaped `expanded_by_default`
    /// override — flag-independent (the `Some` wins over the cache).
    fn edit_state(expanded_by_default: bool) -> ScrollbackState {
        let mut state = ScrollbackState::new();
        let mut appearance = AppearanceConfig::default();
        appearance.scrollback.blocks.edit.expanded_by_default = expanded_by_default;
        state.set_appearance(appearance);
        state
    }

    fn edit_block(block: EditToolCallBlock) -> RenderBlock {
        RenderBlock::ToolCall(ToolCallBlock::Edit(block))
    }

    fn permission_block(tool_call_id: &str) -> crate::scrollback::blocks::SubagentPermissionEvent {
        crate::scrollback::blocks::SubagentPermissionEvent {
            child_session_id: "child".into(),
            subagent_title: Some("Coder task".into()),
            subagent_type: Some("software-engineering/coder".into()),
            description: Some("task".into()),
            tool_call_id: tool_call_id.into(),
            tool_name: "run_terminal_command".into(),
            access_kind: "bash".into(),
            access_summary: Some("cargo test".into()),
            access_detail: None,
            outcome: crate::scrollback::blocks::SubagentPermissionOutcome::Approved,
            source: "main_agent".into(),
            reason: None,
            classifier_reason: None,
            latency_ms: Some(1),
        }
    }

    /// `push` owns the Edit materialize policy: the explicit
    /// `expanded_by_default` shape override, the untrusted-summary escape,
    /// error collapse, and survival of an explicitly set mode.
    #[test]
    fn push_applies_edit_materialize_policy() {
        let ok = || EditToolCallBlock::new("f.rs", vec![]);

        let mut state = edit_state(false);
        let id = state.push_block(edit_block(ok()));
        assert_eq!(
            state.get_by_id(id).unwrap().display_mode,
            DisplayMode::Collapsed
        );
        let id = state.push_block(edit_block(ok().with_untrusted_summary()));
        assert_eq!(
            state.get_by_id(id).unwrap().display_mode,
            DisplayMode::Expanded,
            "untrusted summaries expand even with an explicit collapse override"
        );

        let mut state = edit_state(true);
        let id = state.push_block(edit_block(ok()));
        assert_eq!(
            state.get_by_id(id).unwrap().display_mode,
            DisplayMode::Expanded
        );
        let id = state.push_block(edit_block(ok().with_error("boom")));
        assert_eq!(
            state.get_by_id(id).unwrap().display_mode,
            DisplayMode::Collapsed,
            "failed edits collapse regardless of the expanded override"
        );

        let mut state = edit_state(false);
        let id = state
            .push(ScrollbackEntry::new(edit_block(ok())).with_display_mode(DisplayMode::Expanded));
        assert_eq!(
            state.get_by_id(id).unwrap().display_mode,
            DisplayMode::Expanded,
            "an explicitly set mode survives push"
        );
    }

    /// `replace_tool_block` applies the materialize policy on a genuine kind
    /// transition and preserves the current mode on Edit-to-Edit swaps (a
    /// user's manual expand survives refinement/completion).
    #[test]
    fn replace_tool_block_edit_policy() {
        let mut state = edit_state(false);
        let id = state.push_block(RenderBlock::tool_call("Other", "pending", true));
        assert!(state.replace_tool_block(
            id,
            edit_block(EditToolCallBlock::new("f.rs", vec![])),
            None
        ));
        assert_eq!(
            state.get_by_id(id).unwrap().display_mode,
            DisplayMode::Collapsed,
            "kind transition adopts the policy default"
        );

        // User opens the one-liner; the Edit-to-Edit completion swap keeps it.
        state
            .get_by_id_mut(id)
            .unwrap()
            .set_display_mode(DisplayMode::Expanded);
        assert!(state.replace_tool_block(
            id,
            edit_block(EditToolCallBlock::new("f.rs", vec![])),
            None
        ));
        assert_eq!(
            state.get_by_id(id).unwrap().display_mode,
            DisplayMode::Expanded,
            "Edit-to-Edit swap must preserve the user's mode"
        );

        // Kind transition with the opt-in on lands Expanded.
        let mut state = edit_state(true);
        let id = state.push_block(RenderBlock::tool_call("Other", "pending", true));
        assert!(state.replace_tool_block(
            id,
            edit_block(EditToolCallBlock::new("f.rs", vec![])),
            None
        ));
        assert_eq!(
            state.get_by_id(id).unwrap().display_mode,
            DisplayMode::Expanded
        );

        assert!(
            !state.replace_tool_block(
                EntryId::new(9999),
                edit_block(EditToolCallBlock::new("f.rs", vec![])),
                None
            ),
            "missing entry reports false"
        );
    }

    /// The untrusted rising edge overrides the Edit-to-Edit preserve rule:
    /// once a later Diff reveals a multi-file call, the collapsed one-liner
    /// lies and the entry must open. Steady-state untrusted swaps keep a
    /// user's collapse.
    #[test]
    fn replace_tool_block_untrusted_rising_edge_expands() {
        let untrusted = || EditToolCallBlock::new("f.rs", vec![]).with_untrusted_summary();

        let mut state = edit_state(false);
        let id = state.push_block(edit_block(EditToolCallBlock::new("f.rs", vec![])));
        assert_eq!(
            state.get_by_id(id).unwrap().display_mode,
            DisplayMode::Collapsed
        );
        assert!(state.replace_tool_block(id, edit_block(untrusted()), None));
        assert_eq!(
            state.get_by_id(id).unwrap().display_mode,
            DisplayMode::Expanded,
            "trusted-to-untrusted swap must escalate to Expanded"
        );

        // User collapses the untrusted block; untrusted-to-untrusted is not a
        // rising edge, so the gesture sticks.
        state
            .get_by_id_mut(id)
            .unwrap()
            .set_display_mode(DisplayMode::Collapsed);
        assert!(state.replace_tool_block(id, edit_block(untrusted()), None));
        assert_eq!(
            state.get_by_id(id).unwrap().display_mode,
            DisplayMode::Collapsed,
            "untrusted-to-untrusted swap must preserve the user's collapse"
        );
    }

    /// The canonical materialization is collapsed; untrusted summaries still
    /// expand because their one-line summary cannot be trusted. An explicit
    /// appearance override can make successful edits start expanded.
    #[test]
    fn push_uses_canonical_edit_default_and_explicit_override() {
        let ok = || EditToolCallBlock::new("f.rs", vec![]);
        let mut state = ScrollbackState::new();
        let id = state.push_block(edit_block(ok()));
        assert_eq!(
            state.get_by_id(id).unwrap().display_mode,
            DisplayMode::Collapsed
        );
        let id = state.push_block(edit_block(ok().with_untrusted_summary()));
        assert_eq!(
            state.get_by_id(id).unwrap().display_mode,
            DisplayMode::Expanded
        );

        let mut state = edit_state(true);
        let id = state.push_block(edit_block(ok()));
        assert_eq!(
            state.get_by_id(id).unwrap().display_mode,
            DisplayMode::Expanded
        );
    }

    #[test]
    fn stop_hooks_attach_only_to_turn_terminal_markers() {
        use crate::scrollback::blocks::SessionEvent;
        use crate::scrollback::blocks::tool::{HookRunEntry, HookRunStatus};
        let entries = || {
            vec![HookRunEntry {
                name: "h".into(),
                status: HookRunStatus::Success {
                    elapsed: std::time::Duration::from_millis(1),
                },
                output: None,
            }]
        };

        let mut state = ScrollbackState::new();
        let marker = state.push_block(RenderBlock::session_event(SessionEvent::TurnCompleted {
            elapsed: Some(std::time::Duration::from_secs(2)),
            delivered_to: None,
        }));
        // An unstamped marker can't confirm a stamped batch — refused; an
        // unstamped batch keeps the tail-only heuristic.
        assert_eq!(
            state.latest_turn_marker_accepting("stop", Some("pid-a")),
            None
        );
        assert!(!state.attach_stop_hooks_to_marker(
            marker,
            "stop".into(),
            entries(),
            Some("pid-a")
        ));
        assert_eq!(
            state.latest_turn_marker_accepting("stop", None),
            Some(marker)
        );
        assert!(state.attach_stop_hooks_to_marker(marker, "stop".into(), entries(), None));

        // Same-name repeat is refused; a new event name is accepted.
        assert_eq!(state.latest_turn_marker_accepting("stop", None), None);
        assert_eq!(
            state.latest_turn_marker_accepting("stop_failure", None),
            Some(marker)
        );
    }

    #[test]
    fn stop_hooks_respect_marker_prompt_id() {
        use crate::scrollback::blocks::tool::{HookRunEntry, HookRunStatus};
        use crate::scrollback::blocks::{SessionEvent, SessionEventBlock};
        let entries = || {
            vec![HookRunEntry {
                name: "h".into(),
                status: HookRunStatus::Success {
                    elapsed: std::time::Duration::from_millis(1),
                },
                output: None,
            }]
        };

        let mut state = ScrollbackState::new();
        let marker = state.push_block(RenderBlock::SessionEvent(
            SessionEventBlock::with_stop_hooks(
                SessionEvent::TurnCompleted {
                    elapsed: Some(std::time::Duration::from_secs(2)),
                    delivered_to: None,
                },
                Vec::new(),
                Some("pid-new".into()),
            ),
        ));

        // A batch stamped with another turn's pid is refused even though the
        // marker has no same-name group; an unstamped (legacy) batch and a
        // matching pid are accepted.
        assert_eq!(
            state.latest_turn_marker_accepting("stop", Some("pid-old")),
            None
        );
        assert!(!state.attach_stop_hooks_to_marker(
            marker,
            "stop".into(),
            entries(),
            Some("pid-old")
        ));
        assert_eq!(
            state.latest_turn_marker_accepting("stop", None),
            Some(marker)
        );
        assert_eq!(
            state.latest_turn_marker_accepting("stop", Some("pid-new")),
            Some(marker)
        );
        assert!(state.attach_stop_hooks_to_marker(
            marker,
            "stop".into(),
            entries(),
            Some("pid-new")
        ));
    }

    #[test]
    fn stop_hooks_merge_walks_past_interleaved_tail_blocks() {
        use crate::scrollback::blocks::{SessionEvent, SessionEventBlock};

        let mut state = ScrollbackState::new();
        let marker = state.push_block(RenderBlock::SessionEvent(
            SessionEventBlock::with_stop_hooks(
                SessionEvent::TurnCompleted {
                    elapsed: Some(std::time::Duration::from_secs(2)),
                    delivered_to: None,
                },
                Vec::new(),
                Some("pid-new".into()),
            ),
        ));
        // A block lands between the marker and the batch (compaction, recap,
        // a previous batch's standalone fallback, …).
        state.push_block(RenderBlock::session_event(
            SessionEvent::CompactionCompleted {
                tokens_before: 100,
                tokens_after: 10,
                elapsed_ms: Some(5),
            },
        ));

        // An exact pid match merges across the interleaved block; an
        // unstamped batch can't be attributed off-tail and a foreign pid is
        // refused outright.
        assert_eq!(
            state.latest_turn_marker_accepting("stop", Some("pid-new")),
            Some(marker)
        );
        assert_eq!(state.latest_turn_marker_accepting("stop", None), None);
        assert_eq!(
            state.latest_turn_marker_accepting("stop", Some("pid-old")),
            None
        );

        // The walk never skips past a newer turn-terminal marker: the batch
        // belongs to the latest turn or to nothing.
        state.push_block(RenderBlock::SessionEvent(
            SessionEventBlock::with_stop_hooks(
                SessionEvent::TurnCompleted {
                    elapsed: Some(std::time::Duration::from_secs(3)),
                    delivered_to: None,
                },
                Vec::new(),
                Some("pid-newer".into()),
            ),
        ));
        assert_eq!(
            state.latest_turn_marker_accepting("stop", Some("pid-new")),
            None
        );
    }

    /// A finished user `!` command expands to its full output; a Collapsed
    /// entry keeps its fold (no snap-open at completion).
    #[test]
    fn bash_execute_expands_on_finish_unless_user_collapsed() {
        use crate::scrollback::blocks::tool::{ExecuteToolCallBlock, ToolCallBlock};

        let bash_block = || {
            let mut b = ExecuteToolCallBlock::new("pytest");
            b.bash_mode = true;
            RenderBlock::ToolCall(ToolCallBlock::Execute(
                b.with_output("lots\nof\ntest\noutput\nlines\nhere\n"),
            ))
        };

        // Untouched streaming block: Truncated -> Expanded on finish.
        let mut state = ScrollbackState::new();
        let id = state.push_block(bash_block());
        state.set_last_running(true);
        assert_eq!(
            state.get_by_id(id).unwrap().display_mode,
            DisplayMode::Truncated,
            "user bash streams truncated"
        );
        state.finish_running(id);
        assert_eq!(
            state.get_by_id(id).unwrap().display_mode,
            DisplayMode::Expanded,
            "finished user bash must show full output"
        );

        // User collapsed mid-run: stays collapsed at completion.
        let id2 = state.push_block(bash_block());
        state.set_last_running(true);
        if let Some(e) = state.get_by_id_mut(id2) {
            e.display_mode = DisplayMode::Collapsed; // manual fold
        }
        state.finish_running(id2);
        assert_eq!(
            state.get_by_id(id2).unwrap().display_mode,
            DisplayMode::Collapsed,
            "a mid-run manual collapse must not snap open on finish"
        );
    }

    // ── Animation gating: off-screen running entries must not redraw ────

    /// A running entry scrolled far out of the viewport must not demand
    /// animation ticks or redraws — the wave accent can't be seen, and
    /// 30fps redraws of a static screen were the dominant idle-CPU cost
    /// (e.g. a background task entry left running while reading elsewhere).
    #[test]
    fn offscreen_running_entry_needs_no_animation() {
        let mut state = ScrollbackState::new();
        let first = state.push_block(stub_block("running-entry"));
        state.set_last_running(true);
        assert_eq!(state.index_of_id(first), Some(0));
        for i in 0..200 {
            state.push_block(stub_block(&format!("filler {i}")));
        }

        // Before any layout exists, stay conservative: animate.
        assert!(
            state.needs_animation(),
            "no layout yet — must conservatively animate"
        );

        // Bottom-pinned viewport (follow mode default): entry 0 is far above.
        state.prepare_layout(80, 10);
        assert!(
            state.scroll_offset() > 0,
            "follow mode pins the viewport to the bottom"
        );
        assert!(
            !state.needs_animation(),
            "running entry far above the viewport must not demand ticks"
        );
        assert!(
            !state.maintain(Instant::now()),
            "tick with only off-screen running entries must not redraw"
        );

        // Scrolled back to the top: the running entry is visible again.
        state.scroll_up(u16::MAX);
        state.prepare_layout(80, 10);
        assert_eq!(state.scroll_offset(), 0, "scrolled to the very top");
        assert!(
            state.needs_animation(),
            "running entry inside the viewport demands ticks again"
        );
        assert!(!state.maintain(Instant::now()), "motion is render-only");
    }

    /// `finish_running` tracks the finish-flash in the O(flashing) list. The
    /// accent is static until its absolute expiry, so it arms one UI deadline
    /// rather than a periodic animation frame.
    #[test]
    fn finish_flash_is_tracked_and_drained() {
        let mut state = ScrollbackState::new();
        let id = state.push_block(stub_block("tool"));
        state.set_last_running(true);
        state.prepare_layout(80, 10);
        assert!(state.needs_animation());

        state.finish_running(id);
        assert!(state.running.is_empty());
        assert_eq!(state.flashing.len(), 1, "finish tracked for the flash");
        assert!(
            !state.needs_animation(),
            "a static flash must not drive frames"
        );
        assert!(
            !state.maintain(Instant::now()),
            "active flash has not expired"
        );

        // The UI-state deadline repaints once and drains the tracking list.
        let expired = Instant::now() + Duration::from_millis(FINISH_FLASH_DURATION_MS + 50);
        assert!(
            state.maintain(expired),
            "one final repaint when the flash expires"
        );
        assert!(state.flashing.is_empty(), "expired flash is drained");
        assert!(!state.needs_animation(), "nothing left to animate");
        assert!(!state.maintain(expired), "and maintenance stays quiet");
    }

    /// Rewound/removed entries can't strand ids in the flash list.
    #[test]
    fn finish_flash_drops_removed_entries() {
        let mut state = ScrollbackState::new();
        let id = state.push_block(stub_block("tool"));
        state.set_last_running(true);
        state.finish_running(id);
        assert_eq!(state.flashing.len(), 1);
        state.remove_entry(id);
        state.maintain(Instant::now());
        assert!(
            state.flashing.is_empty(),
            "removed entry dropped from flash"
        );
    }

    // ── Off-screen render-cache eviction ─────────────────────────────────

    /// Entries far outside the viewport lose their cached render output
    /// (the dominant long-session allocation); entries in the keep zone and
    /// the layout (heights/scroll) are untouched. Evicted entries re-render
    /// on demand, so a follow-up sweep after re-caching finds them again.
    #[test]
    fn evict_offscreen_render_caches_sweeps_far_entries_only() {
        let mut state = ScrollbackState::new();
        let n = 400usize;
        for i in 0..n {
            state.push_block(stub_block(&format!("entry {i}")));
        }
        // Bottom-pinned viewport: the measurement window is near the tail.
        state.prepare_layout(80, 10);
        let max_offset_before = state.max_scroll_offset();

        // Populate every entry's render cache (as a fully-scrolled-through
        // live session would).
        let appearance = state.appearance().clone();
        for (_, entry) in state.entries.iter() {
            entry.ensure_cached(78, &appearance, false, None);
        }

        let evicted = state.evict_offscreen_render_caches();
        assert!(
            evicted > 0,
            "far-above entries must be swept (got {evicted})"
        );
        // The keep zone is the measurement window + EVICT_KEEP_MARGIN_ENTRIES
        // on each side — everything else (the bulk of 400 entries) is swept.
        assert!(
            evicted >= n - (EVICT_KEEP_MARGIN_ENTRIES + MEASURE_MARGIN_ENTRIES + 20),
            "sweep must reclaim the bulk of off-screen entries (got {evicted})"
        );

        // Layout untouched: same heights, same scroll geometry.
        state.prepare_layout(80, 10);
        assert_eq!(
            state.max_scroll_offset(),
            max_offset_before,
            "eviction must not change layout geometry"
        );

        // A second sweep with nothing re-rendered finds nothing to do.
        assert_eq!(state.evict_offscreen_render_caches(), 0);
    }

    #[test]
    fn test_push_and_selection() {
        let mut state = ScrollbackState::new();
        state.push_block(stub_block("one"));
        state.push_block(stub_block("two"));
        state.push_block(stub_block("three"));

        assert_eq!(state.len(), 3);
        assert_eq!(state.selected(), None);

        state.select_next();
        assert_eq!(state.selected(), Some(0));

        state.select_next();
        assert_eq!(state.selected(), Some(1));

        state.select_prev();
        assert_eq!(state.selected(), Some(0));
    }

    /// `fresh_continuation` shares the id space with its source, and
    /// `append_entries_from` merges a sibling's entries below the existing
    /// content with ids (and the running set) intact.
    #[test]
    fn fresh_continuation_and_append_share_id_space() {
        let mut original = ScrollbackState::new();
        let kept = original.push_block(stub_block("kept"));

        let mut staging = original.fresh_continuation();
        assert!(staging.is_empty());
        let tail_id = staging.push_block(stub_block("tail"));
        assert_ne!(tail_id, kept, "continuation must not reuse existing ids");
        staging.set_last_running(true);

        original.append_entries_from(staging);
        assert_eq!(original.len(), 2);
        assert_eq!(original.index_of_id(kept), Some(0));
        assert_eq!(original.index_of_id(tail_id), Some(1));
        assert!(
            original.get_by_id(tail_id).unwrap().is_running,
            "running state survives the merge"
        );
        let next = original.push_block(stub_block("after"));
        assert!(
            next != kept && next != tail_id,
            "post-merge allocation continues past both id ranges"
        );
    }

    /// `raise_id_floor` prevents a restored stash from re-issuing ids a
    /// discarded continuation sibling already handed out.
    #[test]
    fn raise_id_floor_skips_ids_allocated_by_discarded_sibling() {
        let mut stash = ScrollbackState::new();
        stash.push_block(stub_block("old"));

        let mut discarded = stash.fresh_continuation();
        let sibling_id = discarded.push_block(stub_block("partial replay"));

        stash.raise_id_floor(discarded.id_floor());
        let new_id = stash.push_block(stub_block("new"));
        assert_ne!(
            new_id, sibling_id,
            "restored state must not alias ids the sibling allocated"
        );
    }

    /// The invalidation generations never regress across a continuation swap,
    /// a failure restore, or a merge — consumers (link map, search index)
    /// cache them and compare by EQUALITY, so a regressed-equal counter would
    /// read stale state as fresh.
    #[test]
    fn continuation_swaps_never_regress_invalidation_generations() {
        let mut original = ScrollbackState::new();
        original.push_block(stub_block("kept"));
        let orig = original.invalidation_generations();

        // Swap-in (begin window): staging reads as newer than the source.
        let staging = original.fresh_continuation();
        let staged = staging.invalidation_generations();
        assert!(staged.0 > orig.0 && staged.1 > orig.1);

        // Failure restore: the stash advances past the discarded staging.
        original.raise_invalidation_floor(staged);
        let restored = original.invalidation_generations();
        assert!(restored.0 > staged.0 && restored.1 > staged.1);

        // Merge: the kept stash advances past the consumed tail.
        let mut base = ScrollbackState::new();
        base.push_block(stub_block("kept"));
        let mut tail = base.fresh_continuation();
        tail.push_block(stub_block("tail"));
        let tail_gens = tail.invalidation_generations();
        base.append_entries_from(tail);
        let merged = base.invalidation_generations();
        assert!(merged.0 > tail_gens.0 && merged.1 > tail_gens.1);
    }

    /// User view preferences survive a continuation swap, matching
    /// [`clear`](ScrollbackState::clear) — a reload must not reset them.
    #[test]
    fn fresh_continuation_preserves_view_preferences() {
        let mut original = ScrollbackState::new();
        original.thinking_display_mode = DisplayMode::Expanded;
        original.view_mode = ViewMode::SingleTurn;
        original.follow_mode = false;

        let fresh = original.fresh_continuation();
        assert_eq!(fresh.thinking_display_mode, DisplayMode::Expanded);
        assert_eq!(fresh.view_mode, ViewMode::SingleTurn);
        assert!(!fresh.follow_mode);
    }

    #[test]
    fn test_turn_detection() {
        let mut state = ScrollbackState::new();
        state.push_block(user_block("Hello"));
        state.push_block(stub_block("Response 1"));
        state.push_block(stub_block("Response 2"));
        state.push_block(user_block("Next question"));
        state.push_block(stub_block("Response 3"));

        assert_eq!(state.turn_count(), 2);

        let turn0 = state.turn(0).unwrap();
        assert_eq!(turn0.prompt_index, 0);
        assert_eq!(turn0.end_index, 3);
        assert_eq!(turn0.len(), 3);

        let turn1 = state.turn(1).unwrap();
        assert_eq!(turn1.prompt_index, 3);
        assert_eq!(turn1.end_index, 5);
        assert_eq!(turn1.len(), 2);
    }

    #[test]
    fn test_turn_navigation() {
        let mut state = ScrollbackState::new();
        state.push_block(user_block("Q1"));
        state.push_block(stub_block("A1"));
        state.push_block(user_block("Q2"));
        state.push_block(stub_block("A2"));

        assert_eq!(state.current_turn(), Some(1)); // Last turn by default

        assert!(state.prev_turn());
        assert_eq!(state.current_turn(), Some(0));
        assert_eq!(state.selected(), Some(0)); // Jumped to turn 0's prompt

        assert!(state.next_turn());
        assert_eq!(state.current_turn(), Some(1));
        assert_eq!(state.selected(), Some(2)); // Jumped to turn 1's prompt

        // At last turn, l re-activates it (scrolls prompt to top)
        assert!(state.next_turn());
        assert_eq!(state.current_turn(), Some(1));
        assert_eq!(state.selected(), Some(2)); // Still on turn 1's prompt
    }

    #[test]
    fn test_pinned_prompt_index() {
        let mut state = ScrollbackState::new();
        state.push_block(user_block("Question 1"));
        state.push_block(stub_block("Answer 1"));
        state.push_block(user_block("Question 2"));
        state.push_block(stub_block("Answer 2"));

        state.set_viewport_height(20);
        state.set_total_height(50);

        // Select first prompt (turn 0)
        state.set_selected(Some(0));
        assert_eq!(state.current_turn(), Some(0));

        // At scroll_offset = 0, no pinning
        assert_eq!(state.scroll_offset, 0);
        assert_eq!(state.pinned_prompt_index(), None);

        // At scroll_offset = 1, pinning starts
        state.scroll_down(1);
        assert_eq!(state.scroll_offset, 1);
        assert_eq!(state.pinned_prompt_index(), Some(0));

        // Scroll more, still pinned
        state.scroll_down(10);
        assert_eq!(state.pinned_prompt_index(), Some(0));

        // Go back to top, no pinning
        state.goto_top();
        assert_eq!(state.pinned_prompt_index(), None);
    }

    #[test]
    fn test_cached_height_respects_appearance_vpad() {
        use crate::appearance::AppearanceConfig;

        // Create state with vpad=false for prompt blocks
        let mut state = ScrollbackState::new();
        let mut appearance = AppearanceConfig::default();
        appearance.scrollback.blocks.prompt.vpad = false;
        state.set_appearance(appearance);

        // Push a user prompt (1 line of content)
        state.push_block(user_block("Hello"));

        // Prepare layout to populate the cache
        state.prepare_layout(80, 20);

        // Get cached height - should be 1 (content only, no vpad)
        // With vpad=true (default), it would be 3 (1 content + 2 vpad)
        let cached_height = state.get_cached_entry_height(0).unwrap();
        assert_eq!(
            cached_height, 1,
            "Cached height should be 1 (no vpad) but got {}",
            cached_height
        );
    }

    #[test]
    fn test_cached_height_with_default_appearance_has_vpad() {
        // Default appearance has vpad=true for prompt blocks
        let mut state = ScrollbackState::new();

        // Push a user prompt (1 line of content)
        state.push_block(user_block("Hello"));

        // Prepare layout to populate the cache
        state.prepare_layout(80, 20);

        // Get cached height - should be 3 (1 content + 2 vpad)
        let cached_height = state.get_cached_entry_height(0).unwrap();
        assert_eq!(
            cached_height, 3,
            "Cached height should be 3 (with vpad) but got {}",
            cached_height
        );
    }

    #[test]
    fn test_push_chunk_to_agent() {
        let mut state = ScrollbackState::new();

        // Push an empty agent message (streaming mode)
        let id = state.push_block(RenderBlock::agent_message_streaming());

        // Initially empty
        if let Some(entry) = state.get_by_id(id)
            && let RenderBlock::AgentMessage(msg) = &entry.block
        {
            assert!(msg.text().is_empty());
        }

        // Push a chunk
        assert!(state.push_chunk_to_agent(id, "Hello "));
        assert!(state.push_chunk_to_agent(id, "world!"));

        // Verify content was appended
        if let Some(entry) = state.get_by_id(id) {
            if let RenderBlock::AgentMessage(msg) = &entry.block {
                assert_eq!(msg.text(), "Hello world!");
            } else {
                panic!("Expected agent message");
            }
        } else {
            panic!("Entry not found");
        }

        // Verify the entry is marked as having dirty height
        assert!(
            state.dirty_heights.contains(&id),
            "Entry should be in dirty_heights after push_chunk"
        );
    }

    #[test]
    fn test_push_chunk_to_nonexistent_entry() {
        let mut state = ScrollbackState::new();

        // Try to push to a non-existent entry
        let fake_id = EntryId::new(999);
        assert!(!state.push_chunk_to_agent(fake_id, "test"));
    }

    #[test]
    fn test_push_chunk_to_wrong_type() {
        let mut state = ScrollbackState::new();

        // Push a user prompt (not an agent message)
        let id = state.push_block(RenderBlock::user_prompt("Hello"));

        // Try to push chunk - should fail silently
        assert!(!state.push_chunk_to_agent(id, "test"));
    }

    #[test]
    fn test_dirty_heights_cleared_after_prepare_layout() {
        let mut state = ScrollbackState::new();

        // Push an agent message and prepare initial layout
        let id = state.push_block(RenderBlock::agent_message_streaming());
        state.prepare_layout(80, 20);

        // Verify dirty_heights is clear after prepare_layout
        assert!(
            state.dirty_heights.is_empty(),
            "dirty_heights should be empty after prepare_layout"
        );

        // Push a chunk - should mark as dirty
        state.push_chunk_to_agent(id, "Hello");
        assert!(
            state.dirty_heights.contains(&id),
            "Entry should be dirty after push_chunk"
        );

        // Prepare layout again - should clear dirty_heights
        state.prepare_layout(80, 20);
        assert!(
            state.dirty_heights.is_empty(),
            "dirty_heights should be empty after second prepare_layout"
        );
    }

    #[test]
    fn test_content_generation_bumps_on_content_changes() {
        let mut state = ScrollbackState::new();
        let mut last = state.content_generation();

        let id = state.push_block(stub_block("one"));
        assert!(state.content_generation() > last, "push bumps");
        last = state.content_generation();

        let agent = state.start_streaming_agent();
        assert!(state.content_generation() > last, "streaming push bumps");
        last = state.content_generation();

        state.push_chunk_to_agent(agent, "hello");
        assert!(state.content_generation() > last, "streamed chunk bumps");
        last = state.content_generation();

        state.remove_entry(id);
        assert!(state.content_generation() > last, "remove_entry bumps");
        last = state.content_generation();

        state.clear();
        assert!(state.content_generation() > last, "clear bumps");
    }

    #[test]
    fn test_content_generation_unchanged_by_display_toggles() {
        let mut state = ScrollbackState::new();
        state.push_block(RenderBlock::execute_with_output(
            "cargo test",
            "output",
            None::<String>,
        ));
        state.prepare_layout(80, 10);
        state.set_selected(Some(0));

        let content_gen = state.content_generation();
        let link_gen = state.generation();

        // Fold and raw-mode change display, not the searchable corpus: the
        // link-map generation moves, content_generation must hold steady.
        state.collapse_all();
        state.expand_all();
        state.toggle_raw_selected();

        assert_eq!(
            state.content_generation(),
            content_gen,
            "display toggles must not change content_generation"
        );
        assert!(
            state.generation() > link_gen,
            "display toggles still bump the link-map generation"
        );
    }

    #[test]
    fn test_content_generation_unchanged_by_scroll_and_resize() {
        let mut state = ScrollbackState::new();
        for i in 0..50 {
            state.push_block(stub_block(&format!("entry {i}")));
        }
        state.prepare_layout(80, 10);

        let content_gen = state.content_generation();
        let link_gen = state.generation();

        // Scroll/resize moves the viewport, not the corpus: link-map generation moves, content_generation must not.
        state.scroll_up(3);
        state.scroll_down(2);
        state.goto_top();
        state.goto_bottom();
        state.set_scroll_offset(1);
        state.prepare_layout(100, 12);

        assert_eq!(
            state.content_generation(),
            content_gen,
            "scroll/resize must not change content_generation"
        );
        assert!(
            state.generation() > link_gen,
            "scroll/resize should still bump the link-map generation"
        );
    }

    #[test]
    fn test_iter_entries_yields_all_in_order() {
        let mut state = ScrollbackState::new();
        let id0 = state.push_block(stub_block("zero"));
        let id1 = state.push_block(stub_block("one"));
        let id2 = state.push_block(stub_block("two"));

        let ids: Vec<EntryId> = state.iter_entries().map(|(id, _)| id).collect();
        assert_eq!(ids, vec![id0, id1, id2]);

        for (id, entry) in state.iter_entries() {
            assert_eq!(entry.id, id, "each entry is paired with its own id");
        }
        assert_eq!(state.iter_entries().count(), 3);
    }

    #[test]
    fn test_get_by_id_is_o1() {
        let mut state = ScrollbackState::new();

        // Push several entries
        let id1 = state.push_block(stub_block("one"));
        let id2 = state.push_block(stub_block("two"));
        let id3 = state.push_block(stub_block("three"));

        // Verify O(1) lookup by ID works (not testing performance, just correctness)
        assert!(state.get_by_id(id1).is_some());
        assert!(state.get_by_id(id2).is_some());
        assert!(state.get_by_id(id3).is_some());

        // Get index of each ID
        assert_eq!(state.index_of_id(id1), Some(0));
        assert_eq!(state.index_of_id(id2), Some(1));
        assert_eq!(state.index_of_id(id3), Some(2));
    }

    /// Total height computed via `compute_total_height_from_cache` after the
    /// next prepare_layout must include the newly pushed entry.
    #[test]
    fn test_push_then_prepare_layout_updates_total_height() {
        let mut state = ScrollbackState::new();
        state.push_block(stub_block("a"));
        state.prepare_layout(80, 20);
        let total_before = state.total_height;

        state.push_block(stub_block("b"));
        // No prepare_layout yet -- total_height is stale (matches old behavior).
        // The next prepare_layout must reconcile.
        state.prepare_layout(80, 20);
        assert!(
            state.total_height > total_before,
            "total_height must include the new entry after the next prepare_layout: \
             before={total_before}, after={}",
            state.total_height
        );
    }

    #[test]
    fn batch_append_preserves_measured_history_and_defers_new_measurement() {
        let mut state = ScrollbackState::new();
        state.push_block(RenderBlock::agent_message("existing **history**"));
        state.prepare_layout(80, 20);
        state.begin_batch();
        state.begin_batch();
        let id = state.push_block(RenderBlock::user_prompt("new prompt"));
        let cache = state.layout_cache.as_ref().unwrap();
        assert!(
            cache.measured[0],
            "prior measurements survive batch appends"
        );
        assert!(
            !cache.measured[1],
            "insertion must not render off-screen Markdown"
        );
        state.prepare_layout(80, 20);
        assert!(state.layout_cache.as_ref().unwrap().measured[1]);
        state.end_batch();
        assert!(state.in_batch());
        assert_eq!(
            state.turn_count(),
            0,
            "nested batch must defer turn indexing"
        );
        state.end_batch();
        state.prepare_layout(80, 20);
        assert_eq!(state.turn_count(), 1);
        assert_eq!(state.turns[0].prompt_index, state.index_of_id(id).unwrap());
    }

    #[test]
    fn batch_dirty_history_is_measured_only_when_visible() {
        let mut state = ScrollbackState::new();
        state.begin_batch();
        let first = state.start_streaming_agent();
        state.push_chunk_to_agent(first, "first answer");
        for _ in 0..8 {
            state.push_block(RenderBlock::agent_message("later history\n\n".repeat(30)));
        }
        state.prepare_layout(80, 20);
        state.push_chunk_to_agent(first, " plus late historical text");
        state.prepare_layout(80, 20);
        assert!(
            !state.layout_cache.as_ref().unwrap().measured[0],
            "off-screen historical updates must remain estimated during replay"
        );
        state.goto_top();
        state.prepare_layout(80, 20);
        assert!(
            state.layout_cache.as_ref().unwrap().measured[0],
            "scrolling into history must measure its current content"
        );
        state.end_batch();
    }

    #[test]
    fn batch_streaming_append_keeps_bottom_and_total_height_in_sync() {
        let mut state = ScrollbackState::new();
        state.push_block(stub_block("previous history"));
        state.prepare_layout(80, 20);
        state.begin_batch();
        let id = state.start_streaming_agent();
        state.push_chunk_to_agent(id, &"a line of text\n\n".repeat(100));
        state.prepare_layout(80, 20);
        let cache = state.layout_cache.as_ref().unwrap();
        let expected_height: usize = cache
            .entries
            .iter()
            .map(|entry| entry.height as usize + entry.gap_after as usize)
            .sum();
        assert_eq!(state.total_height, expected_height);
        assert_eq!(
            state.scroll_offset,
            expected_height.saturating_sub(20),
            "history replay must remain pinned to the actual bottom"
        );
        state.end_batch();
        state.prepare_layout(80, 20);
        assert_eq!(state.total_height, expected_height);
    }

    /// Compare every frame with a fresh full rebuild, including a growing
    /// collapsed tool group, hidden thinking, resize, and dirty streaming text.
    #[test]
    fn batch_layout_matches_full_rebuild_for_mixed_history() {
        let _theme = crate::theme::cache::pin_theme();
        for show_thinking in [false, true] {
            for group_verbs in [false, true] {
                crate::appearance::cache::set_show_thinking_blocks(show_thinking);
                crate::appearance::cache::set_group_tool_verbs(group_verbs);
                let mut state = ScrollbackState::new();
                let mut reference = ScrollbackState::new();
                for target in [&mut state, &mut reference] {
                    let mut appearance = crate::appearance::AppearanceConfig::default();
                    appearance.scrollback.display.group_max_visible = 2;
                    target.set_appearance(appearance);
                    target.begin_batch();
                    target.prepare_layout(80, 400);
                }
                for step in 0..14 {
                    for target in [&mut state, &mut reference] {
                        let block = match step {
                            0 | 9 => {
                                RenderBlock::user_prompt("A prompt that wraps at a narrow width")
                            }
                            1 | 8 => RenderBlock::agent_message(
                                "Some **Markdown**\n\nand another paragraph",
                            ),
                            6 | 7 => RenderBlock::thinking("thought"),
                            10 => RenderBlock::agent_message_streaming(),
                            11 => RenderBlock::stub("after streaming", ratatui::style::Color::Blue),
                            _ => RenderBlock::read(format!("file-{step}.rs"), None),
                        };
                        target.push_block(block);
                        if step == 11 {
                            let id = target.entries.get_index(10).unwrap().0.to_owned();
                            target.push_chunk_to_agent(id, "late streaming text\n\nnext paragraph");
                        }
                    }
                    reference.invalidate_layout_cache();
                    let width = if step % 4 == 0 { 40 } else { 80 };
                    state.prepare_layout(width, 400);
                    reference.prepare_layout(width, 400);
                    let projection = |target: &ScrollbackState| {
                        let cache = target.layout_cache.as_ref().unwrap();
                        let rows: Vec<_> = cache
                            .entries
                            .iter()
                            .map(|entry| {
                                (
                                    entry.height,
                                    entry.gap_after,
                                    entry.group_header_count,
                                    entry.group_collapse_header,
                                    entry.verb_group_header,
                                )
                            })
                            .collect();
                        let prompts: Vec<_> = cache
                            .prompt_descriptors
                            .iter()
                            .map(|prompt| {
                                (
                                    prompt.entry_idx,
                                    prompt.y_virtual,
                                    prompt.full_height,
                                    prompt.min_height,
                                    prompt.sticky,
                                )
                            })
                            .collect();
                        (
                            rows,
                            cache.virtual_y.clone(),
                            target.total_height,
                            target.scroll_offset,
                            prompts,
                            format!("{:?}", cache.groups),
                        )
                    };
                    assert_eq!(
                        projection(&state),
                        projection(&reference),
                        "step={step}, show_thinking={show_thinking}, group_verbs={group_verbs}"
                    );
                }
                state.end_batch();
                reference.end_batch();
                state.prepare_layout(80, 400);
                reference.prepare_layout(80, 400);
                assert_eq!(state.turn_count(), 2);
                assert_eq!(state.total_height, reference.total_height);
            }
        }
    }

    /// Pushing into an empty state (no cache yet) should fall through to
    /// invalidate_layout_cache (a no-op, since cache is already None) and not
    /// crash trying to extend a nonexistent cache.
    #[test]
    fn test_push_into_empty_state_with_no_cache() {
        let mut state = ScrollbackState::new();
        // Cache is None initially.
        assert!(state.layout_cache.is_none());

        // Push without ever calling prepare_layout. extend should fail
        // gracefully (returns false), invalidate is a no-op.
        let _id = state.push_block(stub_block("a"));
        assert!(state.layout_cache.is_none());
        // gaps_may_be_dirty is set by the fallback path.
        assert!(state.gaps_may_be_dirty);

        // First prepare_layout builds the cache from scratch.
        state.prepare_layout(80, 20);
        assert!(state.layout_cache.is_some());
        assert_eq!(state.layout_cache.as_ref().unwrap().entries.len(), 1);
    }

    #[test]
    fn test_mark_height_dirty() {
        let mut state = ScrollbackState::new();
        let id = state.push_block(stub_block("test"));

        // Clear dirty heights
        state.prepare_layout(80, 20);
        assert!(state.dirty_heights.is_empty());

        // Manually mark as dirty
        state.mark_height_dirty(id);
        assert!(state.dirty_heights.contains(&id));
    }

    #[test]
    fn insert_block_before_positions_and_keeps_ids_unique() {
        let mut state = ScrollbackState::new();
        let a = state.push_block(stub_block("a"));
        let c = state.push_block(stub_block("c"));

        let b = state.insert_block_before(c, stub_block("b"));

        assert_eq!(state.len(), 3);
        assert_eq!(state.index_of_id(a), Some(0));
        assert_eq!(state.index_of_id(b), Some(1));
        assert_eq!(state.index_of_id(c), Some(2));
        assert_ne!(b, a);
        assert_ne!(b, c);
    }

    #[test]
    fn permission_updates_rejoin_the_open_primary_turn_group() {
        let mut state = ScrollbackState::new();
        let first = state.push_subagent_permission(permission_block("first"));
        let status = state.push_block(stub_block("subagent status"));
        let second = state.push_subagent_permission(permission_block("second"));

        assert_eq!(first, second, "one stable group entry owns the epoch");
        assert_eq!(state.index_of_id(first), Some(0));
        assert_eq!(state.index_of_id(status), Some(1));
        let RenderBlock::SubagentPermission(group) = &state.get_by_id(first).unwrap().block else {
            panic!("permission group block");
        };
        assert_eq!(group.len(), 2);
    }

    #[test]
    fn completed_primary_turn_seals_the_permission_group() {
        let mut state = ScrollbackState::new();
        let first = state.push_subagent_permission(permission_block("first"));
        state.push_block(stub_block("subagent status"));
        state.seal_subagent_permission_group();
        let next_turn = state.push_subagent_permission(permission_block("next-turn"));

        assert_eq!(state.index_of_id(first), Some(0));
        assert_eq!(state.index_of_id(next_turn), Some(2));
        assert_ne!(first, next_turn);
    }

    fn permission_groups(state: &ScrollbackState) -> Vec<(u64, usize, bool)> {
        state
            .entries
            .iter()
            .filter_map(|(id, entry)| {
                let RenderBlock::SubagentPermission(group) = &entry.block else {
                    return None;
                };
                Some((group.epoch(), group.len(), state.running.contains(id)))
            })
            .collect()
    }

    #[test]
    fn reconnect_merges_permissions_from_the_same_epoch() {
        let mut original = ScrollbackState::new();
        original.push_subagent_permission(permission_block("old"));
        let mut tail = original.fresh_continuation();
        tail.push_subagent_permission(permission_block("same-turn"));

        original.append_entries_from(tail);

        assert_eq!(permission_groups(&original), vec![(0, 2, true)]);
    }

    #[test]
    fn reconnect_terminal_seals_the_original_permission_epoch() {
        let mut original = ScrollbackState::new();
        original.push_subagent_permission(permission_block("old"));
        let mut tail = original.fresh_continuation();
        tail.seal_subagent_permission_group();

        original.append_entries_from(tail);

        assert_eq!(permission_groups(&original), vec![(0, 1, false)]);
        let next = original.push_subagent_permission(permission_block("next-turn"));
        assert_eq!(
            permission_groups(&original),
            vec![(0, 1, false), (1, 1, true)]
        );
        assert_eq!(original.active_permission_group, Some(next));
    }

    #[test]
    fn reconnect_merges_same_epoch_members_before_terminal() {
        let mut original = ScrollbackState::new();
        original.push_subagent_permission(permission_block("old"));
        let mut tail = original.fresh_continuation();
        tail.push_subagent_permission(permission_block("same-turn"));
        tail.seal_subagent_permission_group();

        original.append_entries_from(tail);

        assert_eq!(permission_groups(&original), vec![(0, 2, false)]);
    }

    #[test]
    fn reconnect_keeps_post_terminal_permissions_in_a_new_group() {
        let mut original = ScrollbackState::new();
        original.push_subagent_permission(permission_block("old"));
        let mut tail = original.fresh_continuation();
        tail.seal_subagent_permission_group();
        tail.push_subagent_permission(permission_block("new"));

        original.append_entries_from(tail);

        assert_eq!(
            permission_groups(&original),
            vec![(0, 1, false), (1, 1, true)]
        );
    }

    #[test]
    fn reconnect_merges_before_and_splits_after_terminal() {
        let mut original = ScrollbackState::new();
        original.push_subagent_permission(permission_block("old"));
        let mut tail = original.fresh_continuation();
        tail.push_subagent_permission(permission_block("same-turn"));
        tail.seal_subagent_permission_group();
        tail.push_subagent_permission(permission_block("next-turn"));

        original.append_entries_from(tail);

        assert_eq!(
            permission_groups(&original),
            vec![(0, 2, false), (1, 1, true)]
        );
    }

    #[test]
    fn insert_block_before_falls_back_to_push_when_the_anchor_is_gone() {
        let mut state = ScrollbackState::new();
        let a = state.push_block(stub_block("a"));
        assert!(state.remove_entry(a));

        let id = state.insert_block_before(a, stub_block("late"));
        assert_eq!(state.len(), 1);
        assert_eq!(state.index_of_id(id), Some(0));
    }

    #[test]
    fn insert_block_before_keeps_the_selection_on_its_entry() {
        let mut state = ScrollbackState::new();
        state.push_block(stub_block("a"));
        let anchor = state.push_block(stub_block("b"));
        state.set_selected(Some(1)); // "b"

        state.insert_block_before(anchor, stub_block("inserted"));

        assert_eq!(state.index_of_id(anchor), Some(2));
        assert_eq!(state.selected(), Some(2));
    }

    #[test]
    fn insert_block_before_never_strands_the_entry_below_the_commit_frontier() {
        // The shape minimal produces: a committed prefix, the cursor parked at
        // the first uncommitted entry, and a block anchored above that entry.
        let mut state = ScrollbackState::new();
        let a = state.push_block(stub_block("a"));
        let b = state.push_block(stub_block("b"));
        let anchor = state.push(ScrollbackEntry::running(stub_block("running tool")));
        state.mark_committed(0);
        state.mark_committed(1);
        state.set_commit_scan_cursor(2);

        let inserted = state.insert_block_before(anchor, stub_block("inserted"));

        assert_eq!(state.index_of_id(inserted), Some(2));
        assert!(
            state.commit_scan_cursor() <= 2,
            "cursor must be pulled back to (at most) the insertion point, got {}",
            state.commit_scan_cursor()
        );
        assert!(state.is_committed(a));
        assert!(state.is_committed(b));
        assert!(!state.is_committed(inserted));
        assert!(!state.is_committed(anchor));
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "already committed")]
    fn insert_block_before_rejects_an_already_committed_anchor() {
        let mut state = ScrollbackState::new();
        let anchor = state.push_block(stub_block("printed"));
        state.mark_committed(0);
        state.insert_block_before(anchor, stub_block("too late"));
    }

    #[test]
    fn insert_block_before_rebuilds_turn_indices() {
        // Turns are positional, so a mid-list insert must rebuild them.
        let mut state = ScrollbackState::new();
        state.push_block(RenderBlock::user_prompt("turn one"));
        let anchor = state.push_block(stub_block("work"));
        state.push_block(RenderBlock::user_prompt("turn two"));

        state.insert_block_before(anchor, stub_block("inserted"));

        // turn one = [0, 3), turn two = [3, 4)
        assert_eq!(state.turn_containing(0), Some(0));
        assert_eq!(state.turn_containing(1), Some(0));
        assert_eq!(state.turn_containing(2), Some(0));
        assert_eq!(state.turn_containing(3), Some(1));
    }

    #[test]
    fn set_pending_user_input_toggles_flag_and_reports_change() {
        let mut state = ScrollbackState::new();
        let id = state.push_block(stub_block("waiting"));

        // First flip from default false → true reports a change.
        assert!(state.set_pending_user_input(id, true));
        assert!(state.get_by_id(id).unwrap().is_pending_user_input);
        assert!(state.has_pending_user_input());

        // Repeated set with the same value is a no-op.
        assert!(!state.set_pending_user_input(id, true));

        // Flip back, then clear-all wipes the mark.
        assert!(state.set_pending_user_input(id, false));
        assert!(!state.has_pending_user_input());

        state.set_pending_user_input(id, true);
        state.clear_all_pending_user_input();
        assert!(!state.has_pending_user_input());
        assert!(!state.get_by_id(id).unwrap().is_pending_user_input);

        // Unknown id is silently a no-op (returns false, no panic).
        let missing = EntryId::new(99999);
        assert!(!state.set_pending_user_input(missing, true));
    }

    #[test]
    fn mark_completed_clears_pending_user_input() {
        // A finishing tool must drop its pending mark — otherwise a tool
        // that completes between two render frames would keep pulsing
        // forever after AgentView's next sync clears the queue entry.
        let mut entry = ScrollbackEntry::running(stub_block("tool"));
        entry.is_pending_user_input = true;

        entry.mark_completed();

        assert!(!entry.is_running);
        assert!(!entry.is_pending_user_input);
    }

    #[test]
    fn user_expanded_running_thinking_stays_expanded_on_finish() {
        let mut state = ScrollbackState::new();
        let id = state.push_block(RenderBlock::thinking_streaming());
        state.set_last_running(true);
        state.push_chunk_to_thinking(id, "deep thoughts");
        state.prepare_layout(80, 40);

        state.set_selected(Some(0));
        state.toggle_fold_selected();
        assert_eq!(
            state.get_by_id(id).unwrap().display_mode,
            DisplayMode::Expanded
        );

        state.finish_running(id);

        assert_eq!(
            state.get_by_id(id).unwrap().display_mode,
            DisplayMode::Expanded
        );
    }

    #[test]
    fn untouched_running_thinking_collapses_on_finish() {
        let mut state = ScrollbackState::new();
        let id = state.push_block(RenderBlock::thinking_streaming());
        state.set_last_running(true);
        state.push_chunk_to_thinking(id, "deep thoughts");
        assert_eq!(
            state.get_by_id(id).unwrap().display_mode,
            DisplayMode::Truncated
        );

        state.finish_running(id);

        assert_eq!(
            state.get_by_id(id).unwrap().display_mode,
            DisplayMode::Collapsed
        );
    }

    #[test]
    fn running_thinking_toggled_back_to_truncated_collapses_on_finish() {
        // Preserve the non-activity fallback contract when grouping is disabled.
        crate::appearance::cache::set_group_tool_verbs(false);
        let mut state = ScrollbackState::new();
        let id = state.push_block(RenderBlock::thinking_streaming());
        state.set_last_running(true);
        state.push_chunk_to_thinking(id, "deep thoughts");
        state.prepare_layout(80, 40);

        state.set_selected(Some(0));
        state.toggle_fold_selected();
        state.toggle_fold_selected();
        assert_eq!(
            state.get_by_id(id).unwrap().display_mode,
            DisplayMode::Truncated
        );

        state.finish_running(id);

        assert_eq!(
            state.get_by_id(id).unwrap().display_mode,
            DisplayMode::Collapsed
        );
    }

    #[test]
    fn sticky_expanded_mode_still_expands_untouched_thinking_on_finish() {
        let mut state = ScrollbackState::new();
        let done = state.push_block(RenderBlock::thinking("earlier thoughts"));
        state.get_by_id_mut(done).unwrap().display_mode = DisplayMode::Collapsed;
        state.expand_all_thinking();

        let id = state.push_block(RenderBlock::thinking_streaming());
        state.set_last_running(true);
        state.push_chunk_to_thinking(id, "deep thoughts");

        state.finish_running(id);

        assert_eq!(
            state.get_by_id(id).unwrap().display_mode,
            DisplayMode::Expanded
        );
    }

    fn long_wrap_text() -> String {
        "word ".repeat(80)
    }

    fn snapshot_fixture() -> ScrollbackState {
        let mut state = ScrollbackState::new();
        state.push_block(user_block("Q1"));
        state.push_block(agent_block(&long_wrap_text()));
        state.push_block(user_block("Q2"));
        state.push_block(agent_block(&long_wrap_text()));
        state
    }

    #[test]
    fn viewport_snapshot_restore_roundtrip_after_guest_mutate() {
        let mut state = snapshot_fixture();
        const W0: u16 = 80;
        const H0: u16 = 20;
        state.prepare_layout(W0, H0);
        state.follow_mode = false;
        state.follow_preserve_scroll = true;
        state.set_selected(Some(0));
        state.set_scroll_offset(3);
        state.view_mode = ViewMode::SingleTurn;
        state.current_turn = Some(0);
        state.prepare_layout(W0, H0);

        let snap = state.capture_viewport_snapshot();
        let expected_offset = snap.scroll_offset;
        let expected_follow = snap.follow_mode;
        let expected_preserve = snap.follow_preserve_scroll;
        let expected_vh = snap.viewport_height;
        let expected_lw = snap.last_width;
        let expected_sel = snap.selected;
        let expected_turn = snap.current_turn;
        let expected_mode = snap.view_mode;

        state.enable_follow_mode();
        state.view_mode = ViewMode::AllTurns;
        assert!(state.prepare_layout(40, 8));
        assert!(state.layout_cache.is_some());
        assert_eq!(state.layout_cache.as_ref().unwrap().width, 40);

        state.restore_viewport_snapshot(snap);

        assert_eq!(state.scroll_offset, expected_offset);
        assert_eq!(state.follow_mode, expected_follow);
        assert_eq!(state.follow_preserve_scroll, expected_preserve);
        assert_eq!(state.viewport_height, expected_vh);
        assert_eq!(state.last_width, expected_lw);
        assert_eq!(state.selected, expected_sel);
        assert_eq!(state.current_turn, expected_turn);
        assert_eq!(state.view_mode, expected_mode);
        assert!(state.layout_cache.is_none());

        assert!(state.prepare_layout(W0, H0));
        assert_eq!(state.layout_cache.as_ref().unwrap().width, W0);
    }

    #[test]
    fn restore_invalidates_stale_peek_width_cache_before_full_prepare() {
        let mut state = snapshot_fixture();
        const W0: u16 = 80;
        const W1: u16 = 40;
        const H: u16 = 20;

        assert!(state.prepare_layout(W0, H));
        assert_eq!(state.last_width, W0);
        let snap = state.capture_viewport_snapshot();
        assert_eq!(snap.last_width, W0);

        assert!(state.prepare_layout(W1, H));
        assert_eq!(state.last_width, W1);
        assert_eq!(state.layout_cache.as_ref().unwrap().width, W1);
        let peek_height = state.layout_cache.as_ref().unwrap().entries[1].height;

        state.restore_viewport_snapshot(snap);
        assert_eq!(state.last_width, W0);
        assert!(state.layout_cache.is_none());

        assert!(
            state.prepare_layout(W0, H),
            "restore must force Case 1 full rebuild at restored width"
        );
        let cache = state.layout_cache.as_ref().unwrap();
        assert_eq!(cache.width, W0);
        assert_ne!(
            cache.entries[1].height, peek_height,
            "heights must be recomputed for W0, not left at W1 wrap"
        );
    }

    #[test]
    fn prepare_layout_width_change_is_case1_height_only_is_not() {
        let mut state = snapshot_fixture();
        assert!(state.prepare_layout(80, 20));
        assert!(
            !state.prepare_layout(80, 20),
            "stable WxH with clean cache is Case 3"
        );
        assert!(
            !state.prepare_layout(80, 12),
            "height-only change is not Case 1"
        );
        assert_eq!(state.last_width, 80);
        assert_eq!(state.layout_cache.as_ref().unwrap().width, 80);
        assert!(
            !state.prepare_layout(80, 12),
            "stable width after height-only stays Case 3"
        );
        assert!(state.prepare_layout(50, 12), "width change is Case 1");
        assert_eq!(state.layout_cache.as_ref().unwrap().width, 50);
        assert!(
            !state.prepare_layout(50, 12),
            "stable width after Case 1 is Case 3"
        );
    }

    #[test]
    fn restore_reverts_follow_autoselect_and_current_turn() {
        let mut state = snapshot_fixture();
        state.prepare_layout(80, 20);
        state.follow_mode = false;
        state.set_selected(Some(0));
        assert_eq!(state.current_turn(), Some(0));
        state.set_scroll_offset(2);

        let snap = state.capture_viewport_snapshot();
        assert_eq!(snap.selected, Some(0));
        assert_eq!(snap.current_turn, Some(0));
        assert!(!snap.follow_mode);

        state.enable_follow_mode();
        state.prepare_layout(80, 20);
        assert!(state.is_follow_mode());
        assert_ne!(state.selected(), Some(0));
        assert_eq!(state.current_turn(), Some(1));

        state.restore_viewport_snapshot(snap);
        assert!(!state.is_follow_mode());
        assert_eq!(state.selected(), Some(0));
        assert_eq!(state.current_turn(), Some(0));
        assert_eq!(state.scroll_offset(), 2);
    }
}
