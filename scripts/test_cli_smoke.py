#!/usr/bin/env python3
"""Hermetic real-binary Grow v3 CLI smoke & multi-conversation regression (stdlib only).

Run: python3 scripts/test_cli_smoke.py --binary target/debug/grow
Uses an isolated GROW_HOME, a fresh git workspace, and a local loopback mock
provider (OpenAI Chat Completions SSE). Never contacts external networks or paid APIs.
"""

from __future__ import annotations

import argparse
import http.server
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import threading
from typing import Any


MARKER_CONTENT = "MARKER_CONTENT_V3_SMOKE"
PARENT_TURN1_PROMPT = "SMOKE_PARENT_TURN1: read smoke_marker.txt and delegate explore check"
PARENT_TURN2_PROMPT = "SMOKE_PARENT_RESUME: confirm prior turn context"
CHILD_TASK_PROMPT = "Title: smoke child\nSMOKE_CHILD_TASK: verify child path"
CHILD_ANSWER = "CHILD_DONE_SENTINEL"
PARENT_TURN1_ANSWER = "PARENT_TURN1_DONE"
PARENT_TURN2_ANSWER = "PARENT_TURN2_DONE"


def message_text(message: dict[str, Any]) -> str:
    content = message.get("content")
    if isinstance(content, str):
        return content
    if isinstance(content, list):
        parts: list[str] = []
        for item in content:
            if isinstance(item, dict):
                text = item.get("text")
                if isinstance(text, str):
                    parts.append(text)
            elif isinstance(item, str):
                parts.append(item)
        return "\n".join(parts)
    return ""


def extract_spawned_conversation_id(tool_texts: list[str]) -> str:
    for text in reversed(tool_texts):
        try:
            parsed = json.loads(text)
        except ValueError:
            parsed = None
        if isinstance(parsed, dict):
            cid = parsed.get("conversationId")
            if isinstance(cid, str) and cid:
                return cid
        match = re.search(r'"conversationId"\s*:\s*"([^"]+)"', text)
        if match:
            return match.group(1)
    raise AssertionError(f"could not locate spawned conversationId in tool results: {tool_texts!r}")


class MockModelServer(http.server.ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self) -> None:
        super().__init__(("127.0.0.1", 0), MockModelHandler)
        self.lock = threading.Lock()
        self.requests: list[dict[str, Any]] = []
        self.errors: list[str] = []
        self.child_id: str | None = None
        self.saw_read_result = False
        self.saw_child_turn = False
        self.saw_child_result_in_parent = False
        self.saw_resume_history = False
        threading.Thread(target=self.serve_forever, daemon=True).start()

    @property
    def base_url(self) -> str:
        return f"http://127.0.0.1:{self.server_port}/v1"

    def close(self) -> None:
        self.shutdown()
        self.server_close()


