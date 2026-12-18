# Verification: `optimize-session-storage-and-surface-caching`

## 1. Storage, Session Listing, Search & Surface Cache Verification

- **Reusable Maintenance `AgentServer` & Async Session Enumeration**: `RuntimeController` caches a shared lazy `maintenance_server` (closed cleanly on `shutdown()`) and exposes `list_sessions_async` / `search_sessions_async` consumed directly by Pager's `FetchSessionList`, `FetchRoster`, `FetchDashboardSessions`, and `DeepSearchSessions` effects without spawning per-call OS threads, temporary Tokio runtimes, or throwaway `AgentServer` instances.
- **Deduplicated `cwd` Canonicalization**: `list_sessions_via_server` fast-paths exact string matches against raw and canonical `filter_cwd` and caches `dunce::canonicalize` per unique directory ($O(U_{\text{unique\_cwds}})$ instead of $O(N_{\text{sessions}})$).
- **Zero-Allocation Bounded-Parallel Journal Search**: `search_sessions_from_entries` reuses a single line buffer per worker (`BufReader::read_line`), scans bytes with zero-allocation `contains_ascii_case_insensitive`, parses JSON only on lines containing both the needle and `"session:meta"` / `"conversation:main"`, and parallelizes across up to 4 scoped threads when scanning $\ge 4$ candidate journals.
- **Snapshot-First & Companion-Tree-Aware `SKILL_BODY_CACHE` + Lock-Free In-Place Schema Normalization + Main-Context Guard**:
  - `load_cached_skill_body_for_catalog` returns preloaded `skill.body` snapshots immediately before consulting disk, skips `://` virtual paths, and keys `SKILL_BODY_CACHE` on `(path, len, modified_ns, dev, ino, dir_tree_hash, plugin_root, plugin_data)` (`hash_bounded_dirs(&[dir], 3)`), invalidating immediately on both `SKILL.md` atomic replacement and companion-file creation/deletion without touching `SKILL.md`.
  - Built-in tool schema normalization runs lock-free and zero-clone in place via `normalize_schema_const_to_enum(&mut parameters)`.
  - `publish_live_usage_and_goal` skips `read_context_info(session)` on child subagent `usage` events.

## 2. Regression & Adversarial Test Suite Evidence

- `cargo test -p grow-runtime --lib -- presets::tests:: storage::tests:: tools::tests::normalize_schema_const_to_enum_mutates_nested_schemas_in_place`: **16 passed, 0 failed**, including `parallel_search_and_symlink_cwd_filter_preserve_order_and_strip_meta_noise`, `build_skills_surface_caches_by_file_metadata_and_invalidates_on_edit`, `build_skills_surface_honors_preloaded_body_and_invalidates_on_companion_file_changes`, and `normalize_schema_const_to_enum_mutates_nested_schemas_in_place`.
