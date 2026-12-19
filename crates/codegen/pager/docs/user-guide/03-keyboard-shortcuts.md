# Keyboard Shortcuts

Reference for key bindings in the Grow TUI. Bindings are built in and cannot currently be remapped.

---

## Input Modes

Grow has two input modes that control how you navigate the scrollback:

- **Simple mode** (default): Arrow keys for navigation, `Shift+Arrow` for turn navigation, `Space` to focus the prompt, and any letter key auto-focuses the prompt.
- **Vim mode** (opt-in): `j`/`k` for navigation, `H`/`L` for turn navigation, `J`/`K` for response navigation, `h`/`l` for fold, `e`/`E` for expand/collapse, and `i`/`Tab`/`Space` to focus the prompt.

Simple mode is active by default. To switch to Vim mode, set `vim_mode = true` under `[ui]` in `~/.grow/config.toml`, or toggle it in `/settings` (`F2`). See [Configuration](05-configuration.md) for details.

The tables below document bindings for both modes. The "Key" column shows the Vim-mode binding, and the "Alt Key" column shows the equivalent in simple mode (arrow keys, etc.).

> **Vim-mode required**: Single-letter and `Shift+letter` bindings in the
> **Scrollback** context (`j/k`, `h/l`, `g/G`, `L/H`, `y/Y`, `o/O`, `r`,
> `x`, `e/E`, and the `i` insert-mode alt) require `[ui].vim_mode = true`
> in `~/.grow/config.toml` (or toggle it in `/settings`). Arrow keys, `Tab`,
> `Esc`, `Space`, `PageUp/Down`, and every `Ctrl+letter` shortcut work in
> both modes.

---

## Navigation (Scrollback Focused)

Move through conversation entries in the scrollback pane.

| Key | Alt Key | Action |
|-----|---------|--------|
| `j` | `Down` | Select next entry |
| `k` | `Up` | Select previous entry |
| `⇧L` | `Shift+Right` | Jump to next turn (user prompt) |
| `⇧H` | `Shift+Left` | Jump to previous turn (user prompt) |
| `⇧J` | | Jump to next assistant response |
| `⇧K` | | Jump to previous assistant response |
| `g` | | Go to top of scrollback |
| `⇧G` | | Go to bottom of scrollback |
| `Ctrl+K` | | Scroll up one line (without changing selection) |
| `Ctrl+J` | | Scroll down one line (without changing selection) |
| `PageUp` | | Scroll up one page (selection moves to the top of the viewport) |
| `PageDown` | | Scroll down one page (selection moves to the bottom of the viewport) |
| `Ctrl+U` | | Scroll up half page |
| `D` | | Scroll down half page |
| `Ctrl+D` | | Global Quit shortcut; press twice within one second to confirm |

`PageUp` and `PageDown` also scroll the conversation while the ordinary prompt
is focused, without moving focus or changing the draft. An active prompt
history, `@` file search, slash menu, or completion dropdown keeps the keys for
its own navigation.

---

## View (Scrollback Focused)

Control how entries are displayed in the scrollback.

| Key | Alt Key | Action |
|-----|---------|--------|
| `h` | `Left` | Collapse selected entry |
| `l` | `Right` | Expand selected entry |
| `e` | | Toggle fold on selected entry |
| `⇧E` | | Expand all / collapse all entries |
| `Ctrl+E` | | Expand/collapse all thinking blocks |
| `r` | | Toggle raw markdown on selected entry |

Setting `respect_manual_folds = true` under `[pager.scrollback.scroll]` in
`~/.grow/config.toml` (opt-in, off by default — see
[Configuration](05-configuration.md)) makes a hand-folded block pinned:
streaming updates and finish events (for example a thinking block ending)
leave it alone instead of resetting it, and expanding a block while
auto-scroll is following the tail stops following so you can read; resume
with `⇧G`, `j` at the last entry, scrolling past the bottom, or sending a new
prompt. `⇧E` clears all pins, and `Ctrl+E` clears pins on thinking blocks.

### Block Content

