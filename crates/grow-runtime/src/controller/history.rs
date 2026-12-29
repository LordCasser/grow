//! Indexed transcript pagination, cancelled partial replay, rewind points, timeline catalog, subagents, and snapshots.

use super::*;

pub(super) fn estimate_transcript_message_bytes(msg: &TranscriptMessage) -> usize {
    let tool_bytes: usize = msg
        .tool_calls
        .iter()
        .map(|tc| {
            tc.call_id.len()
                + tc.name.len()
                + tc.result_text.as_ref().map_or(0, String::len)
                + tc.arguments.to_string().len()
                + 64
        })
        .sum();
    msg.text.len()
        + msg.reasoning.as_ref().map_or(0, String::len)
        + tool_bytes
        + 128
}

/// Extract the delegated task prompt from a Schema v7 `role: "event"` `delegation_assigned` record.
pub(super) fn extract_delegation_assigned_prompt(msg: &Value) -> Option<String> {
    if msg.get("role").and_then(Value::as_str) != Some("event")
        || msg.get("event").and_then(Value::as_str) != Some("delegation_assigned")
    {
        return None;
    }
    let raw = msg.get("content").and_then(Value::as_str)?;
    let parsed: Value = serde_json::from_str(raw).ok()?;
    parsed
        .get("prompt")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
}

pub(super) fn transcript_tool_result(
    message: &Value,
    gate: Option<&LiveToolGateState>,
) -> (Option<String>, bool) {
    let mut content = extract_message_text(message).unwrap_or_default();
    let failed = message["isError"].as_bool().unwrap_or(false);
    if failed
        && let Some(gate) = gate
        && let Some(call_ref) = message["callRef"].as_str()
        && let Some(error) = gate.get_call_io(call_ref).error
        && let Ok(mut receipt) = serde_json::from_str::<Value>(&content)
        && let Some(reason) = host_tool_message(&receipt, &error)
    {
        receipt["error"]["message"] = reason.clone();
        content = receipt.to_string();
    }
    (Some(content), failed)
}

