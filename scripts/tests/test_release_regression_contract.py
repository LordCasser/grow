from __future__ import annotations

import json
import os
import re
import shlex
import shutil
import subprocess
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]
WORKFLOW_DIR = ROOT / ".github/workflows"
WORKFLOW_FILES = sorted(WORKFLOW_DIR.glob("*.yml"))
RELEASE = (WORKFLOW_DIR / "release.yml").read_text(encoding="utf-8")
BUILD_ONE = (WORKFLOW_DIR / "build-one.yml").read_text(encoding="utf-8")
WINDOWS = (WORKFLOW_DIR / "windows-session-storage.yml").read_text(encoding="utf-8")
CORE = (WORKFLOW_DIR / "core-regression.yml").read_text(encoding="utf-8")
LOCAL_COORD = (WORKFLOW_DIR / "local-coordination.yml").read_text(encoding="utf-8")
VALIDATE_RELEASE = (ROOT / "scripts/validate-release.sh").read_text(encoding="utf-8")

GATES = {
    "core-regressions": ".github/workflows/core-regression.yml",
    "native-coordination-regressions": ".github/workflows/local-coordination.yml",
    "windows-storage-regressions": ".github/workflows/windows-session-storage.yml",
    "openspec-validation": ".github/workflows/openspec.yml",
}
PUBLISH_DEPENDENCIES = {
    "validate",
    "select",
    "build",
    "dispatch-guard",
    *GATES,
}

REMOVED_V2_PATTERNS = (
    r"\bchat-state\b",
    r"\bsampling-types\b",
    r"\bgrow-http\b",
    r"\bsqlite-vec\b",
    r"\bleader_pty_e2e\b",
    r"\btest_session_protocol_recovery\b",
    r"\btest_local_coordination\.py\b",
    r"crates/codegen/shell/",
    r"(?:-p|--package)\s+shell\b",
    r"(?:-p|--package)\s+memory\b",
    r"(?:-p|--package)\s+workflow\b",
    r"(?:-p|--package)\s+sampler\b",
)


def job_block(source: str, name: str) -> str:
    match = re.search(
        rf"^  {re.escape(name)}:\n(?P<body>(?:(?:    .*|)\n)*)",
        source,
        re.MULTILINE,
    )
    if not match:
        raise AssertionError(f"workflow job {name!r} is missing")
    return match.group("body")


def trigger_paths(source: str, trigger: str) -> list[str]:
    match = re.search(
        rf"^  {re.escape(trigger)}:\n"
        rf"(?P<header>(?:    .*\n)*?)    paths:\n"
        rf"(?P<body>(?:      - .*\n)+)",
        source,
        re.MULTILINE,
    )
    if not match:
        raise AssertionError(f"{trigger} path filter is missing")
    return re.findall(r'^      - "?([^"\n]+)"?$', match.group("body"), re.MULTILINE)


def extract_run_scripts(source: str) -> list[str]:
    """Extract shell script bodies from YAML `run:` keys (inline, `|`, `|-`, `>`, `>-`)."""
    lines = source.splitlines()
    scripts: list[str] = []
    i = 0
    while i < len(lines):
        match = re.match(r"^(?P<indent>[ ]*)(?:-[ ]+)?run:[ ]*(?P<rest>.*)$", lines[i])
        if not match:
            i += 1
            continue
        base_indent = len(match.group("indent"))
        if lines[i].lstrip().startswith("- "):
            base_indent += 2
        rest = match.group("rest").strip()
        if rest in ("|", "|-", "|+", ">", ">-", ">+"):
            folded = rest.startswith(">")
            block: list[str] = []
            i += 1
            while i < len(lines):
                line = lines[i]
                if not line.strip():
                    block.append("")
                    i += 1
                    continue
                indent = len(line) - len(line.lstrip(" "))
                if indent <= base_indent:
                    break
                block.append(line[base_indent:].lstrip() if folded else line.strip())
                i += 1
            scripts.append(" ".join(p for p in block if p) if folded else "\n".join(block))
        else:
            scripts.append(rest)
            i += 1
    return scripts


