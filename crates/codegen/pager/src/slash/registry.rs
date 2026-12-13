//! Command registry -- maps canonical names and optional aliases to commands.
//!
//! Design choices:
//!
//! - `String` keys throughout (not `&'static str`) for ACP command support.
//! - `RegistrySource` tracks ownership (Builtin vs Acp) for replacement logic.
//! - `set_host_commands()` replaces ACP-sourced entries without touching builtins.
//! - `rebuild_triggers()` regenerates the trigger list after mutations.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use tools::implementations::skills::types::SkillScope;

use super::host_command::HostSlashCommand;
use super::command::{CommandKind, CommandSource, SlashCommand};
use super::mode_support::ModeSupport;

fn client_collision_qualified_name(cmd: &crate::event_model::AvailableCommand) -> Option<String> {
    let meta = cmd.meta.as_ref()?;
    meta.get("path").and_then(|v| v.as_str())?;
    let scope: SkillScope = serde_json::from_value(meta.get("scope")?.clone()).ok()?;
    if scope.as_ref() == "plugin" {
        return None;
    }
    Some(format!("{}:{}", scope.as_ref(), cmd.name))
}

/// Source of a command in the registry. Used for precedence and replacement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegistrySource {
    /// Pager-local builtin (e.g., /quit, /model).
    Builtin,
    /// Advertised by the runtime host via AvailableCommandsUpdate.
    Host,
}

/// A command trigger consumed by the fuzzy matcher. Each command has one
/// canonical trigger and may expose additional alias triggers.
#[derive(Debug, Clone)]
pub struct CommandTrigger {
    /// The canonical command name.
    pub canonical: String,
    /// Alias text for an alias trigger; `None` for the canonical trigger.
    pub alias: Option<String>,
    /// Display text for the dropdown.
    pub display: String,
    /// Text used for fuzzy matching.
    pub match_text: String,
    /// Command description.
    pub description: String,
    /// Usage string.
    pub usage: String,
    /// Whether this command takes arguments.
    pub takes_args: bool,
    /// Whether arguments are required (only meaningful when `takes_args` is true).
    pub args_required: bool,
    /// Index into `CommandRegistry::commands`.
    pub command_index: usize,
    /// Registry owner used for collision/replacement policy.
    pub registry_source: RegistrySource,
    /// User-facing purpose category.
    pub kind: CommandKind,
    /// User-facing provenance.
    pub source: CommandSource,
}

impl CommandTrigger {
    fn new(
        command: &Arc<dyn SlashCommand>,
        alias: Option<&str>,
        canonical: &str,
        command_index: usize,
        registry_source: RegistrySource,
    ) -> Self {
        let display_name = alias.unwrap_or(canonical);
        let display = format!("/{display_name}");
        let match_text = display_name.to_string();
        Self {
            canonical: canonical.to_string(),
            alias: alias.map(str::to_owned),
            display,
            match_text,
            description: command.description().to_string(),
            usage: command.usage().to_string(),
            takes_args: command.takes_args(),
            args_required: command.args_required(),
            command_index,
            registry_source,
            kind: command.kind(),
            source: command.source(),
        }
    }
}

/// Registry of all known slash commands.
///
/// Owns the command objects and provides lookup by canonical name or alias.
/// Supports dynamic mutation via `set_host_commands()` for runtime
/// ACP command catalog updates.
pub struct CommandRegistry {
    commands: Vec<Arc<dyn SlashCommand>>,
    sources: Vec<RegistrySource>,
    key_to_index: HashMap<String, usize>,
    triggers: Vec<CommandTrigger>,
    /// Commands hidden by name (not shown in dropdown, not executable).
    hidden: HashSet<String>,
    /// Commands hidden from the completion menu ONLY (no dropdown row, no
    /// ghost / palette trigger) while staying resolvable for dispatch via
    /// [`Self::get_for_dispatch`]: a fully-typed invocation still executes.
    ///
    /// Registry-level analogue of the per-command `SlashCommand::visible()`
    /// visibility gate for state the command object cannot
    /// see. Menu-only: hidden from completion but still executable via
    /// [`Self::get_for_dispatch`].
    menu_hidden: HashSet<String>,
    /// Names of tools the connected agent has advertised.
    ///
    /// Semantics (fail-closed):
    /// - `None`: the toolset is not yet known (no session yet, or the
    ///   runtime hasn't advertised a tool list). Commands with non-empty
    ///   `required_tools()` are HIDDEN.
    /// - `Some(set)`: the agent has advertised exactly this toolset.
    ///   Commands whose `required_tools()` are not all present in the
    ///   set are hidden, the same way `hidden` hides commands by name.
    available_tools: Option<HashSet<String>>,
}