| Key | Action |
|-----|--------|
| `y` | Copy block content to clipboard |
| `⇧Y` | Copy block metadata (e.g., the shell command) to clipboard |
| `Enter` | Open block content in fullscreen viewer |
| `Ctrl+F` | Open block content in fullscreen viewer (alt binding) |

---

## Focus

Switch between the prompt input and scrollback pane.

| Key | Alt Key | Context | Action |
|-----|---------|---------|--------|
| `Tab` | `Space` (and `i` in vim mode) | Scrollback focused | Focus the prompt input |
| `Tab` | | Prompt focused | Focus the scrollback (both simple and vim scrollback modes) |
| `Enter` | | Prompt focused | Send the current prompt |

**Esc is not a focus key.** It follows the cancel / clear / rewind semantics below. The mid-turn cancel is the only branch gated on `[ui].vim_mode` (scrollback nav); nothing depends on `[ui].simple_mode` (prompt editor). Overlays, modals, slash/file dropdowns, search, and selection still steal Esc first.

## Escape

| State | Gesture | Effect |
|--------|---------|--------|
| Turn running, **minimal mode or vim scrollback mode off (the default)** | `Esc` | Cancel immediately (prompt or scrollback focused, even with a draft — the draft is **preserved**). |
| Turn running, **fullscreen vim mode** | `Esc` | Swallowed no-op (does **not** cancel). Use Stop Turn or another explicit cancel entry point. |
| Turn cancelling | `Esc` | Re-sends cancel in **every** mode (retry if the first ack was lost). |
| Idle + non-empty prompt (text or image chips), **prompt focused** | **2× `Esc` within 800ms** | Clear the prompt; non-empty text is saved to prompt history. First press shows “press again to clear”. |
| Idle + empty prompt + conversation messages, **prompt or scrollback focused** | **2× `Esc` within 800ms** | Open the rewind picker (same as `/rewind`). First press is silent (no toast). |
| Idle + empty + no messages, **or scrollback focused with a draft / moded (`!` `#` feedback) composer / pending needs-input overlay / open history search** | `Esc` | Swallowed no-op (does not focus scrollback). Clear is prompt-pane only; rewind requires an empty Normal-mode composer, no pending overlay, and no open history search — reading the scrollback never mutates your draft, your composer mode, a question awaiting an answer, or an in-progress search. |

Before the first output, a successful cancellation can return the sent prompt to an empty input box. Grow waits for the conversation to rewind before restoring the text and attachments. If a reply, reasoning, or tool activity has started, the interrupted turn stays visible. After a restart, Grow can only restore messages saved by the runtime. An unfinished streaming reply may disappear. A newer draft, a queued prompt, or an entry already printed to native scrollback also prevents automatic withdrawal. Use `/rewind` to choose a previous prompt.

**Post-cancel grace:** for about a second after an Esc-triggered cancel, the idle rewind arm stays suppressed — mashing Esc to stop a turn cannot silently open the rewind picker. Only the rewind arm is held; every other Esc behavior is unaffected.

**Steal-Esc (runs before mid-turn cancel / swallow and clear / rewind):** overlays, modals, slash/file/completion dropdowns, history search, scrollback search, text selection, link highlight, and **Bash / Remember mode exit** when the prompt is empty (Esc leaves `!` / `#` mode and returns to the normal prompt — even while a turn is running).