class MockModelHandler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args: Any) -> None:
        pass

    def do_POST(self) -> None:
        try:
            self._handle_post()
        except Exception as exc:  # noqa: BLE001
            with self.server.lock:
                self.server.errors.append(f"mock handler exception: {exc!r}")
            try:
                payload = json.dumps({"error": {"message": str(exc)}}).encode("utf-8")
                self.send_response(500)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)
            except (BrokenPipeError, ConnectionResetError):
                pass

    def _handle_post(self) -> None:
        length = int(self.headers.get("Content-Length", "0"))
        body = json.loads(self.rfile.read(length).decode("utf-8"))
        if not self.path.endswith("/chat/completions"):
            self.send_response(404)
            self.end_headers()
            return

        tools = body.get("tools") or []
        messages = body.get("messages") or []
        all_texts = "\n".join(message_text(m) for m in messages)
        user_texts = [message_text(m) for m in messages if m.get("role") == "user"]
        assistant_texts = [message_text(m) for m in messages if m.get("role") == "assistant"]
        tool_texts = [message_text(m) for m in messages if m.get("role") == "tool"]

        tool_call: tuple[str, str, dict[str, Any]] | None = None
        answer: str | None = None

        with self.server.lock:
            self.server.requests.append(body)

        if not tools:
            if "generating the session title" in all_texts:
                answer = json.dumps({"session_title": "Smoke Title"})
            elif "Summarize the delegated coding task" in all_texts:
                answer = json.dumps({"task_title": "Smoke child task"})
            else:
                answer = "SIDEBAND_OK"
        elif any("SMOKE_PARENT_RESUME" in text for text in user_texts):
            if any(PARENT_TURN1_ANSWER in text for text in assistant_texts):
                with self.server.lock:
                    self.server.saw_resume_history = True
            else:
                with self.server.lock:
                    self.server.errors.append(
                        f"resume turn did not replay prior assistant answer: {assistant_texts!r}"
                    )
            answer = PARENT_TURN2_ANSWER
        elif any("SMOKE_CHILD_TASK" in text for text in user_texts) and not any(
            "SMOKE_PARENT_TURN1" in text for text in user_texts
        ):
            with self.server.lock:
                self.server.saw_child_turn = True
            answer = CHILD_ANSWER
        elif any("SMOKE_PARENT_TURN1" in text for text in user_texts):
            if not any(MARKER_CONTENT in text for text in tool_texts):
                tool_call = ("call_smoke_read", "read_file", {"target_file": "smoke_marker.txt"})
            elif not any("conversationId" in text for text in tool_texts):
                with self.server.lock:
                    self.server.saw_read_result = True
                tool_call = (
                    "call_smoke_spawn",
                    "conversation_spawn",
                    {"profileId": "explore", "prompt": CHILD_TASK_PROMPT},
                )
            elif not any(CHILD_ANSWER in text for text in tool_texts):
                cid = extract_spawned_conversation_id(tool_texts)
                with self.server.lock:
                    self.server.child_id = cid
                tool_call = (
                    f"call_smoke_observe_{len(tool_texts)}",
                    "conversation_observe",
                    {"conversationIds": [cid], "wait": True, "timeoutMs": 30000},
                )
            else:
                with self.server.lock:
                    self.server.saw_child_result_in_parent = True
                answer = PARENT_TURN1_ANSWER
        else:
            with self.server.lock:
                self.server.errors.append(f"unexpected model request: user_texts={user_texts!r}")
            answer = "UNEXPECTED_SMOKE_REQUEST"

        model = body.get("model", "test-model")
        if tool_call is not None:
            call_id, name, arguments = tool_call
            chunks = [
                {
                    "id": f"chatcmpl-{call_id}",
                    "object": "chat.completion.chunk",
                    "created": 1700000000,
                    "model": model,
                    "choices": [
                        {
                            "index": 0,
                            "delta": {
                                "role": "assistant",
                                "tool_calls": [
                                    {
                                        "index": 0,
                                        "id": call_id,
                                        "type": "function",
                                        "function": {
                                            "name": name,
                                            "arguments": json.dumps(arguments),
                                        },
                                    }
                                ],
                            },
                            "finish_reason": "tool_calls",
                        }
                    ],
                }
            ]
        else:
            chunks = [
                {
                    "id": "chatcmpl-text",
                    "object": "chat.completion.chunk",
                    "created": 1700000000,
                    "model": model,
                    "choices": [
                        {
                            "index": 0,
                            "delta": {"role": "assistant", "content": answer or ""},
                            "finish_reason": "stop",
                        }
                    ],
                }
            ]
        chunks.append(
            {
                "id": "chatcmpl-usage",
                "object": "chat.completion.chunk",
                "created": 1700000000,
                "model": model,
                "choices": [],
                "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15},
            }
        )

        try:
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            for chunk in chunks:
                self.wfile.write(f"data: {json.dumps(chunk)}\n\n".encode("utf-8"))
            self.wfile.write(b"data: [DONE]\n\n")
        except (BrokenPipeError, ConnectionResetError):
            pass


def extract_session_title_from_journal(journal_path: Path) -> str:
    latest_meta: dict[str, Any] = {}
    for line in journal_path.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if not line:
            continue
        parsed = json.loads(line)
        ws_meta = (parsed.get("workingSet") or {}).get("session:meta")
        if isinstance(ws_meta, dict) and isinstance(ws_meta.get("metadata"), dict):
            latest_meta = ws_meta["metadata"]
        for change in parsed.get("changes") or []:
            if isinstance(change, dict) and change.get("id") == "session:meta":
                val = change.get("value")
                if isinstance(val, dict) and isinstance(val.get("metadata"), dict):
                    latest_meta = val["metadata"]
    for key in ("title", "lastPrompt"):
        val = latest_meta.get(key)
        if isinstance(val, str) and val.strip() and val.strip() != "Untitled session":
            return val
    raise AssertionError(f"could not resolve persisted session title from {journal_path}: {latest_meta!r}")