impl CommandRegistry {
    /// Build a registry from builtin commands.
    ///
    /// # Panics
    ///
    /// Panics if two builtin commands share a canonical name or alias.
    pub fn new(builtins: Vec<Arc<dyn SlashCommand>>) -> Self {
        let n = builtins.len();
        let sources = vec![RegistrySource::Builtin; n];
        // `/dashboard` is fail-closed until `set_dashboard_visible(true)`.
        let mut hidden = HashSet::new();
        hidden.insert("dashboard".to_string());
        let mut reg = Self {
            commands: builtins,
            sources,
            key_to_index: HashMap::new(),
            triggers: Vec::new(),
            hidden,
            menu_hidden: HashSet::new(),
            available_tools: None,
        };
        reg.rebuild_triggers();
        reg
    }

    fn set_command_visible(&mut self, name: &str, visible: bool) {
        if visible {
            self.hidden.remove(name);
        } else {
            self.hidden.insert(name.to_string());
        }
        self.rebuild_triggers();
    }

    /// Look up a command by canonical name or alias, applying EVERY
    /// visibility gate (completion-menu semantics).
    /// Returns `None` for hidden commands, menu-hidden commands,
    /// commands whose `required_tools()` are not all in the advertised toolset.
    ///
    /// Dispatch call sites that execute a fully-typed submission must use
    /// [`Self::get_for_dispatch`] instead, which ignores the menu-only
    /// gate.
    pub fn get(&self, key: &str) -> Option<&Arc<dyn SlashCommand>> {
        self.get_for_dispatch(key)
            .filter(|cmd| !self.menu_hidden.contains(cmd.name()))
    }

    /// Look up a command by canonical name or alias for EXECUTION of a
    /// typed invocation, ignoring the menu-only gate (`menu_hidden`).
    ///
    /// Still returns `None` for hard-hidden commands (feature gates like
    /// `/dashboard`), and commands whose `required_tools()` are not all in
    /// the advertised toolset.
    pub fn get_for_dispatch(&self, key: &str) -> Option<&Arc<dyn SlashCommand>> {
        self.key_to_index
            .get(key)
            .and_then(|idx| self.commands.get(*idx))
            .filter(|cmd| !self.hidden.contains(cmd.name()))
            .filter(|cmd| self.tools_satisfied(cmd))
    }

    /// Declared modes for `key` (canonical name or alias), unfiltered by any
    /// runtime gate.
    pub(crate) fn mode_support(&self, key: &str) -> ModeSupport {
        self.commands
            .iter()
            .find(|cmd| cmd.name() == key || cmd.aliases().contains(&key))
            .map_or(ModeSupport::Both, |cmd| cmd.mode_support())
    }

    /// True when `cmd.required_tools()` is empty, or the toolset is
    /// known and every required tool is in the advertised set.
    ///
    /// When `available_tools == None` (pre-session bootstrap), commands
    /// with non-empty `required_tools()` are hidden -- see field doc.
    fn tools_satisfied(&self, cmd: &Arc<dyn SlashCommand>) -> bool {
        let required = cmd.required_tools();
        if required.is_empty() {
            return true;
        }
        match &self.available_tools {
            None => false,
            Some(set) => required.iter().all(|t| set.contains(*t)),
        }
    }