def extract_cargo_invocations(script: str) -> list[tuple[list[str], bool]]:
    """Return `(packages, requires_lib)` for every cargo/cross/run_exact_cargo_test command."""
    joined = re.sub(r"\\\n[ \t]*", " ", script)
    results: list[tuple[list[str], bool]] = []
    for raw_line in joined.splitlines():
        line = raw_line.strip()
        if not line or line.startswith("#"):
            continue
        for segment in re.split(r"\s*(?:&&|\|\||;)\s*", line):
            segment = segment.strip()
            if not segment:
                continue
            try:
                tokens = shlex.split(segment, comments=True)
            except ValueError:
                tokens = segment.split()
            if not tokens:
                continue
            # Skip leading env assignments or `setpriv ...` wrapper tokens before cargo/cross/python.
            cmd_idx: int | None = None
            kind: str | None = None
            for idx, tok in enumerate(tokens):
                if tok in ("cargo", "cross"):
                    cmd_idx = idx
                    kind = tok
                    break
                if tok.endswith("run_exact_cargo_test.py"):
                    cmd_idx = idx
                    kind = "exact"
                    break
            if cmd_idx is None:
                continue
            args = tokens[cmd_idx + 1 :]
            # Skip `cargo metadata`, `cargo fetch`, etc. where `-p` is not a package flag,
            # while inspecting all test/build/rustc/check commands and run_exact_cargo_test.py.
            if kind in ("cargo", "cross"):
                if not args or args[0] not in ("test", "build", "check", "rustc", "clippy"):
                    continue
                cargo_args = args[: args.index("--")] if "--" in args else args
                requires_lib = "--lib" in cargo_args
            else:
                cargo_args = args[: args.index("--")] if "--" in args else args
                requires_lib = "--lib" in cargo_args

            packages: list[str] = []
            j = 0
            while j < len(cargo_args):
                tok = cargo_args[j]
                if tok in ("-p", "--package") and j + 1 < len(cargo_args):
                    packages.append(cargo_args[j + 1])
                    j += 2
                    continue
                if tok.startswith("--package="):
                    packages.append(tok.split("=", 1)[1])
                j += 1
            if packages:
                results.append((packages, requires_lib))
    return results


def workspace_package_targets() -> dict[str, set[str]]:
    raw = subprocess.check_output(
        ["cargo", "metadata", "--locked", "--no-deps", "--offline", "--format-version", "1"],
        cwd=ROOT,
        text=True,
        encoding="utf-8",
    )
    metadata = json.loads(raw)
    return {
        pkg["name"]: {kind for target in pkg["targets"] for kind in target["kind"]}
        for pkg in metadata["packages"]
    }


def validate_cargo_packages_in_source(
    source: str, workspace_targets: dict[str, set[str]]
) -> list[str]:
    errors: list[str] = []
    for script in extract_run_scripts(source):
        for packages, requires_lib in extract_cargo_invocations(script):
            for pkg in packages:
                if pkg not in workspace_targets:
                    errors.append(f"unknown workspace package {pkg!r}")
                elif requires_lib and not (workspace_targets[pkg] & {"lib", "rlib", "proc-macro"}):
                    errors.append(f"package {pkg!r} invoked with --lib has no library target")
    return errors


def release_contract_errors(source: str) -> list[str]:
    errors: list[str] = []
    try:
        publish = job_block(source, "publish")
    except AssertionError as error:
        return [str(error)]

    needs_match = re.search(r"^    needs:\n(?P<body>(?:      - .+\n)+)", publish, re.MULTILINE)
    needs = (
        set(re.findall(r"^      - ([a-z0-9-]+)$", needs_match.group("body"), re.MULTILINE))
        if needs_match
        else set()
    )
    missing = PUBLISH_DEPENDENCIES - needs
    if missing:
        errors.append(f"publish does not depend on: {', '.join(sorted(missing))}")

    condition = re.search(
        r"^    if:[^\n]*\n(?P<body>.*?)(?=^    runs-on:)", publish, re.MULTILINE | re.DOTALL
    )
    expression = condition.group("body") if condition else ""
    if "!cancelled()" not in expression or "always()" in expression or "inputs.publish" not in expression:
        errors.append("publish condition must reject workflow cancellation and require publish=true")
    for dependency in PUBLISH_DEPENDENCIES:
        if f"needs.{dependency}.result == 'success'" not in expression:
            errors.append(f"publish condition does not require {dependency} to succeed")

    for gate, workflow in GATES.items():
        try:
            block = job_block(source, gate)
        except AssertionError as error:
            errors.append(str(error))
            continue
        if f"uses: ./{workflow}" not in block:
            errors.append(f"{gate} does not invoke {workflow}")
        if "commit: ${{ needs.validate.outputs.commit }}" not in block:
            errors.append(f"{gate} is not bound to validate.outputs.commit")
    return errors