def check(condition: Any, message: Any) -> None:
    if not condition:
        raise AssertionError(message)


def run_cli(
    binary: Path,
    args: list[str],
    *,
    cwd: Path,
    env: dict[str, str],
    timeout: int = 90,
) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [str(binary), *args],
        cwd=str(cwd),
        env=env,
        text=True,
        encoding="utf-8",
        errors="strict",
        capture_output=True,
        timeout=timeout,
    )


def assert_ok(proc: subprocess.CompletedProcess[str], label: str) -> None:
    if proc.returncode != 0:
        raise AssertionError(
            f"{label} exited with {proc.returncode}\n"
            f"--- stdout ---\n{proc.stdout}\n"
            f"--- stderr ---\n{proc.stderr}"
        )


def build_clean_env(home: Path) -> dict[str, str]:
    env = dict(os.environ)
    for proxy_var in (
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
    ):
        env.pop(proxy_var, None)
    env.update(
        {
            "GROW_HOME": str(home),
            "GROW_DISABLE_AUTOUPDATER": "1",
            "NO_PROXY": "127.0.0.1,localhost",
            "no_proxy": "127.0.0.1,localhost",
            "PYTHONUTF8": "1",
        }
    )
    return env


def run_smoke(binary: Path, root: Path) -> None:
    server = MockModelServer()
    try:
        home = root / "grow-home"
        home.mkdir()
        workspace = root / "workspace"
        workspace.mkdir()
        subprocess.run(["git", "init", "-q", str(workspace)], check=True)
        (workspace / "smoke_marker.txt").write_text(f"{MARKER_CONTENT}\n", encoding="utf-8")

        (home / "config.toml").write_text(
            f'''[models]
default = "mock/test-model"

[provider.mock]
api_backend = "chat_completions"

[provider.mock.options]
base_url = "{server.base_url}"
api_key = "smoke-test-key"

[provider.mock.models.test-model]
name = "test-model"
context_window = 128000
''',
            encoding="utf-8",
        )

        env = build_clean_env(home)

        # 1. CLI version identity and JSON version output.
        ver = run_cli(binary, ["--version"], cwd=workspace, env=env)
        assert_ok(ver, "grow --version")
        check(ver.stdout.strip().startswith("grow "), ver.stdout)

        ver_json = run_cli(binary, ["version", "--json"], cwd=workspace, env=env)
        assert_ok(ver_json, "grow version --json")
        ver_payload = json.loads(ver_json.stdout)
        check(bool(ver_payload.get("currentVersion")), ver_payload)
        check(bool(ver_payload.get("channel")), ver_payload)
        print("PASS CLI --version and version --json", flush=True)

        # 2. Doctor JSON diagnostic report in isolated GROW_HOME.
        doctor = run_cli(binary, ["doctor", "--json"], cwd=workspace, env=env)
        assert_ok(doctor, "grow doctor --json")
        doctor_payload = json.loads(doctor.stdout)
        check(doctor_payload.get("schemaVersion") == "1", doctor_payload)
        print("PASS grow doctor --json", flush=True)

        # 3. Real headless turn: read_file + conversation_spawn + conversation_observe.
        turn1 = run_cli(
            binary,
            [
                "-p",
                PARENT_TURN1_PROMPT,
                "--output-format",
                "json",
                "--permission-mode",
                "always-approve",
                "--trust",
                "--cwd",
                str(workspace),
            ],
            cwd=workspace,
            env=env,
        )
        assert_ok(turn1, "grow -p turn 1")
        turn1_json = json.loads(turn1.stdout)
        check(turn1_json.get("stopReason") == "end_turn", turn1_json)
        check(turn1_json.get("text") == PARENT_TURN1_ANSWER, turn1_json)
        session_id = turn1_json.get("sessionId")
        check(isinstance(session_id, str) and bool(session_id), turn1_json)
        usage = turn1_json.get("usage") or {}
        check(usage.get("full_input_tokens", 0) > 0, turn1_json)
        check(server.saw_read_result, "read_file tool result did not reach model")
        check(server.saw_child_turn, "spawned child conversation did not execute")
        check(server.saw_child_result_in_parent, "conversation_observe did not return child output")
        check(bool(server.child_id), "missing spawned child conversationId")
        print("PASS headless -p read_file + conversation_spawn/conversation_observe", flush=True)

        # 4. Session listing observes the persisted Solaris session.
        listed = run_cli(binary, ["sessions", "list"], cwd=workspace, env=env)
        assert_ok(listed, "grow sessions list")
        check(session_id in listed.stdout, (session_id, listed.stdout))
        print("PASS grow sessions list observes persisted session", flush=True)

        # 5. Cold resume across process restart replays prior history.
        turn2 = run_cli(
            binary,
            [
                "-p",
                PARENT_TURN2_PROMPT,
                "--resume",
                session_id,
                "--output-format",
                "json",
                "--permission-mode",
                "always-approve",
                "--trust",
                "--cwd",
                str(workspace),
            ],
            cwd=workspace,
            env=env,
        )
        assert_ok(turn2, "grow -p --resume turn 2")
        turn2_json = json.loads(turn2.stdout)
        check(turn2_json.get("stopReason") == "end_turn", turn2_json)
        check(turn2_json.get("text") == PARENT_TURN2_ANSWER, turn2_json)
        check(turn2_json.get("sessionId") == session_id, turn2_json)
        check(server.saw_resume_history, "resumed turn did not receive Turn 1 history")
        print("PASS cold --resume across process restart", flush=True)

        # 6. Atomic multi-agent transcript export + fail-closed collision check.
        export_dir = root / "exported-transcript"
        exported = run_cli(binary, ["export", session_id, str(export_dir)], cwd=workspace, env=env)
        assert_ok(exported, "grow export")
        parent_md = (export_dir / "transcript.md").read_text(encoding="utf-8")
        parent_json = json.loads((export_dir / "transcript.json").read_text(encoding="utf-8"))
        child_md = (export_dir / "subagents" / server.child_id / "transcript.md").read_text(
            encoding="utf-8"
        )
        check(PARENT_TURN1_ANSWER in parent_md and PARENT_TURN2_ANSWER in parent_md, parent_md)
        check(CHILD_ANSWER not in parent_md, "child transcript leaked into parent transcript.md")
        check(CHILD_ANSWER in child_md, child_md)
        check(PARENT_TURN2_ANSWER not in child_md, "parent transcript leaked into child transcript.md")
        check(parent_json.get("sessionId") == session_id, parent_json)

        # Exporting again into the same existing target must fail closed without overwriting.
        sentinel_marker = "\n<!-- existing-export-sentinel -->\n"
        (export_dir / "transcript.md").write_text(parent_md + sentinel_marker, encoding="utf-8")
        collision = run_cli(binary, ["export", session_id, str(export_dir)], cwd=workspace, env=env)
        check(
            collision.returncode != 0,
            f"grow export unexpectedly overwrote existing target {export_dir}:\n"
            f"stdout={collision.stdout}\nstderr={collision.stderr}",
        )
        check(
            (export_dir / "transcript.md").read_text(encoding="utf-8").endswith(sentinel_marker),
            "existing transcript.md was modified on export collision",
        )
        print("PASS grow export multi-agent tree and no-replace collision rejection", flush=True)

        # 7. Worktree resume isolation: title and bare `--resume` never cross directories,
        #    relative `--cwd` normalizes cleanly, and explicit ID stays in its original cwd.
        subprocess.run(["git", "-C", str(workspace), "add", "smoke_marker.txt"], check=True)
        subprocess.run(
            [
                "git",
                "-C",
                str(workspace),
                "-c",
                "user.name=Smoke",
                "-c",
                "user.email=smoke@example.com",
                "commit",
                "-q",
                "-m",
                "init",
            ],
            check=True,
        )
        worktree_b = root / "worktree-b"
        subprocess.run(
            ["git", "-C", str(workspace), "worktree", "add", "-q", "-b", "wt-b", str(worktree_b)],
            check=True,
        )

        title_a = extract_session_title_from_journal(
            home / "state" / "sessions" / session_id / "journal.jsonl"
        )
        with server.lock:
            requests_before = len(server.requests)

        # 7a. Title present only in workspace A MUST fail closed in worktree B.
        cross_title = run_cli(
            binary,
            [
                "-p",
                "SHOULD_NOT_SEND_TITLE",
                "--resume",
                title_a,
                "--output-format",
                "json",
                "--cwd",
                str(worktree_b),
            ],
            cwd=worktree_b,
            env=env,
        )
        check(
            cross_title.returncode != 0,
            f"headless --resume by foreign title unexpectedly succeeded:\n"
            f"stdout={cross_title.stdout}\nstderr={cross_title.stderr}",
        )
        cross_title_json = json.loads(cross_title.stdout)
        check(cross_title_json.get("type") == "error", cross_title_json)
        check(
            "no session id or title matched" in cross_title_json.get("message", ""),
            cross_title_json,
        )

        # 7b. Bare `--resume` in empty worktree B MUST fail closed (not hijack A).
        bare_resume = run_cli(
            binary,
            [
                "-p",
                "SHOULD_NOT_SEND_BARE",
                "--resume",
                "--output-format",
                "json",
            ],
            cwd=worktree_b,
            env=env,
        )
        check(
            bare_resume.returncode != 0,
            f"headless bare --resume in empty worktree unexpectedly succeeded:\n"
            f"stdout={bare_resume.stdout}\nstderr={bare_resume.stderr}",
        )
        bare_resume_json = json.loads(bare_resume.stdout)
        check(bare_resume_json.get("type") == "error", bare_resume_json)
        check(
            "No session found for current directory" in bare_resume_json.get("message", ""),
            bare_resume_json,
        )

        # 7c. Relative `--cwd` normalizes after chdir (fails with title miss, not ENOENT).
        rel_cwd_miss = run_cli(
            binary,
            [
                "-p",
                "SHOULD_NOT_SEND_REL",
                "--cwd",
                "./worktree-b",
                "--resume",
                title_a,
                "--output-format",
                "json",
            ],
            cwd=root,
            env=env,
        )
        check(rel_cwd_miss.returncode != 0, (rel_cwd_miss.stdout, rel_cwd_miss.stderr))
        rel_cwd_json = json.loads(rel_cwd_miss.stdout)
        check(
            "no session id or title matched" in rel_cwd_json.get("message", ""),
            rel_cwd_json,
        )

        with server.lock:
            check(
                len(server.requests) == requests_before,
                f"failed cross-worktree resume leaked model request(s): "
                f"{len(server.requests) - requests_before}",
            )

        # 7d. Explicit session ID resolves cross-directory and keeps session A's original cwd.
        cross_id = run_cli(
            binary,
            [
                "-p",
                PARENT_TURN2_PROMPT,
                "--resume",
                session_id,
                "--cwd",
                str(worktree_b),
                "--output-format",
                "streaming-messages-json",
                "--permission-mode",
                "always-approve",
                "--trust",
            ],
            cwd=worktree_b,
            env=env,
        )
        assert_ok(cross_id, "grow -p --resume <explicit-id> from worktree B")
        stream_lines = [
            json.loads(line) for line in cross_id.stdout.splitlines() if line.strip()
        ]
        init_line = next(
            (l for l in stream_lines if l.get("type") == "system" and l.get("subtype") == "init"),
            None,
        )
        check(init_line is not None, stream_lines)
        check(init_line.get("session_id") == session_id, init_line)
        check(
            Path(init_line.get("cwd", "")).resolve() == workspace.resolve(),
            (init_line.get("cwd"), str(workspace.resolve())),
        )
        result_line = next((l for l in stream_lines if l.get("type") == "result"), None)
        check(result_line is not None and not result_line.get("is_error"), stream_lines)
        print("PASS worktree --resume scoping, relative --cwd, and explicit-ID original cwd", flush=True)

        check(not server.errors, f"mock server recorded protocol errors: {server.errors!r}")
    finally:
        server.close()


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--keep", action="store_true", help="retain temporary fixtures")
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    if args.keep:
        root = Path(
            tempfile.mkdtemp(
                prefix="grow-cli-smoke-",
                dir="/tmp" if os.name == "posix" else None,
            )
        )
        print(f"Fixtures: {root}", flush=True)
        run_smoke(binary, root)
    else:
        with tempfile.TemporaryDirectory(
            prefix="grow-cli-smoke-",
            dir="/tmp" if os.name == "posix" else None,
        ) as directory:
            run_smoke(binary, Path(directory))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