    /// Returns true if the command (by canonical name or alias) is a builtin.
    pub fn is_builtin(&self, key: &str) -> bool {
        self.key_to_index
            .get(key)
            .and_then(|idx| self.sources.get(*idx))
            .is_some_and(|s| *s == RegistrySource::Builtin)
    }

    /// All triggers (for fuzzy matching).
    pub fn triggers(&self) -> &[CommandTrigger] {
        &self.triggers
    }

    /// Look up a command by its `triggers()` index. Used by the slash
    /// controller to resolve a `CommandTrigger.command_index` back to
    /// the underlying `SlashCommand` for visibility filtering.
    pub fn commands_by_index(&self, index: usize) -> Option<&Arc<dyn SlashCommand>> {
        self.commands.get(index)
    }

    /// Number of unique commands (not triggers).
    pub fn command_count(&self) -> usize {
        self.commands.len()
    }

    /// Update the set of tool names the agent has registered.
    pub fn set_available_tools(&mut self, tools: HashSet<String>) {
        self.apply_available_tools(tools);
        self.rebuild_triggers();
    }

    fn apply_available_tools(&mut self, tools: HashSet<String>) {
        self.available_tools = Some(tools);
    }

    /// Show or hide the `/dashboard` command (feature-flag gating).
    ///
    /// The command is hidden by default (see [`Self::new`]) and revealed here
    /// when the dashboard feature flag (`dashboard_enabled()`) is on. When
    /// hidden it won't appear in the dropdown or be executable.
    pub fn set_dashboard_visible(&mut self, visible: bool) {
        self.set_command_visible("dashboard", visible);
    }

    /// Test-only: put `name` in (or out of) the menu-only hide set so unit
    /// tests can cover [`Self::get`] vs [`Self::get_for_dispatch`].
    #[cfg(test)]
    pub(crate) fn set_menu_hidden_for_test(&mut self, name: &str, hidden: bool) {
        if hidden {
            self.menu_hidden.insert(name.to_string());
        } else {
            self.menu_hidden.remove(name);
        }
        self.rebuild_triggers();
    }

    /// Apply both ACP-sourced commands and the agent's tool list in one
    /// shot, then rebuild triggers exactly once.
    ///
    /// `tools = None` means the new payload didn't carry tool info --
    /// keep the previous `available_tools` value. `tools = Some(set)`
    /// replaces the gated set. This is the preferred entry point from
    /// the per-tick ACP sync; calling `set_host_commands` and
    /// `set_available_tools` separately is equivalent but causes two
    /// `rebuild_triggers()` per generation bump.
    pub fn set_runtime_state(
        &mut self,
        commands: &[crate::event_model::AvailableCommand],
        tools: Option<HashSet<String>>,
    ) {
        self.apply_host_commands(commands);
        if let Some(tools) = tools {
            self.apply_available_tools(tools);
        }
        self.rebuild_triggers();
    }

    /// Replace all ACP-sourced commands with a new set.
    ///
    /// Builtin commands are preserved. ACP commands whose name collides
    /// with any builtin canonical name are silently
    /// skipped.
    ///
    /// Triggers a full `rebuild_triggers()`. Prefer `set_runtime_state`
    /// when also updating the agent's tool list so both mutations
    /// share one rebuild.
    pub fn set_host_commands(
        &mut self,
        commands: &[crate::event_model::AvailableCommand],
    ) {
        self.apply_host_commands(commands);
        self.rebuild_triggers();
    }