**Esc vs Ctrl+C:** Esc keeps its cancel / clear / rewind behavior above. Ctrl+C keeps its composer and focused local-control behavior; when used to cancel a turn, it cancels only that turn. While cancellation is pending, another Ctrl+C retries cancellation. Ctrl+C never arms quit confirmation, exits, suspends the session tree, or escalates a repeated cancel. Idle, Welcome, Dashboard, and read-only replay states do not treat Ctrl+C as quit. See the [confirmed quit contract](../../../../../openspec/specs/client-surfaces/spec.md#requirement-confirmed-quit-waits-for-session-tree-suspension).

---

## Agent-Level

Actions that affect the agent session, available from the agent screen.

| Key | Context | Action |
|-----|---------|--------|
| `Ctrl+P` | Agent screen | Open the command palette |
| `?` (Shift+/) | Agent screen | Open the command palette (alt binding) |
| `Ctrl+C` | Agent screen | Clear the composer or operate the focused local control; cancel the current turn when used as a cancel shortcut |
| `Ctrl+M` | Prompt focused | Toggle multiline input mode |
| `Ctrl+S` | Agent screen | Open the session picker (resume a previous session) |
| `Ctrl+;` (alt: `Ctrl+'`) | Agent screen | Toggle the prompt queue pane (when non-empty). **Local macOS** VS Code family only: primary **`Ctrl+4`** (`;` / `'` still alts). SSH and non-Mac keep **`Ctrl+;`** / **`Ctrl+'`**. |
| `Ctrl+R` | Prompt focused | Redo (alternate to `Ctrl+Shift+Z`) |
| `Ctrl+B` | Agent screen | Send the running foreground command to the background |
| `Ctrl+T` | Agent screen | Toggle the todos pane |
| `Ctrl+G` | Agent screen (full TUI) | Toggle the tasks pane |
| `Ctrl+G` | Ordinary composer (minimal mode) | Edit the current draft in an external editor without sending it. If the terminal reserves this chord, choose **Edit Prompt in External Editor** from the command palette. |
| `Ctrl+L` | Agent screen | Open the extensions modal (**non–VS Code family only**; on VS Code / Cursor / Windsurf / Zed, `Ctrl+L` is mid-turn **interject** and extensions open via `/extensions`, `/skills`, `/mcps`, or `/hooks`) |
| `↑` | Prompt focused (empty prompt, normal input mode) | Open the history panel with your last prompt filled in; `↑`/`↓` step through entries (each lands in the input), `↓` at the newest closes the panel, and typing edits the recalled prompt in place. Recalled `!` shell commands re-enter shell mode. `↓` never opens history. |
| `!` | Prompt focused | Enter shell mode (type `!` on an empty prompt) |
| `Ctrl+X`, then `M` | Agent screen | Open the configured-model picker |
| `Ctrl+X`, then `A` | Agent screen | Open the enabled-Agent picker |
| `Ctrl+X`, then `E` | Agent screen | Open the reasoning-effort picker |
| `Ctrl+X`, then `P` | Agent screen | Open the Permission picker |
| `Ctrl+X`, then `B` | Agent screen | Open the Behavior picker (Normal / Orchestrator / Plan / Goal) |
| `Ctrl+X`, then `C` | Agent screen | Close the session after runtime confirmation, retaining history |
| `Ctrl+X`, then `D` | Agent screen | Request permanent deletion; confirm with `Y`, cancel with `N` / `Esc` |
| `Ctrl+X`, then `Ctrl+X` or `X` | Agent screen | Stop session work; idle sessions remain open |
| `F2` (alt: `Ctrl+,` / `Cmd+,`) | Agent screen | Open the settings modal |

**Note:** `Ctrl+X` opens a session-command prefix with a two-second selection timeout. While active, the draft is preserved and dimmed, the cursor is hidden, and the available continuation keys appear above the input. Esc, Backspace, an unknown continuation, or timeout cancels the prefix without editing the draft. The separate deletion dialog opened by `D` uses explicit `Y` / `N` / `Esc` confirmation. The five pickers share their catalogs and execution paths with `/model`, `/agent`, `/effort`, `/permission`, and `/behavior`.

**Note:** Minimal-mode external editing resolves `$VISUAL`, then `$EDITOR`, then `vi`. Values may include quoted arguments. Saving replaces only the draft; an empty file clears it. Drafts with pasted/file/image chips must be edited in the composer so attachments are not flattened.

**Note:** `Ctrl+'` is a Windows alt for `Ctrl+;` — some Windows consoles drop the `Ctrl` modifier on punctuation keys.

Run `/help shortcuts` to open the keyboard shortcuts help. It closes with `Esc`.

---

## Image Paste & Drag-and-Drop

| Action | macOS | Linux | Windows |
|---|---|---|---|
| Drag image from file manager into the prompt | Finder ✓ | Files / Dolphin ✓ | Explorer ✓ |
| Copy a file in the file manager, then paste | `Cmd+V` | `Ctrl+V` | `Ctrl+V` |
| Screenshot or "Copy Image" in clipboard, then paste | `Cmd+V` | `Ctrl+V` | **`Alt+V`** |

Non-image files insert their absolute path as text instead of a chip.

> **`Alt+V` on Windows** is grow-specific. Windows Terminal's default `Ctrl+V` only pastes plain text and silently drops image clipboards; `Alt+V` bypasses the interceptor. To use `Ctrl+V` for images too, add `{ "command": null, "keys": "ctrl+v" }` to `actions` in your Windows Terminal `settings.json`.

### Linux PRIMARY and CLIPBOARD

Linux X11 has two independent text selections:

- `Ctrl+V` reads **CLIPBOARD**, the explicit copy/cut selection. It never falls back to PRIMARY. To put text there with `xclip`, use `printf %s "text" | xclip -selection clipboard`.
- An unmodified middle click in Grow reads **PRIMARY**, the current mouse selection, only when `DISPLAY` is non-empty. Pure X11 can use its native reader fallback; XWayland requires `xclip` or `xsel` on `PATH` so Grow reads the X11 selection rather than Wayland PRIMARY. The press is handled once; the release does not paste again.
- `Shift+Insert` is the terminal-native way to paste selected text. Many terminals also use `Shift+middle click` to bypass application mouse reporting.

Over SSH, the remote Grow process usually cannot access the terminal's local X11 selection. Use terminal-native `Shift+Insert` or `Shift+middle click` so the local terminal sends the selected text through the PTY.

---

## During an active turn (agent running)

While the agent is generating:

- **Plain `Enter`** (with text in the composer) **queues** a follow-up for later. Queued follow-ups run after the current turn ends — and they deliberately **hold** while the agent is blocked waiting on background tasks or a subagent (a hint explains the hold and how to send one now).
- **`Enter` again on the emptied composer** (double-Enter) sends the **top** queued follow-up now.
- The **steer** chord appends input to the current regular turn without cancelling it or creating another terminal:
  - **Non-empty composer** → steer the current turn with that text.
  - **Empty composer** + a queued prompt follow-up → atomically move the **top** queued follow-up into the current turn (no need to focus the queue pane). On the queue pane, the same chord (or the **[Send now]** button) steers the **selected** prompt row. Bash and other non-prompt rows remain queued.
  - **Idle**, or **empty composer with nothing queued** → no-op for that key.
- While the agent is **blocked waiting** (on task output or a subagent), plain `Enter` keeps the message in FIFO. Use the steer chord (or double-Enter after queueing a prompt row) to append it to the waiting turn.

| Terminal | Primary | Alternates | Action |
|----------|---------|------------|--------|
| Default | `Ctrl+Enter` | `Ctrl+I` | Steer the current turn |
| Apple Terminal | `Ctrl+O` | `Ctrl+Enter`, `Ctrl+I` | Steer the current turn |
| VS Code family (VS Code, Cursor, Windsurf, Zed) | **`Ctrl+L`** | *(none)* | Steer (`Ctrl+I` not used — Tab / host chat; extensions via `/extensions`) |

In `/multiline` mode, `Shift+Enter` (or `Alt+Enter`) sends while plain `Enter` inserts a newline — except on an **empty** composer mid-turn with a queued follow-up, where plain `Enter` still steers the top prompt row (same as normal mode). (`Ctrl+Enter` steers mid-turn when bound on non–VS Code family; it does not submit a new idle turn.)

Steering is a soft interruption: it targets the current turn identity and preserves its lifecycle. Queue with plain `Enter` when the note should wait for the next turn boundary. A steer appears in the transcript once the current turn consumes it. If the turn is cancelled first, the pending input returns to the queue and appears when it is delivered.

> **WezTerm**: These modified Enter keys need `enable_kitty_keyboard = true` in your WezTerm config. Full steps and a one-line workaround are in the [terminal support guide](21-terminal-support.md#ctrlenter-does-not-interject-in-wezterm).

> **Windows (non–VS Code family)**: Some consoles drop the `Ctrl` modifier on `Ctrl+Enter` (it can collapse to bare `Enter` or `Ctrl+J`). Use `Ctrl+I` as the alt — letter-key Ctrl chords are stable everywhere. On VS Code family, use **`Ctrl+L`**.

> **VS Code family `Ctrl+L`**: Grow uses it for interject and leaves the extensions shortcut unbound (open extensions with `/extensions` or the command palette). If your terminal profile still maps **Clear** (or another command) to `Ctrl+L`, that host binding can steal the chord — rebind or remove it so the PTY receives form feed (`\x0c`).

---

## Global

Actions available from any screen.

| Key | Alt Key | Action | Confirmation |
|-----|---------|--------|-------------|
| `Ctrl+N` | | Create a new session (optionally in a git worktree) | Yes (double-press within 1000ms) |
| `Ctrl+\` | | Open or toggle the [Agent Dashboard](23-dashboard.md) | No |
| `Ctrl+D` | `Ctrl+Q` | Quit after a second press within one second; execution views suspend their session trees, read-only replay exits its local player | Yes; applies on Welcome, execution views, Dashboard, and read-only replay |

**VS Code family terminal** (VS Code, Cursor, Windsurf, Zed integrated terminals): `Ctrl+D` is the default Quit key; `Ctrl+Q` remains an alias where the host passes it through. Half-page-down uses uppercase **`D`** on all terminals. Custom bindings can reassign either action. Mid-turn interject uses **`Ctrl+L`** (no alternates) because `Ctrl+Enter` / `Ctrl+I` do not reliably reach the PTY; extensions are opened via `/extensions` instead of `Ctrl+L`.

Normal quit and the first controlled OS quit signal wait for the same suspension confirmation. Saving continues automatically, even when it takes longer than five seconds. If the suspension reports a failure, press `r` to retry. Pressing `f` during saving or after a failure forces quit and may leave the session unable to resume.

> **Returning to the welcome screen has no key binding** — use the `/home` slash command from inside a session. See [Slash Commands](04-slash-commands.md).

### Destructive Action Confirmation

Actions marked with "Yes" in the confirmation column require a double-press within 1000ms. For Quit, the first press leaves drafts and active work untouched; the second same-key press requests session-tree suspension from execution views, or exits the local player from read-only replay. Further Quit input while suspension is pending joins that operation and never force-quits.

---

## Welcome Screen

Bindings that only fire on the welcome screen (before any agent session is open).

| Key | Action |
|-----|--------|
| `Ctrl+S` | Resume session (open the session picker) |
| `Ctrl+W` | Open the New Worktree dialog (only inside a git repository) |

`Ctrl+W` is only active on the welcome screen. `Ctrl+S` opens the session picker on both the welcome screen and inside an Agent session (where it opens as a modal overlay, same as `/resume`). `Ctrl+D` is the global Quit binding documented above; `Ctrl+Q` is an alias when the terminal passes it through.

---

## Agent Dashboard

Bindings while the [Agent Dashboard](23-dashboard.md) is focused (`Ctrl+\` or `/dashboard`).

| Key | Action |
|-----|--------|
| `↑` / `↓`, `j` / `k` | Navigate sessions; selection updates the read-only preview |
| `Enter` / double-click a row | Open the selected session in its ordinary details view |
| `Enter` in the new-session input | Create a new session from the prompt |
| `Ctrl+S` in the new-session input | Create a new session and attach to it |
| `Ctrl+/` | Toggle search / filter mode |
| `Ctrl+R` | Rename the selected agent |
| `Ctrl+T` | Pin / unpin |
| `Ctrl+G` | Cycle grouping: open → state → directory |
| `Ctrl+X` | Open the session-command prefix for the selected session |
| `Tab` | Toggle focus between the overview and new-session input |
| `Esc` | Step back through search, input focus, row selection, and dashboard |
| `Ctrl+\` | Return to the dashboard from session details, or exit the dashboard |
| `?` | Open the command palette (scrollback focused) |

Use `/help shortcuts` in an open session to browse and search keyboard shortcuts.

Search prefixes and persistence: [Agent Dashboard](23-dashboard.md).

---

## Command Palette

Press `Ctrl+P` or `?` to open the command palette -- a searchable list of actions. The palette shows:

- All keyboard shortcuts with their current bindings
- All slash commands
- Available skills

Type to filter, then press `Enter` to execute the selected action.

---

## Shortcuts Bar

The bottom of the TUI displays a contextual shortcuts bar showing the most relevant key bindings for the current state. The hints change based on:

- Which pane is focused (scrollback vs. prompt)
- Whether the agent is currently running
- What type of entry is selected

---

## Mouse Support

The TUI supports mouse interaction:

- **Click** on a scrollback entry to select it
- **Scroll wheel** to scroll through the scrollback
- **Click** on the prompt area to focus it
- **Hover** over the prompt to see a highlight (configurable under `[pager.prompt]` in `config.toml`)
- **Middle click** on Linux X11/XWayland to paste the PRIMARY selection

---

## Quick Reference Card

### When scrollback is focused (Simple mode — default)

```
Navigation:       Up/Down (prev/next entry)  Shift+Left/Right (prev/next turn)
Scrolling:        Ctrl+J/K (line)  PgUp/PgDn (page)  Ctrl+U / D (half page)
Focus prompt:     Space or any letter key (auto-focuses and types)
```

### When scrollback is focused (Vim mode)

```
Navigation:       j/k (up/down)  H/L (prev/next turn)  K/J (prev/next response)  g/G (top/bottom)
Scrolling:        Ctrl+J/K (line)  Ctrl+U / D (half page)  PgUp/PgDn (page)
Folding:          h/l (collapse/expand)  e (toggle)  E (all)
Content:          y (copy)  Y (copy cmd)  Enter (fullscreen)
View:             r (raw markdown)  Ctrl+E (thinking)
Focus prompt:     i, Tab, or Space
```

### When prompt is focused

```
Send:             Enter
Newline:          Shift+Enter or Alt+Enter
Multiline:        Ctrl+M (toggle)
Paste:            Ctrl+V (text, files, screenshots on macOS/Linux)
Selected text:    Middle click or Shift+Insert (Linux X11/XWayland PRIMARY)
Paste image:      Alt+V (Windows only — for screenshots / "Copy Image")
Select all:       Cmd+A (macOS, Ghostty only — see note below)
Leave:            Tab (back to scrollback)
Undo / redo:      Ctrl+Z / Ctrl+R (also Ctrl+Shift+Z)
Cancel (running): Esc (or Stop Turn)
Clear (idle):     Esc Esc within 800ms (non-empty prompt)
Rewind (idle):    Esc Esc within 800ms (empty prompt + messages)
```

> **Cmd+A is gated to Ghostty.** Grow's in-app `Cmd+A` handler is only
> wired up when the detected terminal is Ghostty. Other terminals
> either swallow `Cmd+A` at the terminal layer (Apple Terminal, default
> iTerm2) or apply their own in-terminal "Select All" behaviour (Kitty,
> WezTerm). On a non-Ghostty terminal, the binding does nothing and the
> key falls through to the terminal's native behaviour.
>
> On Ghostty, add the one-line unbind to `~/.config/ghostty/config` so
> the keystroke reaches the running TUI:
>
> ```ini
> keybind = cmd+a=unbind
> ```
>
> After Ghostty reloads (it watches the config file), `Cmd+A` in the
> prompt selects every character in the prompt buffer, including pasted
> image chips. Image chips are always path-free (`[Image #N]`); the
> filepath (when known) appears only in the image preview overlay on
> hover or when the cursor is on/right after the chip.

### Always available

```
Command palette:  Ctrl+P or ?
Model picker:     Ctrl+X, then M
Agent picker:     Ctrl+X, then A
Cancel:           Esc (or Stop Turn)
Permission:       Ctrl+X, then P
Behavior:         Ctrl+X, then B
New session:      Ctrl+N (press again, then choose normal/worktree)
Quit:             Ctrl+D twice within 1 second (Ctrl+Q alias where available)
```