def path_glob_has_matches(pattern: str) -> bool:
    if pattern.endswith("/**"):
        base = ROOT / pattern[:-3]
        return base.is_dir() and any(p.is_file() for p in base.rglob("*"))
    if "**" in pattern:
        return any(p.is_file() for p in ROOT.glob(pattern))
    return (ROOT / pattern).is_file() or any(p.is_file() for p in ROOT.glob(pattern))


class ReleaseRegressionContractTests(unittest.TestCase):
    def test_core_installs_and_checks_ripgrep_before_library_tests(self) -> None:
        install = CORE.index("- name: Install ripgrep for search tool tests")
        tests = CORE.index("cargo test --locked --lib")
        install_step = CORE[install:tests]
        self.assertIn("sudo apt-get install --yes ripgrep", install_step)
        self.assertIn("command -v rg", install_step)
        self.assertIn("rg --version", install_step)

    def test_windows_filter_covers_direct_build_inputs_for_both_source_triggers(self) -> None:
        pull_request_paths = trigger_paths(WINDOWS, "pull_request")
        push_paths = trigger_paths(WINDOWS, "push")
        self.assertEqual(pull_request_paths, push_paths)
        for path in (".cargo/**", "Cargo.toml", "Cargo.lock", "crates/codegen/config/src/paths.rs"):
            with self.subTest(path=path):
                self.assertIn(path, pull_request_paths)

    def test_windows_storage_path_filters_resolve_to_real_files(self) -> None:
        for pattern in trigger_paths(WINDOWS, "pull_request"):
            with self.subTest(pattern=pattern):
                self.assertTrue(
                    path_glob_has_matches(pattern),
                    f"windows-session-storage.yml path filter matches no files: {pattern!r}",
                )

    def test_windows_release_gate_remains_path_independent_and_mandatory(self) -> None:
        self.assertRegex(WINDOWS, r"(?m)^  workflow_call:\n    inputs:")
        self.assertEqual(release_contract_errors(RELEASE), [])

    def test_publish_dag_is_fail_closed_and_commit_bound(self) -> None:
        self.assertEqual(release_contract_errors(RELEASE), [])

    def test_missing_gate_dependency_is_rejected(self) -> None:
        changed = RELEASE.replace("      - windows-storage-regressions\n", "", 1)
        errors = release_contract_errors(changed)
        self.assertIn(
            "publish does not depend on: windows-storage-regressions",
            errors,
        )

    def test_a_skipped_gate_cannot_be_treated_as_success(self) -> None:
        changed = RELEASE.replace(
            "needs.windows-storage-regressions.result == 'success' &&",
            "",
            1,
        )
        errors = release_contract_errors(changed)
        self.assertIn(
            "publish condition does not require windows-storage-regressions to succeed",
            errors,
        )

    def test_workflow_cancellation_cannot_be_bypassed(self) -> None:
        changed = RELEASE.replace("!cancelled()", "always()", 1)
        errors = release_contract_errors(changed)
        self.assertIn(
            "publish condition must reject workflow cancellation and require publish=true",
            errors,
        )

    def test_reusable_gate_must_receive_the_validated_commit(self) -> None:
        changed = RELEASE.replace(
            "commit: ${{ needs.validate.outputs.commit }}",
            "commit: ${{ github.sha }}",
            1,
        )
        errors = release_contract_errors(changed)
        self.assertIn(
            "core-regressions is not bound to validate.outputs.commit",
            errors,
        )

    def test_each_reusable_gate_checks_out_and_verifies_its_commit(self) -> None:
        for workflow in GATES.values():
            with self.subTest(workflow=workflow):
                text = (ROOT / workflow).read_text(encoding="utf-8")
                self.assertIn("required: true\n        type: string", text)
                self.assertIn("ref: ${{ inputs.commit || github.sha }}", text)
                self.assertIn("EXPECTED_COMMIT: ${{ inputs.commit || github.sha }}", text)
                self.assertIn('[[ "$actual" == "$EXPECTED_COMMIT" ]]', text)

    def test_release_notes_path_is_crate_independent_and_synchronized(self) -> None:
        expected = "changelogs/${version}.md"
        self.assertIn(f'notes_file="{expected}"', RELEASE)
        self.assertIn(f'--notes-file "{expected}"', RELEASE)
        self.assertIn(f'release_notes="{expected}"', VALIDATE_RELEASE)
        self.assertNotIn("crates/codegen/shell/changelogs", RELEASE)
        self.assertNotIn("crates/codegen/shell/changelogs", VALIDATE_RELEASE)

    def test_workflow_cargo_packages_and_lib_targets_match_workspace_metadata(self) -> None:
        workspace_targets = workspace_package_targets()
        for workflow in WORKFLOW_FILES:
            with self.subTest(workflow=workflow.name):
                errors = validate_cargo_packages_in_source(
                    workflow.read_text(encoding="utf-8"), workspace_targets
                )
                self.assertEqual(errors, [])

    def test_cargo_package_parser_ignores_mkdir_and_rejects_bin_only_lib_test(self) -> None:
        workspace_targets = workspace_package_targets()
        sample = (
            "      - name: Safe mkdir and valid cli bin\n"
            "        run: |\n"
            "          mkdir -p dist\n"
            "          cargo test --locked -p cli --bin grow -- --lib\n"
        )
        self.assertEqual(validate_cargo_packages_in_source(sample, workspace_targets), [])

        bad_test = (
            "      - name: Invalid lib on bin-only cli\n"
            "        run: cargo test --locked --lib -p cli\n"
        )
        self.assertIn(
            "package 'cli' invoked with --lib has no library target",
            validate_cargo_packages_in_source(bad_test, workspace_targets),
        )

        bad_build = (
            "      - name: Invalid build --lib on bin-only cli\n"
            "        run: cargo build --locked --lib -p cli\n"
        )
        self.assertIn(
            "package 'cli' invoked with --lib has no library target",
            validate_cargo_packages_in_source(bad_build, workspace_targets),
        )

        self.assertFalse(path_glob_has_matches("crates/codegen/paths"))
        self.assertTrue(path_glob_has_matches("crates/codegen/paths/**"))

    def test_workflows_and_release_preflight_have_no_removed_v2_references(self) -> None:
        targets = [*WORKFLOW_FILES, ROOT / "scripts/validate-release.sh"]
        for path in targets:
            text = path.read_text(encoding="utf-8")
            for pattern in REMOVED_V2_PATTERNS:
                with self.subTest(path=path.name, pattern=pattern):
                    self.assertIsNone(
                        re.search(pattern, text),
                        f"{path.relative_to(ROOT)} still matches removed v2 pattern {pattern!r}",
                    )

    def test_native_smoke_script_wired_across_build_and_coordination_gates(self) -> None:
        self.assertTrue((ROOT / "scripts/test_cli_smoke.py").is_file())
        self.assertIn('python scripts/test_cli_smoke.py --binary "$bin"', BUILD_ONE)
        self.assertIn("python scripts/test_cli_smoke.py --binary $bin", BUILD_ONE)
        self.assertIn('python scripts/test_cli_smoke.py --binary "$binary"', LOCAL_COORD)

    def test_solaris_agent_uses_public_crates_io_without_private_ci_plumbing(self) -> None:
        cargo_toml = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
        cargo_lock = (ROOT / "Cargo.lock").read_text(encoding="utf-8")
        self.assertNotIn("LordCasser/solaris-agent", cargo_toml)
        self.assertRegex(
            cargo_toml,
            r'(?m)^solaris-agent\s*=\s*\{[^\n]*version\s*=\s*"[^"]+"[^\n]*default-features\s*=\s*false[^\n]*rustls-no-provider',
        )
        self.assertRegex(
            cargo_lock,
            r'(?ms)\[\[package\]\]\nname = "solaris-agent"\nversion = "[^"]+"\nsource = "registry\+https://github\.com/rust-lang/crates\.io-index"',
        )
        self.assertNotIn('name = "aws-lc-sys"', cargo_lock)
        self.assertNotIn('name = "aws-lc-rs"', cargo_lock)
        self.assertFalse((ROOT / "scripts/fetch-cargo-deps.sh").exists())

        stale_patterns = (
            "SOLARIS_AGENT_DEPLOY_KEY",
            "SOLARIS_AGENT_TOKEN",
            "fetch-cargo-deps.sh",
            "/opt/host-cargo-git",
        )
        for path in (*WORKFLOW_FILES, ROOT / "scripts/validate-release.sh"):
            text = path.read_text(encoding="utf-8")
            for needle in stale_patterns:
                with self.subTest(path=path.name, needle=needle):
                    self.assertNotIn(needle, text)

    def test_local_coordination_avoids_macos_arm64_release_pool_contention(self) -> None:
        native = job_block(LOCAL_COORD, "native")
        matrix_match = re.search(r"^\s+os:\s*\[([^\]]+)\]", native, re.MULTILINE)
        self.assertIsNotNone(matrix_match, "local-coordination native os matrix is missing")
        assert matrix_match is not None
        runners = [item.strip() for item in matrix_match.group(1).split(",")]
        self.assertEqual(runners, ["macos-15-intel", "ubuntu-24.04", "windows-2025"])
        self.assertNotIn("macos-15", runners)

        catalog_match = re.search(
            r"cat <<'JSONEOF'[^\n]*\n(?P<catalog>.*?)\n\s*JSONEOF",
            RELEASE,
            re.DOTALL,
        )
        self.assertIsNotNone(catalog_match, "release platform catalog heredoc is missing")
        assert catalog_match is not None
        catalog = json.loads(catalog_match.group("catalog"))
        macos_arm = next(entry for entry in catalog if entry["asset_platform"] == "macos-aarch64")
        self.assertEqual(macos_arm["runner"], "macos-15")
        self.assertTrue(macos_arm["smoke"])

    def test_release_push_guard_deduplicates_only_release_pushes_and_keeps_workflow_call_unconditional(
        self,
    ) -> None:
        expected_guard = (
            "    if: ${{ github.event_name != 'push' || "
            "!startsWith(github.event.head_commit.message, 'chore(release):') }}"
        )
        for name, source, job in (
            ("local-coordination.yml", LOCAL_COORD, "native"),
            ("core-regression.yml", CORE, "core"),
            ("windows-session-storage.yml", WINDOWS, "session-creation"),
        ):
            with self.subTest(workflow=name, job=job):
                block = job_block(source, job)
                self.assertIn(expected_guard, block.splitlines())

    def test_all_workflow_yamls_parse_cleanly(self) -> None:
        try:
            import yaml  # type: ignore[import-not-found]
        except ImportError:
            yaml = None

        if yaml is not None:
            for workflow in WORKFLOW_FILES:
                with self.subTest(workflow=workflow.name):
                    yaml.safe_load(workflow.read_text(encoding="utf-8"))
            return

        ruby = shutil.which("ruby")
        if ruby is not None:
            result = subprocess.run(
                [
                    ruby,
                    "-e",
                    'require "yaml"; ARGV.each { |p| YAML.parse_file(p) }',
                    *(str(p) for p in WORKFLOW_FILES),
                ],
                text=True,
                encoding="utf-8",
                capture_output=True,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            return

        if os.name == "posix":
            self.fail("YAML validation requires PyYAML or ruby on POSIX runners")
        self.skipTest("Neither PyYAML nor ruby is available on Windows")


if __name__ == "__main__":
    unittest.main()