    fn apply_host_commands(
        &mut self,
        commands: &[crate::event_model::AvailableCommand],
    ) {
        // Remove old ACP-sourced commands.
        let mut i = 0;
        while i < self.commands.len() {
            if self.sources[i] == RegistrySource::Host {
                self.commands.remove(i);
                self.sources.remove(i);
            } else {
                i += 1;
            }
        }

        // Build the set of reserved builtin canonical names and aliases.
        let builtin_keys: HashSet<String> = self
            .commands
            .iter()
            .enumerate()
            .filter(|(j, _)| self.sources[*j] == RegistrySource::Builtin)
            .flat_map(|(_, command)| {
                std::iter::once(command.name().to_lowercase())
                    .chain(command.aliases().iter().map(|alias| alias.to_lowercase()))
            })
            .collect();

        // Names that should never appear as slash commands in pager,
        // even if the shell advertises them.
        const BLOCKED_NAMES: &[&str] = &[
            "help",
            // Block individual hook/plugin shell commands — the pager's
            // /hooks and /plugins builtins provide a unified modal instead.
            "hooks-list",
            "hooks-trust",
            "hooks-untrust",
            "hooks-add",
            "hooks-remove",
        ];

        for acp_cmd in commands {
            let name_lower = acp_cmd.name.to_lowercase();
            let name_reserved = builtin_keys.contains(&name_lower)
                || BLOCKED_NAMES
                    .iter()
                    .any(|b| b.eq_ignore_ascii_case(&name_lower));
            if name_reserved {
                if let Some(qualified) = client_collision_qualified_name(acp_cmd) {
                    let mut renamed = acp_cmd.clone();
                    renamed.name = qualified;
                    self.commands
                        .push(Arc::new(HostSlashCommand::from(&renamed)));
                    self.sources.push(RegistrySource::Host);
                }
                continue;
            }
            self.commands.push(Arc::new(HostSlashCommand::from(acp_cmd)));
            self.sources.push(RegistrySource::Host);
        }
    }

