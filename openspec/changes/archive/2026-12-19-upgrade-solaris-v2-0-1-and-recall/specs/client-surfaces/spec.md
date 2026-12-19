## ADDED Requirements

### Requirement: Three-mode deterministic recall_context system action presentation

Pager SHALL project Solaris `v2.0.1` `recall_context` tool calls across live `WatchStream` updates and historical transcript replay as distinct system-action rows tailored to all three deterministic modes:
- **Search mode** (`query`): header displays `Recall context: <query>`, spinner activity indicates searching compacted context, and terminal summary displays matched count (`<returned> of <total> results` / `<N> results`, or `No compacted history` when `status == "no_compacted_history"`).
- **Range mode** (`startUnitId`, optional `endUnitId`): header displays `Recall context · <startUnitId>` or `Recall context · <startUnitId>..<endUnitId>`, spinner activity indicates reading compacted units, and terminal summary displays unit pagination progress (`<returned> of <total> units` when `remainingUnits > 0`, otherwise `1 unit` / `<returned> units`).
- **MessageSlice mode** (`messageIndex`, optional `callId`, optional `offset`): header displays `Recall context · msg #<messageIndex>` (appending `(<callId>)` when slicing tool-call arguments), pending status reflects non-zero byte offsets (`Recalling from <offset>`), terminal summary displays byte-slice progress (`<start>–<next> / <total>`, `<total> · done`, or `Oversized arguments`), and expanded block output displays the unescaped `text` slice directly.
Cancelled and failed calls SHALL render `Cancelled` and `Failed` respectively.

#### Scenario: Search, Range, and MessageSlice recall_context calls render mode-specific headers and pagination summaries

- **WHEN** a session executes `recall_context` in Search mode (`{"query": "auth token"}`), Range mode (`{"startUnitId": "u_2", "endUnitId": "u_6"}`), and MessageSlice mode (`{"messageIndex": 14, "offset": 2048}`)
- **THEN** Pager renders each call as a `system_action` row with mode-specific headers (`Recall context: auth token`, `Recall context · u_2..u_6`, `Recall context · msg #14`), accurate pagination/count/byte-range summaries (`2 of 7 results`, `2 of 4 units`, `2.0 KB–6.0 KB / 12.0 KB`), and unescaped `text` body in the expanded MessageSlice block.