/// Pair only the selected calls by Solaris callRef. Providers can reuse a
/// callId across steps, including a failed call and its successful retry.
pub(super) fn convert_raw_positions_to_transcript(
    raw_msgs: &[Value],
    positions: &[usize],
    conversation_id: &str,
    gate: Option<&LiveToolGateState>,
) -> Vec<TranscriptMessage> {
    let tool_results: std::collections::HashMap<_, _> = raw_msgs
        .iter()
        .filter(|m| m["role"] == "tool")
        .filter_map(|m| Some((m["callRef"].as_str()?, m)))
        .collect();

    positions
        .iter()
        .map(|&pos| {
            let m = &raw_msgs[pos];
            let (role, text) = if conversation_id != "main"
                && let Some(delegated_prompt) = extract_delegation_assigned_prompt(m)
            {
                ("user".to_owned(), delegated_prompt)
            } else {
                (
                    m["role"].as_str().unwrap_or("user").to_owned(),
                    extract_message_text(m).unwrap_or_default(),
                )
            };
            let reasoning = extract_message_reasoning(m);
            let images_count = m
                .get("parts")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter(|p| p["type"].as_str() == Some("image"))
                        .count()
                })
                .unwrap_or(0);
            let tool_calls = m
                .get("toolCalls")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .map(|tc| {
                            let call_id = tc["id"].as_str().unwrap_or_default().to_owned();
                            let (res_txt, is_err) = tc["callRef"]
                                .as_str()
                                .and_then(|key| tool_results.get(key))
                                .map(|m| transcript_tool_result(m, gate))
                                .unwrap_or_default();
                            TranscriptToolCall {
                                call_id,
                                name: tc["name"].as_str().unwrap_or_default().to_owned(),
                                arguments: tc.get("arguments").cloned().unwrap_or(Value::Null),
                                result_text: res_txt,
                                is_error: is_err,
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            TranscriptMessage {
                index: m.get("index").and_then(Value::as_u64).unwrap_or(pos as u64),
                role,
                text,
                reasoning,
                images_count,
                tool_calls,
                synthetic: false,
                created_at: m
                    .get("createdAt")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            }
        })
        .collect()
}

pub(crate) trait IndexedHistoryReader {
    fn messages_page(&self, options: MessagesPageOptions) -> solaris_agent::Result<MessagesPage>;
    fn message_summaries(
        &self,
        options: MessageSummariesOptions,
    ) -> solaris_agent::Result<MessageSummaryPage>;
    fn artifact_source(
        &self,
        artifact_ref: &str,
        branch_id: Option<&str>,
    ) -> solaris_agent::Result<Option<ArtifactSource>>;
    fn tool_facts_by_refs(
        &self,
        call_refs: &[&str],
        options: ToolFactsByRefsOptions,
    ) -> solaris_agent::Result<ToolFactsByRefsResult>;
    fn turns(&self, conversation_id: &str) -> solaris_agent::Result<Vec<Value>>;
}

impl IndexedHistoryReader for Session {
    fn messages_page(&self, options: MessagesPageOptions) -> solaris_agent::Result<MessagesPage> {
        Session::messages_page(self, options)
    }

    fn message_summaries(
        &self,
        options: MessageSummariesOptions,
    ) -> solaris_agent::Result<MessageSummaryPage> {
        Session::message_summaries(self, options)
    }

    fn artifact_source(
        &self,
        artifact_ref: &str,
        branch_id: Option<&str>,
    ) -> solaris_agent::Result<Option<ArtifactSource>> {
        Session::artifact_source(self, artifact_ref, branch_id)
    }

    fn tool_facts_by_refs(
        &self,
        call_refs: &[&str],
        options: ToolFactsByRefsOptions,
    ) -> solaris_agent::Result<ToolFactsByRefsResult> {
        Session::tool_facts_by_refs(self, call_refs, options)
    }

    fn turns(&self, conversation_id: &str) -> solaris_agent::Result<Vec<Value>> {
        Session::turns(self, Some(conversation_id))
    }
}

impl IndexedHistoryReader for SessionInspector {
    fn messages_page(&self, options: MessagesPageOptions) -> solaris_agent::Result<MessagesPage> {
        SessionInspector::messages_page(self, options)
    }

    fn message_summaries(
        &self,
        options: MessageSummariesOptions,
    ) -> solaris_agent::Result<MessageSummaryPage> {
        SessionInspector::message_summaries(self, options)
    }

    fn artifact_source(
        &self,
        artifact_ref: &str,
        branch_id: Option<&str>,
    ) -> solaris_agent::Result<Option<ArtifactSource>> {
        SessionInspector::artifact_source(self, artifact_ref, branch_id)
    }

    fn tool_facts_by_refs(
        &self,
        call_refs: &[&str],
        options: ToolFactsByRefsOptions,
    ) -> solaris_agent::Result<ToolFactsByRefsResult> {
        SessionInspector::tool_facts_by_refs(self, call_refs, options)
    }

    fn turns(&self, conversation_id: &str) -> solaris_agent::Result<Vec<Value>> {
        SessionInspector::turns(self, Some(conversation_id), None)
    }
}

/// Extract display-only `TurnPartialOutput` messages from Solaris v1.5.0 cancelled turns,
/// preserving ordered `PartialOutputBlock` segments (`Reasoning` / `Text`) and their physical
/// `afterMessageIndex` anchor without ever writing synthetic `StoredMessage` records.
pub(super) fn collect_cancelled_partial_outputs<R: IndexedHistoryReader>(
    reader: &R,
    conversation_id: &str,
) -> Vec<(Option<u64>, Vec<TranscriptMessage>)> {
    let turns = match reader.turns(conversation_id) {
        Ok(t) => t,
        Err(_) => return Vec::new(),
    };
    let mut out = Vec::new();
    for turn in turns {
        if turn.get("status").and_then(Value::as_str) != Some("cancelled") {
            continue;
        }
        let Some(po_val) = turn.get("partialOutput").filter(|v| !v.is_null()) else {
            continue;
        };
        let Some(po) = TurnPartialOutput::from_json(po_val) else {
            continue;
        };
        let created_at = turn
            .get("completedAt")
            .or_else(|| turn.get("updatedAt"))
            .or_else(|| turn.get("createdAt"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let anchor_idx = po.after_message_index.unwrap_or(0);
        let mut rendered_msgs = Vec::new();
        let mut pending_reasoning = String::new();
        let mut pending_text = String::new();
        let flush_segment = |msgs: &mut Vec<TranscriptMessage>,
                             reasoning_buf: &mut String,
                             text_buf: &mut String| {
            if reasoning_buf.is_empty() && text_buf.is_empty() {
                return;
            }
            let reasoning = (!reasoning_buf.is_empty()).then(|| std::mem::take(reasoning_buf));
            let text = std::mem::take(text_buf);
            msgs.push(TranscriptMessage {
                index: anchor_idx,
                role: "assistant".to_owned(),
                text,
                reasoning,
                images_count: 0,
                tool_calls: Vec::new(),
                synthetic: true,
                created_at: created_at.clone(),
            });
        };
        for block in &po.blocks {
            match block {
                PartialOutputBlock::Reasoning { text } => {
                    if !pending_text.is_empty() {
                        flush_segment(&mut rendered_msgs, &mut pending_reasoning, &mut pending_text);
                    }
                    pending_reasoning.push_str(text);
                }
                PartialOutputBlock::Text { text } => {
                    pending_text.push_str(text);
                }
            }
        }
        flush_segment(&mut rendered_msgs, &mut pending_reasoning, &mut pending_text);
        if po.truncated
            && let Some(last_seg) = rendered_msgs.last_mut()
        {
            const TRUNCATED_SUFFIX: &str = "\n\n… [partial output truncated]";
            if !last_seg.text.is_empty() {
                last_seg.text.push_str(TRUNCATED_SUFFIX);
            } else if let Some(ref mut r) = last_seg.reasoning {
                r.push_str(TRUNCATED_SUFFIX);
            }
        }
        if !rendered_msgs.is_empty() {
            out.push((po.after_message_index, rendered_msgs));
        }
    }
    out
}

/// Interleave display-only cancelled-turn partial outputs into a hydrated transcript window
/// `[window_lo, window_hi_exclusive)` using `afterMessageIndex` causal anchors.
pub(super) fn interleave_cancelled_partials(
    messages: &mut Vec<TranscriptMessage>,
    partials: &[(Option<u64>, Vec<TranscriptMessage>)],
    window_lo: Option<u64>,
    window_hi_exclusive: Option<u64>,
    includes_conv_start: bool,
) {
    if partials.is_empty() {
        return;
    }
    let mut leading_insert_pos = 0usize;
    for (anchor, items) in partials {
        match anchor {
            None => {
                if !includes_conv_start {
                    continue;
                }
                for item in items {
                    messages.insert(leading_insert_pos, item.clone());
                    leading_insert_pos += 1;
                }
            }
            Some(after_idx) => {
                let in_lo = window_lo.is_none_or(|lo| *after_idx >= lo);
                let in_hi = window_hi_exclusive.is_none_or(|hi| *after_idx < hi);
                if !in_lo || !in_hi {
                    continue;
                }
                let pos = messages.partition_point(|m| m.index <= *after_idx);
                for (offset, item) in items.iter().enumerate() {
                    messages.insert(pos + offset, item.clone());
                }
            }
        }
    }
}

pub(super) const NON_TOOL_ROLES: [&str; 3] = ["user", "assistant", "system"];
pub(super) const NON_TOOL_ROLES_WITH_EVENT: [&str; 4] = ["user", "assistant", "system", "event"];
pub(super) const MESSAGES_PAGE_CHUNK: usize = 500;
pub(super) const SUMMARIES_PAGE_CHUNK: usize = 1000;

pub(super) fn collect_message_summaries<R: IndexedHistoryReader>(
    reader: &R,
    conversation_id: &str,
    roles: &[&str],
    max_preview_chars: usize,
) -> anyhow::Result<Vec<MessageSummary>> {
    let mut out = Vec::new();
    let mut cursor = 0usize;
    loop {
        let opts = MessageSummariesOptions::new()
            .with_conversation_id(conversation_id)
            .with_roles(roles.iter().copied())
            .with_cursor(cursor)
            .with_limit(SUMMARIES_PAGE_CHUNK)
            .with_max_preview_chars(max_preview_chars);
        let page = match reader.message_summaries(opts) {
            Ok(p) => p,
            Err(err) if err.code == "conversation-not-found" => return Ok(Vec::new()),
            Err(err) => {
                return Err(anyhow::anyhow!(
                    "message_summaries({conversation_id}) failed ({}): {err}",
                    err.code
                ));
            }
        };
        out.extend(page.items);
        match page.next_cursor {
            Some(next) if next > cursor => cursor = next,
            _ => break,
        }
    }
    Ok(out)
}

pub(super) fn fetch_raw_index_range<R: IndexedHistoryReader>(
    reader: &R,
    conversation_id: &str,
    fetch_lo: u64,
    fetch_hi: Option<u64>,
) -> anyhow::Result<Vec<Value>> {
    let mut out = Vec::new();
    let mut next_inclusive = fetch_lo;
    loop {
        let page_res = if next_inclusive == 0 {
            let after = match fetch_hi {
                Some(hi) => usize::try_from(hi)
                    .unwrap_or(MESSAGES_PAGE_CHUNK)
                    .min(MESSAGES_PAGE_CHUNK),
                None => MESSAGES_PAGE_CHUNK,
            };
            reader.messages_page(
                MessagesPageOptions::around(0, 0, after).with_conversation_id(conversation_id),
            )
        } else {
            let limit = match fetch_hi {
                Some(hi) if hi >= next_inclusive => usize::try_from(hi - next_inclusive + 1)
                    .unwrap_or(MESSAGES_PAGE_CHUNK)
                    .min(MESSAGES_PAGE_CHUNK),
                Some(_) => break,
                None => MESSAGES_PAGE_CHUNK,
            };
            reader.messages_page(
                MessagesPageOptions::after(next_inclusive - 1, limit)
                    .with_conversation_id(conversation_id),
            )
        };
        let page = match page_res {
            Ok(p) => p,
            Err(err) if err.code == "conversation-not-found" => return Ok(Vec::new()),
            Err(err) => {
                return Err(anyhow::anyhow!(
                    "messages_page({conversation_id}) failed ({}): {err}",
                    err.code
                ));
            }
        };
        if page.items.is_empty() {
            break;
        }
        let mut last_idx = None;
        let mut reached_hi = false;
        for item in page.items {
            let idx = item["index"].as_u64().unwrap_or(next_inclusive);
            if let Some(hi) = fetch_hi
                && idx > hi
            {
                reached_hi = true;
                break;
            }
            last_idx = Some(idx);
            out.push(item);
        }
        if reached_hi || !page.has_newer {
            break;
        }
        let Some(last) = last_idx else {
            break;
        };
        if fetch_hi.is_some_and(|hi| last >= hi) {
            break;
        }
        next_inclusive = last + 1;
    }
    Ok(out)
}

pub(super) fn trim_window_for_budget(
    query: HistoryPageQuery,
    sizes: &[usize],
    budget: usize,
    start: usize,
    anchor_pos: Option<usize>,
) -> (usize, usize) {
    if sizes.len() <= 1 {
        return (0, sizes.len());
    }
    let mut total_bytes: usize = sizes.iter().sum();
    let mut local_start = 0usize;
    let mut local_end = sizes.len();
    match query {
        HistoryPageQuery::Latest { .. } | HistoryPageQuery::Before { .. } => {
            while total_bytes > budget && local_end - local_start > 1 {
                total_bytes = total_bytes.saturating_sub(sizes[local_start]);
                local_start += 1;
            }
        }
        HistoryPageQuery::After { .. } => {
            while total_bytes > budget && local_end - local_start > 1 {
                local_end -= 1;
                total_bytes = total_bytes.saturating_sub(sizes[local_end]);
            }
        }
        HistoryPageQuery::Around { .. } => {
            let local_anchor = anchor_pos.unwrap_or(start).saturating_sub(start);
            while total_bytes > budget && local_end - local_start > 1 {
                let left_dist = local_anchor.saturating_sub(local_start);
                let right_dist = local_end.saturating_sub(1).saturating_sub(local_anchor);
                if right_dist >= left_dist && local_end - 1 > local_anchor {
                    local_end -= 1;
                    total_bytes = total_bytes.saturating_sub(sizes[local_end]);
                } else if local_start < local_anchor {
                    total_bytes = total_bytes.saturating_sub(sizes[local_start]);
                    local_start += 1;
                } else {
                    break;
                }
            }
        }
    }
    (local_start, local_end)
}

pub(super) fn read_messages_page_indexed<R: IndexedHistoryReader>(
    reader: &R,
    session_id: &str,
    conversation_id: &str,
    query: HistoryPageQuery,
    max_bytes: Option<usize>,
    gate: Option<&LiveToolGateState>,
) -> anyhow::Result<HistoryPage> {
    let roles: &[&str] = if conversation_id == "main" {
        &NON_TOOL_ROLES
    } else {
        &NON_TOOL_ROLES_WITH_EVENT
    };
    let mut non_tool = collect_message_summaries(reader, conversation_id, roles, 0)?;
    if conversation_id != "main" {
        non_tool.retain(|s| s.role != "event" || s.event.as_deref() == Some("delegation_assigned"));
    }
    let partials = collect_cancelled_partial_outputs(reader, conversation_id);
    let partial_count: usize = partials.iter().map(|(_, items)| items.len()).sum();
    let total_messages = non_tool.len();
    if total_messages == 0 {
        let only_partials: Vec<TranscriptMessage> = partials
            .into_iter()
            .flat_map(|(_, items)| items)
            .collect();
        let total_p = only_partials.len();
        if total_p == 0 {
            return Ok(HistoryPage {
                session_id: session_id.to_owned(),
                conversation_id: conversation_id.to_owned(),
                messages: Vec::new(),
                total_messages: 0,
                oldest_index: None,
                newest_index: None,
                has_older: false,
                has_newer: false,
            });
        }
        let (mut p_start, mut p_end, p_anchor) = match query {
            HistoryPageQuery::Latest { limit } => {
                let take = limit.max(1).min(total_p);
                (total_p - take, total_p, None)
            }
            HistoryPageQuery::Before { before_index, limit } => {
                if before_index == 0 {
                    (0, 0, None)
                } else {
                    let take = limit.max(1).min(total_p);
                    (total_p - take, total_p, None)
                }
            }
            HistoryPageQuery::After { .. } => (total_p, total_p, None),
            HistoryPageQuery::Around { after, .. } => (0, (1 + after).min(total_p), Some(0)),
        };
        if p_start >= p_end {
            return Ok(HistoryPage {
                session_id: session_id.to_owned(),
                conversation_id: conversation_id.to_owned(),
                messages: Vec::new(),
                total_messages: total_p,
                oldest_index: None,
                newest_index: None,
                has_older: p_start > 0,
                has_newer: p_end < total_p,
            });
        }
        let mut slice: Vec<TranscriptMessage> = only_partials[p_start..p_end].to_vec();
        if let Some(budget) = max_bytes
            && slice.len() > 1
        {
            let sizes: Vec<usize> = slice.iter().map(estimate_transcript_message_bytes).collect();
            let (ls, le) = trim_window_for_budget(query, &sizes, budget, p_start, p_anchor);
            p_start += ls;
            p_end = p_start + (le - ls);
            slice = slice.drain(ls..le).collect();
        }
        return Ok(HistoryPage {
            session_id: session_id.to_owned(),
            conversation_id: conversation_id.to_owned(),
            messages: slice,
            total_messages: total_p,
            oldest_index: Some(0),
            newest_index: Some(0),
            has_older: p_start > 0,
            has_newer: p_end < total_p,
        });
    }

    let (mut start, mut end, anchor_pos) = match query {
        HistoryPageQuery::Latest { limit } => {
            let take = limit.max(1).min(total_messages);
            (total_messages - take, total_messages, None)
        }
        HistoryPageQuery::Before {
            before_index,
            limit,
        } => {
            let end = non_tool.partition_point(|s| s.index < before_index);
            let take = limit.max(1).min(end);
            (end - take, end, None)
        }
        HistoryPageQuery::After { after_index, limit } => {
            let start = non_tool.partition_point(|s| s.index <= after_index);
            let take = limit.max(1).min(total_messages.saturating_sub(start));
            (start, start + take, None)
        }
        HistoryPageQuery::Around {
            target_index,
            before,
            after,
        } => {
            let anchor = non_tool
                .partition_point(|s| s.index < target_index)
                .min(total_messages - 1);
            let start = anchor.saturating_sub(before);
            let end = (anchor + 1 + after).min(total_messages);
            (start, end, Some(anchor))
        }
    };

    if start >= end {
        return Ok(HistoryPage {
            session_id: session_id.to_owned(),
            conversation_id: conversation_id.to_owned(),
            messages: Vec::new(),
            total_messages,
            oldest_index: None,
            newest_index: None,
            has_older: start > 0,
            has_newer: end < total_messages,
        });
    }

    // Conservative lower-bound pre-trim (`content_bytes + 128 <= estimate_transcript_message_bytes`)
    // avoids `pread`ing giant text messages that are guaranteed to overflow `max_bytes`.
    if let Some(budget) = max_bytes
        && end - start > 1
    {
        let lower_bounds: Vec<usize> = non_tool[start..end]
            .iter()
            .map(|s| s.content_bytes.saturating_add(128))
            .collect();
        let (local_start, local_end) =
            trim_window_for_budget(query, &lower_bounds, budget, start, anchor_pos);
        start += local_start;
        end = start + (local_end - local_start);
    }

    let fetch_lo = non_tool[start].index;
    let fetch_hi = if non_tool[end - 1].has_tool_calls {
        non_tool
            .get(end)
            .map(|next| next.index.saturating_sub(1))
    } else {
        Some(non_tool[end - 1].index)
    };
    let raw_msgs = fetch_raw_index_range(reader, conversation_id, fetch_lo, fetch_hi)?;

    let selected_indices: HashSet<u64> = non_tool[start..end].iter().map(|s| s.index).collect();
    let positions: Vec<usize> = raw_msgs
        .iter()
        .enumerate()
        .filter(|(_, m)| {
            m["role"].as_str() != Some("tool")
                && m.get("index")
                    .and_then(Value::as_u64)
                    .is_some_and(|idx| selected_indices.contains(&idx))
        })
        .map(|(pos, _)| pos)
        .collect();
    let mut messages =
        convert_raw_positions_to_transcript(&raw_msgs, &positions, conversation_id, gate);
    enrich_transcript_read_artifacts(reader, &mut messages);

    // Interleave cancelled-turn partial outputs BEFORE final `max_bytes` budget trimming so
    // multi-KiB `TurnPartialOutput` blocks are strictly bounded by `max_bytes`, while keeping
    // `oldest_index` / `newest_index` anchored to real non-synthetic `StoredMessage` indices.
    let pre_trim_oldest = messages.first().map(|m| m.index);
    let includes_start = start == 0;
    let window_lo = if includes_start {
        Some(0)
    } else {
        pre_trim_oldest
    };
    let window_hi_exclusive = non_tool.get(end).map(|s| s.index);
    let target_anchor_msg_idx = anchor_pos.and_then(|ap| non_tool.get(ap).map(|s| s.index));
    interleave_cancelled_partials(
        &mut messages,
        &partials,
        window_lo,
        window_hi_exclusive,
        includes_start,
    );

    let mut trimmed_partial_left = false;
    let mut trimmed_partial_right = false;
    if let Some(budget) = max_bytes
        && messages.len() > 1
    {
        let sizes: Vec<usize> = messages.iter().map(estimate_transcript_message_bytes).collect();
        let merged_anchor = target_anchor_msg_idx.and_then(|t_idx| {
            messages
                .iter()
                .position(|m| !m.synthetic && m.index == t_idx)
        });
        let (local_start, local_end) =
            trim_window_for_budget(query, &sizes, budget, 0, merged_anchor);
        let dropped_real_left = messages[..local_start]
            .iter()
            .filter(|m| !m.synthetic)
            .count();
        let dropped_real_right = messages[local_end..]
            .iter()
            .filter(|m| !m.synthetic)
            .count();
        trimmed_partial_left = local_start > 0 && dropped_real_left == 0;
        trimmed_partial_right = local_end < messages.len() && dropped_real_right == 0;
        start += dropped_real_left;
        end = end.saturating_sub(dropped_real_right);
        messages = messages.drain(local_start..local_end).collect();
    }

    let oldest_index = messages
        .iter()
        .find(|m| !(m.role == "assistant" && m.synthetic))
        .or_else(|| messages.first())
        .map(|m| m.index);
    let newest_index = messages
        .iter()
        .rev()
        .find(|m| !(m.role == "assistant" && m.synthetic))
        .or_else(|| messages.last())
        .map(|m| m.index);
    Ok(HistoryPage {
        session_id: session_id.to_owned(),
        conversation_id: conversation_id.to_owned(),
        messages,
        total_messages: total_messages + partial_count,
        oldest_index,
        newest_index,
        has_older: start > 0 || trimmed_partial_left,
        has_newer: end < total_messages || trimmed_partial_right,
    })
}

pub(super) fn single_line_preview(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut last_ws = true;
    let mut count = 0usize;
    for ch in raw.chars() {
        let is_ws = ch.is_whitespace();
        if is_ws {
            if !last_ws && count < max_chars {
                out.push(' ');
                count += 1;
            }
            last_ws = true;
        } else {
            if count >= max_chars {
                out.push('…');
                break;
            }
            out.push(ch);
            count += 1;
            last_ws = false;
        }
    }
    out.trim_end().to_owned()
}

pub(super) fn point_before_request<'a>(points: &'a [Value], request_id: &str) -> Option<&'a Value> {
    let (node, seq, _) = parse_prompt_request_id(request_id)?;
    // Fork preserves node IDs but may renumber commit sequences. An unmarked
    // head (e.g. an override) falls back to its preceding safe boundary.
    let end = points.partition_point(|p| p["seq"].as_u64().is_some_and(|n| n <= seq));
    let by_seq = points[..end].last();
    if by_seq.is_some_and(|p| p["nodeId"].as_str() == Some(node)) {
        return by_seq;
    }
    points
        .iter()
        .find(|p| p["nodeId"].as_str() == Some(node))
        .or(by_seq)
}

pub(crate) fn rewind_point_before_request(
    session: &Session,
    request_id: &str,
) -> anyhow::Result<String> {
    point_before_request(&session.safe_points(None)?, request_id)
        .and_then(|point| point["pointId"].as_str())
        .map(str::to_owned)
        .ok_or_else(|| anyhow::anyhow!("No safe point before the submitted turn"))
}

pub(super) fn read_rewind_points(session: &Session) -> anyhow::Result<Vec<RewindPointInfo>> {
    let timeline = session.list_safe_points(None, None, 0)?;
    let branch = timeline["branch"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("Missing branch"))?;
    let head = timeline["head"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("Missing branch head"))?;
    let points = timeline["items"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("Missing safe points"))?;
    let turns = session.turns(Some("main"))?;
    let requests: BTreeMap<_, _> = turns
        .iter()
        .filter_map(|turn| Some((turn["turnId"].as_str()?, turn["requestId"].as_str()?)))
        .collect();
    let mut seen = HashSet::new();
    let prompts: Vec<_> = collect_message_summaries(session, "main", &["user"], 256)?
        .into_iter()
        .filter(|msg| {
            msg.turn_id
                .as_ref()
                .is_some_and(|id| seen.insert(id.clone()))
        })
        .collect();
    // Plain histories created before Grow recorded the head have the start
    // boundary, one point per completed turn and no extra control-only points.
    let plain = points.len() == prompts.len() + 1;
    let mut choices = Vec::with_capacity(prompts.len());
    let mut used = HashSet::new();
    for (prompt_index, msg) in prompts.into_iter().enumerate() {
        let id = msg.turn_id.as_deref().and_then(|tid| requests.get(tid));
        let point = id
            .and_then(|rid| point_before_request(points, rid))
            .or_else(|| {
                if plain {
                    points.get(prompt_index)
                } else {
                    None
                }
            });
        let Some(point_id) = point.and_then(|p| p["pointId"].as_str()) else {
            continue;
        };
        if !used.insert(point_id) {
            continue;
        }
        choices.push(RewindPointInfo {
            prompt_index,
            message_index: msg.index,
            point_id: point_id.to_owned(),
            branch_id: branch.to_owned(),
            head: head.to_owned(),
            created_at: msg.created_at.unwrap_or_default(),
            prompt_preview: Some(single_line_preview(&msg.preview, 160)),
        });
    }
    Ok(choices)
}

pub(super) fn read_timeline_catalog_indexed<R: IndexedHistoryReader>(
    reader: &R,
    conversation_id: &str,
) -> anyhow::Result<Vec<TimelineCatalogEntry>> {
    let roles: &[&str] = if conversation_id == "main" {
        &["user"]
    } else {
        &["user", "event"]
    };
    let summaries = collect_message_summaries(reader, conversation_id, roles, 256)?;
    let mut entries = Vec::with_capacity(summaries.len());
    for s in summaries {
        let preview = if s.role == "event" {
            if s.event.as_deref() != Some("delegation_assigned") {
                continue;
            }
            let prompt = reader
                .messages_page(
                    MessagesPageOptions::around(s.index, 0, 0)
                        .with_conversation_id(conversation_id),
                )
                .ok()
                .and_then(|page| {
                    page.items
                        .into_iter()
                        .find(|m| m["index"].as_u64() == Some(s.index))
                        .and_then(|m| extract_delegation_assigned_prompt(&m))
                });
            let Some(prompt) = prompt else {
                continue;
            };
            single_line_preview(&prompt, 160)
        } else {
            let mut p = single_line_preview(&s.preview, 160);
            if s.content_bytes > s.preview.len() && !p.ends_with('…') {
                p.push('…');
            }
            p
        };
        let ordinal = entries.len() as u64;
        entries.push(TimelineCatalogEntry {
            ordinal,
            message_index: s.index,
            preview,
            created_at: s.created_at,
        });
    }
    Ok(entries)
}

pub(super) fn read_prompt_history_indexed<R: IndexedHistoryReader>(
    reader: &R,
) -> anyhow::Result<Vec<String>> {
    let summaries = collect_message_summaries(reader, "main", &["user"], 512)?;
    let mut prompts = Vec::with_capacity(summaries.len());
    for s in summaries {
        if s.content_bytes == 0 {
            continue;
        }
        let full_text = if s.preview.len() == s.content_bytes {
            s.preview
        } else {
            let page = reader
                .messages_page(MessagesPageOptions::around(s.index, 0, 0).with_conversation_id("main"))
                .map_err(|e| anyhow::anyhow!("read prompt at index {} failed ({}): {e}", s.index, e.code))?;
            page.items
                .into_iter()
                .find(|m| m["index"].as_u64() == Some(s.index))
                .and_then(|m| m["content"].as_str().map(str::to_owned))
                .unwrap_or(s.preview)
        };
        let trimmed = full_text.trim();
        if !trimmed.is_empty() {
            prompts.push(trimmed.to_owned());
        }
    }
    Ok(prompts)
}

pub(crate) fn read_all_messages_with_last_model_indexed<R: IndexedHistoryReader>(
    reader: &R,
    conversation_id: &str,
    gate: Option<&LiveToolGateState>,
) -> anyhow::Result<(Vec<TranscriptMessage>, Option<String>)> {
    let raw_msgs = fetch_raw_index_range(reader, conversation_id, 0, None)?;
    let last_model = raw_msgs
        .iter()
        .rev()
        .find_map(|m| {
            m.get("model")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        });
    let positions: Vec<usize> = raw_msgs
        .iter()
        .enumerate()
        .filter(|(_, m)| {
            matches!(m["role"].as_str(), Some("user" | "assistant" | "system"))
                || (conversation_id != "main" && extract_delegation_assigned_prompt(m).is_some())
        })
        .map(|(idx, _)| idx)
        .collect();
    let mut messages =
        convert_raw_positions_to_transcript(&raw_msgs, &positions, conversation_id, gate);
    enrich_transcript_read_artifacts(reader, &mut messages);
    let partials = collect_cancelled_partial_outputs(reader, conversation_id);
    interleave_cancelled_partials(&mut messages, &partials, None, None, true);
    Ok((messages, last_model))
}

pub(super) fn subagent_description_from_prompt(prompt: &str) -> Option<String> {
    if let Some(explicit) = extract_explicit_child_title(prompt) {
        return Some(explicit);
    }
    let source = crate::sideband::title_source_text(prompt);
    let cleaned = source.trim_start_matches(|c: char| c.is_whitespace() || c == '#');
    let cleaned = cleaned
        .strip_prefix("- ")
        .or_else(|| cleaned.strip_prefix("* "))
        .unwrap_or(cleaned);
    let preview = single_line_preview(cleaned, 120);
    (!preview.is_empty()).then_some(preview)
}

pub(super) fn extract_message_reasoning(msg: &Value) -> Option<String> {
    if let Some(s) = msg
        .get("thinking")
        .or_else(|| msg.get("reasoning"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return Some(s.to_owned());
    }
    if let Some(blocks) = msg.get("blocks").and_then(Value::as_array) {
        let parts: Vec<&str> = blocks
            .iter()
            .filter(|b| {
                matches!(
                    b.get("type").and_then(Value::as_str),
                    Some("reasoning" | "thinking")
                )
            })
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .filter(|s| !s.is_empty())
            .collect();
        if !parts.is_empty() {
            return Some(parts.join("\n"));
        }
    }
    None
}

pub(super) fn extract_message_text(msg: &Value) -> Option<String> {
    if let Some(parts) = msg.get("parts").and_then(Value::as_array) {
        let texts: Vec<&str> = parts
            .iter()
            .filter(|p| matches!(p.get("type").and_then(Value::as_str), Some("text") | None))
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .filter(|s| !s.is_empty() && !is_synthetic_skill_information_block(s))
            .collect();
        if !texts.is_empty() {
            return Some(texts.join("\n"));
        }
    }
    match msg.get("content") {
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.clone()),
        Some(Value::Array(arr)) => {
            let texts: Vec<&str> = arr
                .iter()
                .filter_map(|item| item.get("text").and_then(Value::as_str))
                .filter(|s| !s.is_empty() && !is_synthetic_skill_information_block(s))
                .collect();
            (!texts.is_empty()).then(|| texts.join("\n"))
        }
        _ => None,
    }
}

pub(super) fn read_conversation_initial_user_prompt(session: &Session, conversation_id: &str) -> Option<String> {
    let page = session
        .messages_page(MessagesPageOptions::around(0, 0, 4).with_conversation_id(conversation_id))
        .ok()?;
    page.items.iter().find_map(|m| {
        if m.get("role").and_then(Value::as_str) == Some("user") {
            extract_message_text(m).filter(|s| !s.trim().is_empty())
        } else {
            extract_delegation_assigned_prompt(m)
        }
    })
}

pub(super) fn build_subagent_entry_from_conv(
    session: &Session,
    gate: &LiveToolGateState,
    c: &Value,
    include_todos: bool,
) -> SubagentEntry {
    let cid = c["conversationId"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let activity = session.activity(Some(&cid)).ok();
    let phase = activity
        .as_ref()
        .and_then(|a| a.get("phase").and_then(Value::as_str))
        .map(str::to_owned);
    let (task_board_rev, board_headline, todos) = session
        .task_board(Some(&cid))
        .ok()
        .flatten()
        .map(|b| {
            if include_todos {
                parse_task_board_items(&b)
            } else {
                let rev = b.get("rev").and_then(Value::as_u64);
                let headline = b
                    .get("activeHeadline")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                (rev, headline, Vec::new())
            }
        })
        .unwrap_or((None, None, Vec::new()));
    let sub_headline = board_headline.or_else(|| {
        activity
            .as_ref()
            .and_then(|a| {
                a.pointer("/activeHeadline")
                    .or_else(|| a.pointer("/taskBoard/activeHeadline"))
                    .and_then(Value::as_str)
            })
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    });
    let profile_id = c
        .pointer("/metadata/agentName")
        .or_else(|| c.get("profileKey"))
        .or_else(|| c.get("profileId"))
        .or_else(|| c.pointer("/metadata/profileId"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let model = c
        .pointer("/activeBinding/model")
        .or_else(|| c.pointer("/binding/model"))
        .or_else(|| c.pointer("/metadata/model"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let effort = c
        .pointer("/activeBinding/effort")
        .or_else(|| c.pointer("/binding/effort"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let initial_prompt = read_conversation_initial_user_prompt(session, &cid);
    let explicit_desc = gate
        .get_child_title(&cid)
        .or_else(|| {
            c.pointer("/metadata/title")
                .or_else(|| c.pointer("/metadata/description"))
                .or_else(|| c.get("title"))
                .or_else(|| c.get("description"))
                .and_then(Value::as_str)
                .map(|s| single_line_preview(s, 120))
                .filter(|s| !s.is_empty())
        });
    let description = explicit_desc
        .or_else(|| {
            initial_prompt
                .as_deref()
                .and_then(subagent_description_from_prompt)
        })
        .or_else(|| sub_headline.clone());

    SubagentEntry {
        conversation_id: cid,
        parent_id: c.get("parentId").and_then(Value::as_str).map(str::to_owned),
        profile_id,
        lifecycle: c["lifecycle"].as_str().unwrap_or("idle").to_owned(),
        phase,
        worktree_path: c
            .pointer("/metadata/cwd")
            .and_then(Value::as_str)
            .map(str::to_owned),
        active_headline: sub_headline,
        description,
        initial_prompt,
        model,
        effort,
        task_board_rev,
        todos,
    }
}

pub(super) fn build_subagent_entry_by_id(
    session: &Arc<Session>,
    gate: &LiveToolGateState,
    cid: &str,
    include_todos: bool,
) -> Option<SubagentEntry> {
    let conv = session
        .conversations()
        .list()
        .ok()?
        .into_iter()
        .find(|c| c.get("conversationId").and_then(Value::as_str) == Some(cid))?;
    Some(build_subagent_entry_from_conv(
        session,
        gate,
        &conv,
        include_todos,
    ))
}

pub(super) fn read_history_meta_indexed<R: IndexedHistoryReader>(
    reader: &R,
    conversation_id: &str,
) -> HistoryMeta {
    let first = match reader.message_summaries(
        MessageSummariesOptions::new()
            .with_conversation_id(conversation_id)
            .with_roles(NON_TOOL_ROLES)
            .with_cursor(0)
            .with_limit(SUMMARIES_PAGE_CHUNK)
            .with_max_preview_chars(0),
    ) {
        Ok(p) => p,
        Err(_) => return HistoryMeta::default(),
    };
    let partial_count: usize = collect_cancelled_partial_outputs(reader, conversation_id)
        .iter()
        .map(|(_, items)| items.len())
        .sum();
    let total_messages = first.total_matching;
    if total_messages == 0 {
        if partial_count == 0 {
            return HistoryMeta::default();
        }
        return HistoryMeta {
            total_messages: partial_count,
            total_turns: 0,
            latest_index: Some(0),
        };
    }
    if first.next_cursor.is_none() {
        let total_turns = first
            .items
            .iter()
            .filter(|s| s.role == "user")
            .count();
        let latest_index = first.items.last().map(|s| s.index);
        return HistoryMeta {
            total_messages: total_messages + partial_count,
            total_turns,
            latest_index,
        };
    }

    let latest_index = reader
        .message_summaries(
            MessageSummariesOptions::new()
                .with_conversation_id(conversation_id)
                .with_roles(NON_TOOL_ROLES)
                .with_cursor(total_messages.saturating_sub(1))
                .with_limit(1)
                .with_max_preview_chars(0),
        )
        .ok()
        .and_then(|p| p.items.last().map(|s| s.index));

    let total_turns = collect_message_summaries(reader, conversation_id, &["user"], 0)
        .map(|items| items.len())
        .unwrap_or(0);

    HistoryMeta {
        total_messages: total_messages + partial_count,
        total_turns,
        latest_index,
    }
}

pub(super) fn build_runtime_snapshot(
    state: &ActiveSessionState,
    cfg: &RuntimeConfig,
) -> SessionRuntimeSnapshot {
    let meta = state.meta.read().clone();
    let cur_model = state.current_model.read().clone();
    let available_models: Vec<ModelInfo> = cfg
        .models
        .values()
        .map(ModelInfo::from_resolved)
        .collect();
    let mut model_state = SessionModelState::new(cur_model, available_models);
    model_state.current_effort = *state.current_effort.read();

    let history = read_history_meta_indexed(&*state.session, "main");

    let safe_points: Vec<SafePointEntry> = state
        .session
        .safe_points(None)
        .unwrap_or_default()
        .into_iter()
        .enumerate()
        .map(|(idx, sp)| SafePointEntry {
            point_id: sp
                .get("pointId")
                .or_else(|| sp.get("id"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            turn_index: idx as u64,
            created_at: sp
                .get("createdAt")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            preview: sp
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("checkpoint")
                .to_owned(),
        })
        .collect();

    let (task_board_rev, active_headline, todos) = state
        .session
        .task_board(Some("main"))
        .ok()
        .flatten()
        .map(|board| parse_task_board_items(&board))
        .unwrap_or((None, None, Vec::new()));

    let subagents: Vec<SubagentEntry> = state
        .session
        .conversations()
        .list()
        .unwrap_or_default()
        .into_iter()
        .filter(|c| c["conversationId"].as_str() != Some("main"))
        .map(|c| build_subagent_entry_from_conv(&state.session, &state.gate, &c, true))
        .collect();

    let available_tools: Vec<String> = state
        .session
        .list_tools(Some("main"), None)
        .map(|entries| {
            entries
                .into_iter()
                .filter(|e| matches!(e.status, ToolStatus::Active | ToolStatus::Deferred))
                .map(|e| e.name)
                .collect()
        })
        .unwrap_or_else(|_| state.all_tool_names.clone());

    let behavior_availability = Some(next_behavior_availability(
        &state.behavior_availability_revision,
        &state.behavior,
        &state.session,
    ));

    let usage = read_prompt_usage(&state.session, None, None);
    let live_goal = {
        let totals = GoalUsageTotals::from_prompt_usage_model(&usage.totals);
        let mut g = state.goal.write();
        if let Some(ref mut goal) = *g {
            goal.record_session_usage(&totals);
            Some(goal.clone())
        } else {
            None
        }
    };

    let snapshot_title = usable_title_str(meta.title.as_deref())
        .map(str::to_owned)
        .or_else(|| meta.resolved_title().map(title_fallback_from_user_text))
        .unwrap_or_else(|| "Untitled session".into());
    let snapshot_manual_title = meta.has_manual_title();

    SessionRuntimeSnapshot {
        session_id: state.session_id.clone(),
        title: snapshot_title,
        manual_title: snapshot_manual_title,
        cwd: state.cwd.clone(),
        worktree_path: state.worktree_path.clone(),
        model_state,
        permission_mode: *state.gate.permission_mode.read(),
        behavior: *state.behavior.read(),
        behavior_availability,
        agent_name: state.active_agent.read().selector_identity(),
        context: read_context_info(&state.session),
        usage,
        history,
        safe_points,
        goal: live_goal,
        task_board_rev,
        todos,
        active_headline,
        draft_queue: state.draft_queue.read().snapshot().items,
        scheduled_tasks: state
            .gate
            .scheduled_tasks
            .read()
            .values()
            .cloned()
            .collect(),
        background_tasks: state
            .gate
            .background_tasks
            .read()
            .values()
            .cloned()
            .collect(),
        subagents,
        available_tools,
    }
}