    /// Regenerate trigger list and key-to-index map from the current commands.
    ///
    /// Called after any mutation (construction, ACP sync).
    ///
    /// # Panics
    ///
    /// Panics if two builtin commands share a canonical name or alias.
    fn rebuild_triggers(&mut self) {
        self.key_to_index.clear();
        self.triggers.clear();

        for (idx, command) in self.commands.iter().enumerate() {
            let source = self.sources[idx];
            let canonical = command.name();

            // Skip commands gated by missing tools, using the same
            // skip pattern as `hidden`.
            if !self.tools_satisfied(command) {
                continue;
            }

            // Skip hidden commands — they don't get triggers or key_to_index entries.
            if self.hidden.contains(canonical) {
                continue;
            }

            // Menu-hidden commands keep their key entries (so
            // `get_for_dispatch()` resolves a typed invocation) but emit no
            // triggers.
            let menu_only = self.menu_hidden.contains(canonical);

            if source == RegistrySource::Builtin && self.key_to_index.contains_key(canonical) {
                panic!("slash command '{canonical}' is already registered");
            }
            self.key_to_index.insert(canonical.to_string(), idx);
            if !menu_only {
                self.triggers
                    .push(CommandTrigger::new(command, None, canonical, idx, source));
            }
            for alias in command.aliases() {
                if source == RegistrySource::Builtin && self.key_to_index.contains_key(*alias) {
                    panic!("slash command alias '{alias}' is already registered");
                }
                self.key_to_index.insert(alias.to_string(), idx);
                if !menu_only {
                    self.triggers.push(CommandTrigger::new(
                        command,
                        Some(alias),
                        canonical,
                        idx,
                        source,
                    ));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slash::command::{CommandExecCtx, CommandResult};

    struct DummyCommand {
        name: &'static str,
    }

    impl SlashCommand for DummyCommand {
        fn name(&self) -> &str {
            self.name
        }
        fn description(&self) -> &str {
            "dummy"
        }
        fn usage(&self) -> &str {
            self.name
        }
        fn run(&self, _ctx: &mut CommandExecCtx, _args: &str) -> CommandResult {
            CommandResult::Handled
        }
    }

    struct AliasedDummyCommand {
        name: &'static str,
        aliases: &'static [&'static str],
    }

    impl SlashCommand for AliasedDummyCommand {
        fn name(&self) -> &str {
            self.name
        }
        fn aliases(&self) -> &[&str] {
            self.aliases
        }
        fn description(&self) -> &str {
            "aliased dummy"
        }
        fn usage(&self) -> &str {
            self.name
        }
        fn run(&self, _ctx: &mut CommandExecCtx, _args: &str) -> CommandResult {
            CommandResult::Handled
        }
    }

    struct ToolGatedCommand {
        name: &'static str,
        required: &'static [&'static str],
    }

    impl SlashCommand for ToolGatedCommand {
        fn name(&self) -> &str {
            self.name
        }
        fn description(&self) -> &str {
            "tool-gated"
        }
        fn usage(&self) -> &str {
            self.name
        }
        fn required_tools(&self) -> &[&str] {
            self.required
        }
        fn run(&self, _ctx: &mut CommandExecCtx, _args: &str) -> CommandResult {
            CommandResult::Handled
        }
    }

    fn tool_set<I, S>(names: I) -> HashSet<String>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        names.into_iter().map(Into::into).collect()
    }

    #[test]
    fn lookup_by_canonical_name() {
        let cmd: Arc<dyn SlashCommand> = Arc::new(DummyCommand { name: "test" });
        let registry = CommandRegistry::new(vec![cmd]);
        assert!(registry.get("test").is_some());
        assert!(registry.get("unknown").is_none());
    }

    #[test]
    fn unknown_alternative_name_does_not_resolve() {
        let cmd: Arc<dyn SlashCommand> = Arc::new(DummyCommand { name: "quit" });
        let registry = CommandRegistry::new(vec![cmd]);
        assert!(registry.get("quit").is_some());
        assert!(registry.get("exit").is_none());
    }

    #[test]
    fn alias_extension_point_resolves_and_emits_a_trigger() {
        let cmd: Arc<dyn SlashCommand> = Arc::new(AliasedDummyCommand {
            name: "canonical",
            aliases: &["alternative"],
        });
        let registry = CommandRegistry::new(vec![cmd]);
        assert_eq!(
            registry.get("alternative").map(|cmd| cmd.name()),
            Some("canonical")
        );
        assert_eq!(registry.triggers().len(), 2);
        assert!(registry.triggers().iter().any(|trigger| {
            trigger.canonical == "canonical" && trigger.alias.as_deref() == Some("alternative")
        }));
    }

    #[test]
    #[should_panic(expected = "alias")]
    fn alias_extension_point_rejects_builtin_collisions() {
        let canonical: Arc<dyn SlashCommand> = Arc::new(DummyCommand { name: "taken" });
        let aliased: Arc<dyn SlashCommand> = Arc::new(AliasedDummyCommand {
            name: "other",
            aliases: &["taken"],
        });
        let _ = CommandRegistry::new(vec![canonical, aliased]);
    }

    #[test]
    #[should_panic(expected = "already registered")]
    fn registry_panics_on_duplicate_builtin_name() {
        let cmd_a: Arc<dyn SlashCommand> = Arc::new(DummyCommand { name: "alpha" });
        let cmd_b: Arc<dyn SlashCommand> = Arc::new(DummyCommand { name: "alpha" });
        let _ = CommandRegistry::new(vec![cmd_a, cmd_b]);
    }

    #[test]
    fn each_command_has_one_trigger() {
        let cmd: Arc<dyn SlashCommand> = Arc::new(DummyCommand { name: "quit" });
        let registry = CommandRegistry::new(vec![cmd]);
        assert_eq!(registry.triggers().len(), 1);
        assert_eq!(registry.command_count(), 1);
    }

    #[test]
    fn set_acp_commands_replaces_only_acp() {
        let builtin: Arc<dyn SlashCommand> = Arc::new(DummyCommand { name: "exit" });
        let mut registry = CommandRegistry::new(vec![builtin]);
        assert_eq!(registry.command_count(), 1);

        // Add ACP commands.
        let acp_cmds = vec![crate::event_model::AvailableCommand::new(
            "flush".to_string(),
            "Flush memory".to_string(),
        )];
        registry.set_host_commands(&acp_cmds);
        assert_eq!(registry.command_count(), 2);
        assert!(registry.get("flush").is_some());

        // Replace ACP commands -- flush should be gone, builtin stays.
        registry.set_host_commands(&[]);
        assert_eq!(registry.command_count(), 1);
        assert!(registry.get("exit").is_some());
        assert!(registry.get("flush").is_none());
    }

    #[test]
    fn dashboard_command_hidden_by_default_and_toggleable() {
        let dashboard: Arc<dyn SlashCommand> = Arc::new(DummyCommand { name: "dashboard" });
        let other: Arc<dyn SlashCommand> = Arc::new(DummyCommand { name: "exit" });
        let mut registry = CommandRegistry::new(vec![dashboard, other]);

        // Fail-closed: hidden by default (until the feature flag reveals it).
        assert!(registry.get("dashboard").is_none());
        assert!(!registry.triggers().iter().any(|t| t.canonical == "dashboard"));
        // Unrelated commands are unaffected.
        assert!(registry.get("exit").is_some());

        // Enabling the feature reveals it.
        registry.set_dashboard_visible(true);
        assert!(registry.get("dashboard").is_some());
        assert!(registry.triggers().iter().any(|t| t.canonical == "dashboard"));

        // Hiding again removes it.
        registry.set_dashboard_visible(false);
        assert!(registry.get("dashboard").is_none());
    }

    #[test]
    fn acp_command_colliding_with_builtin_name_is_skipped() {
        let builtin: Arc<dyn SlashCommand> = Arc::new(DummyCommand { name: "quit" });
        let mut registry = CommandRegistry::new(vec![builtin]);

        let acp_cmds = vec![crate::event_model::AvailableCommand::new(
            "quit".to_string(),
            "Should be skipped".to_string(),
        )];
        registry.set_host_commands(&acp_cmds);
        // Still only the builtin.
        assert_eq!(registry.command_count(), 1);
    }

    fn acp_skill(name: &str, scope: &str) -> crate::event_model::AvailableCommand {
        let meta = serde_json::json!({ "scope": scope, "path": "/x/SKILL.md" })
            .as_object()
            .cloned()
            .unwrap();
        crate::event_model::AvailableCommand::new(
            name.to_string(),
            format!("{name} skill"),
        )
        .meta(meta)
    }

    #[test]
    fn skills_tab_and_same_named_local_skill_survive_catalog_refresh() {
        let mut registry = CommandRegistry::new(crate::slash::commands::builtin_commands());
        registry.set_host_commands(&[acp_skill("skills", "local")]);
        assert!(registry.is_builtin("skills"));
        assert!(registry.get("local:skills").unwrap().is_skill());
    }

    #[test]
    fn acp_nonplugin_skill_colliding_with_builtin_is_requalified() {
        let builtin: Arc<dyn SlashCommand> = Arc::new(DummyCommand { name: "login" });
        let mut registry = CommandRegistry::new(vec![builtin]);
        registry.set_host_commands(&[acp_skill("login", "local")]);

        assert!(registry.get("login").is_some());
        assert!(registry.is_builtin("login"));
        assert!(registry.get("local:login").is_some());
        assert!(!registry.is_builtin("local:login"));
        assert_eq!(registry.command_count(), 2, "builtin + re-homed skill");
        assert!(
            registry
                .triggers()
                .iter()
                .any(|t| t.canonical == "local:login"),
            "re-homed skill should have a dropdown trigger"
        );
    }

    #[test]
    fn acp_malformed_skill_meta_colliding_with_builtin_is_dropped() {
        let builtin: Arc<dyn SlashCommand> = Arc::new(DummyCommand { name: "login" });
        let mut registry = CommandRegistry::new(vec![builtin]);
        let meta = serde_json::json!({ "scope": "local" })
            .as_object()
            .cloned()
            .unwrap();
        let cmd = crate::event_model::AvailableCommand::new(
            "login".to_string(),
            "malformed".to_string(),
        )
        .meta(meta);
        registry.set_host_commands(&[cmd]);
        assert_eq!(
            registry.command_count(),
            1,
            "malformed-meta collision drops"
        );
        assert!(registry.get("local:login").is_none());
    }

    #[test]
    fn acp_skill_named_after_blocked_name_is_requalified() {
        let builtin: Arc<dyn SlashCommand> = Arc::new(DummyCommand { name: "exit" });
        let mut registry = CommandRegistry::new(vec![builtin]);
        registry.set_host_commands(&[acp_skill("hooks-add", "local")]);
        assert!(registry.get("local:hooks-add").is_some());
        assert!(registry.get("hooks-add").is_none());
    }

    #[test]
    fn acp_plugin_skill_colliding_with_builtin_is_dropped_not_requalified() {
        let builtin: Arc<dyn SlashCommand> = Arc::new(DummyCommand { name: "login" });
        let mut registry = CommandRegistry::new(vec![builtin]);
        registry.set_host_commands(&[acp_skill("login", "plugin")]);

        assert!(registry.get("login").is_some());
        assert!(registry.is_builtin("login"));
        assert!(
            registry.get("plugin:login").is_none(),
            "pager must not fabricate a plugin-qualified name"
        );
        assert_eq!(registry.command_count(), 1, "only the builtin remains");
    }

    #[test]
    fn acp_nonskill_colliding_with_builtin_is_dropped() {
        let builtin: Arc<dyn SlashCommand> = Arc::new(DummyCommand { name: "login" });
        let mut registry = CommandRegistry::new(vec![builtin]);
        registry.set_host_commands(&[crate::event_model::AvailableCommand::new(
            "login".to_string(),
            "shell login".to_string(),
        )]);
        assert_eq!(registry.command_count(), 1);
        assert!(registry.is_builtin("login"));
    }

    #[test]
    fn command_without_required_tools_is_always_visible() {
        let plain: Arc<dyn SlashCommand> = Arc::new(DummyCommand { name: "exit" });
        let mut reg = CommandRegistry::new(vec![plain]);
        // Default (None) -> visible.
        assert!(reg.get("exit").is_some());
        // Empty advertised toolset still doesn't hide a no-requirements command.
        reg.set_available_tools(HashSet::new());
        assert!(reg.get("exit").is_some());
        assert!(reg.triggers().iter().any(|t| t.canonical == "exit"));
    }

    #[test]
    fn tool_gated_command_hidden_when_toolset_unknown() {
        let gated: Arc<dyn SlashCommand> = Arc::new(ToolGatedCommand {
            name: "loop",
            required: &["scheduler_create"],
        });
        let reg = CommandRegistry::new(vec![gated]);
        // Tool list not yet known: fail-closed so the user can't submit
        // /loop from the home screen and start a session whose model
        // can't actually run scheduler_create.
        assert!(reg.get("loop").is_none());
        assert!(!reg.triggers().iter().any(|t| t.canonical == "loop"));
    }

    #[test]
    fn tool_gated_command_hidden_when_required_tool_missing() {
        let gated: Arc<dyn SlashCommand> = Arc::new(ToolGatedCommand {
            name: "loop",
            required: &["scheduler_create"],
        });
        let plain: Arc<dyn SlashCommand> = Arc::new(DummyCommand { name: "exit" });
        let mut reg = CommandRegistry::new(vec![gated, plain]);
        // Advertise a toolset missing `scheduler_create`.
        reg.set_available_tools(tool_set(["read_file"]));
        assert!(reg.get("loop").is_none());
        assert!(!reg.triggers().iter().any(|t| t.canonical == "loop"));
        // Plain command is unaffected.
        assert!(reg.get("exit").is_some());
    }

    #[test]
    fn tool_gated_command_reappears_after_tool_added() {
        let gated: Arc<dyn SlashCommand> = Arc::new(ToolGatedCommand {
            name: "loop",
            required: &["scheduler_create"],
        });
        let mut reg = CommandRegistry::new(vec![gated]);
        reg.set_available_tools(HashSet::new());
        assert!(reg.get("loop").is_none());

        // Add the tool -- command becomes visible again.
        reg.set_available_tools(tool_set(["scheduler_create"]));
        assert!(reg.get("loop").is_some());
        assert!(reg.triggers().iter().any(|t| t.canonical == "loop"));
    }

    #[test]
    fn multi_tool_command_requires_all_tools() {
        let gated: Arc<dyn SlashCommand> = Arc::new(ToolGatedCommand {
            name: "multi",
            required: &["a", "b"],
        });
        let mut reg = CommandRegistry::new(vec![gated]);

        // Only one of two tools present -> hidden.
        reg.set_available_tools(tool_set(["a"]));
        assert!(reg.get("multi").is_none());

        // Both tools present -> visible.
        reg.set_available_tools(tool_set(["a", "b"]));
        assert!(reg.get("multi").is_some());

        // Superset is fine.
        reg.set_available_tools(tool_set(["a", "b", "c"]));
        assert!(reg.get("multi").is_some());
    }

    /// Menu-only hide: command disappears from `get()` / triggers but a
    /// typed submission still resolves via `get_for_dispatch()`.
    #[test]
    fn menu_hidden_is_menu_only_and_still_dispatches() {
        let permission: Arc<dyn SlashCommand> = Arc::new(DummyCommand { name: "permission" });
        let exit: Arc<dyn SlashCommand> = Arc::new(DummyCommand { name: "exit" });
        let mut reg = CommandRegistry::new(vec![permission, exit]);

        reg.set_menu_hidden_for_test("permission", true);
        assert!(
            reg.get("permission").is_none(),
            "menu lookup hides the command"
        );
        assert!(
            !reg.triggers()
                .iter()
                .any(|t| t.canonical == "permission"),
            "no completion trigger while menu-hidden"
        );
        assert!(
            reg.get_for_dispatch("permission").is_some(),
            "typed invocation must still resolve for dispatch"
        );
        // Bystanders unaffected.
        assert!(reg.get("exit").is_some());

        reg.set_menu_hidden_for_test("permission", false);
        assert!(reg.get("permission").is_some());
        assert!(
            reg.triggers()
                .iter()
                .any(|t| t.canonical == "permission")
        );
    }

    /// `get_for_dispatch` only bypasses the menu-only hide: hard-hidden and
    /// tool-gated commands stay unresolvable for dispatch, exactly like `get()`.
    #[test]
    fn get_for_dispatch_respects_hard_gates() {
        // Hard-hidden by name (e.g. /dashboard default).
        let dashboard: Arc<dyn SlashCommand> = Arc::new(DummyCommand { name: "dashboard" });
        // Tool-gated (toolset unknown → fail-closed).
        let gated: Arc<dyn SlashCommand> = Arc::new(ToolGatedCommand {
            name: "loop",
            required: &["scheduler_create"],
        });
        let mut reg = CommandRegistry::new(vec![dashboard, gated]);
        reg.set_dashboard_visible(false);

        assert!(
            reg.get_for_dispatch("dashboard").is_none(),
            "hard-hidden stays hard"
        );
        assert!(
            reg.get_for_dispatch("loop").is_none(),
            "tool-gated stays fail-closed pre-handshake"
        );
    }

    #[test]
    fn commands_by_index_in_range_returns_some_out_of_range_returns_none() {
        let alpha: Arc<dyn SlashCommand> = Arc::new(DummyCommand { name: "alpha" });
        let beta: Arc<dyn SlashCommand> = Arc::new(DummyCommand { name: "beta" });
        let registry = CommandRegistry::new(vec![alpha, beta]);

        // In-range indices resolve to the matching command.
        assert_eq!(
            registry.commands_by_index(0).map(|c| c.name()),
            Some("alpha"),
        );
        assert_eq!(
            registry.commands_by_index(1).map(|c| c.name()),
            Some("beta"),
        );
        // Out-of-range returns None (boundary + far-out).
        assert!(registry.commands_by_index(2).is_none());
        assert!(registry.commands_by_index(usize::MAX).is_none());
    }
}
