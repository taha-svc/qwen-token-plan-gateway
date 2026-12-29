"""End-to-end tests for publish_gate.py: a real throwaway git repository, and a fake
CodeRabbit CLI and a fake OpenAI-compatible endpoint (the fallback reviewer). Run: python3 -m unittest discover scripts/publish-gate

Secret-shaped strings are assembled at runtime so this file itself passes the scan."""
import http.server
import io
import json
import os
import subprocess
import tempfile
import threading
import unittest
from contextlib import redirect_stdout
from pathlib import Path

import publish_gate as gate

FAKE_KEY = "sk-" + "A1b2C3d4" * 4
FAKE_GATEWAY_KEY = "tpg_" + "0f" * 32


class Repo:
    def __init__(self):
        self.dir = tempfile.TemporaryDirectory()
        self.path = Path(self.dir.name)
        self.git("init", "-q", "-b", "main")
        self.git("config", "user.name", "Dev")
        self.git("config", "user.email", "")
        self.git("config", "user.useConfigOnly", "false")
        self.base = self.commit({"README.md": "hello\n"}, "initial")

    def git(self, *args: str) -> str:
        return subprocess.run(["git", *args], cwd=self.path, check=True, capture_output=True, text=True).stdout.strip()

    def commit(self, files: dict, message: str, email: str = "") -> str:
        for name, text in files.items():
            (self.path / name).parent.mkdir(parents=True, exist_ok=True)
            (self.path / name).write_text(text)
        self.git("add", "-A")
        self.git("-c", f"user.email={email}", "commit", "-q", "-m", message)
        return self.git("rev-parse", "HEAD")


def run(argv: list[str], cwd: Path, env: dict | None = None) -> tuple[int, str]:
    out = io.StringIO()
    old_cwd, old_env = os.getcwd(), dict(os.environ)
    os.chdir(cwd)
    os.environ.update(env or {})
    try:
        with redirect_stdout(out):
            code = gate.main(["publish_gate.py", *argv])
    finally:
        os.chdir(old_cwd)
        os.environ.clear()
        os.environ.update(old_env)
    return code, out.getvalue()


class ScanTests(unittest.TestCase):
    def setUp(self):
        self.repo = Repo()

    def tearDown(self):
        self.repo.dir.cleanup()

    def scan(self, private: str = "# none") -> tuple[int, str]:
        return run(["scan", self.repo.base, "HEAD"], self.repo.path, {"PUBLISH_PRIVATE_PATTERNS": private})

    def test_clean_commits_pass(self):
        self.repo.commit({"src/lib.rs": "fn main() {}\n// see https://example.com\n"}, "add code")
        code, out = self.scan("my-secret-host\\.lan")
        self.assertEqual(code, 0, out)
        self.assertIn("scanned 1 commit(s)", out)

    def test_secret_formats_block_without_printing_them(self):
        self.repo.commit({"config.toml": f'key = "{FAKE_KEY}"\n', "keys.txt": f"{FAKE_GATEWAY_KEY}\n"}, "oops")
        code, out = self.scan()
        self.assertEqual(code, 1)
        self.assertIn("config.toml:1: OpenAI-style API key", out)
        self.assertIn("keys.txt:1: gateway client key", out)
        self.assertNotIn(FAKE_KEY, out)
        self.assertNotIn(FAKE_GATEWAY_KEY[8:], out)

    def test_private_patterns_cover_paths_headers_and_earlier_commits(self):
        self.repo.commit({"docs/notes.md": "deploy to box.home.lan\n"}, "first")
        self.repo.commit({"homelab/x.md": "fine\n"}, "second", email="me@personal.example")
        self.repo.commit({"docs/notes.md": "deploy to your host\n"}, "remove it again")
        code, out = self.scan("# hosts\nhome\\.lan\nhomelab\npersonal\\.example")
        self.assertEqual(code, 1)
        self.assertIn("docs/notes.md:1: private pattern #2", out, "a line removed later still blocks: it is in history")
        self.assertIn("homelab/x.md: private pattern #3", out, "file paths are scanned")
        self.assertIn("commit header: private pattern #4", out, "author emails are scanned")
        self.assertNotIn("home.lan", out.replace("home\\.lan", ""))

    def test_allow_marker_exempts_secret_rules_only(self):
        self.repo.commit({"tests/fixture.rs": f'let k = "{FAKE_KEY}"; // publish-gate: allow\nlet h = "box.home.lan"; // publish-gate: allow\n'}, "fixture")
        code, out = self.scan("home\\.lan")
        self.assertEqual(code, 1)
        self.assertNotIn("OpenAI-style", out)
        self.assertIn("private pattern #1", out)

    def test_binaries_are_scanned_as_bytes_and_artifacts_blocked(self):
        blob = b"\x00\x01\x89PNG" + b"/srv/box.home.lan/x.py" + b"\x00" + FAKE_GATEWAY_KEY.encode() + b"\xff"
        (self.repo.path / "data.bin").write_bytes(blob)
        self.repo.commit({"tool/__pycache__/m.cpython-312.pyc": "compiled\n"}, "binaries")
        code, out = self.scan("home\\.lan")
        self.assertEqual(code, 1, out)
        self.assertIn("data.bin (binary): private pattern #1", out)
        self.assertIn("data.bin (binary): gateway client key", out)
        self.assertIn("tool/__pycache__/m.cpython-312.pyc: build artifact", out)

    def test_deleting_a_binary_is_not_an_error(self):
        (self.repo.path / "old.bin").write_bytes(b"\x00\x01")
        self.repo.commit({}, "add binary")
        self.repo.git("rm", "-q", "old.bin")
        self.repo.git("commit", "-q", "-m", "drop binary")
        code, out = self.scan()
        self.assertEqual(code, 0, out)

    def test_merges_are_scanned_against_their_first_parent(self):
        self.repo.git("checkout", "-q", "-b", "side")
        self.repo.commit({"side.txt": f"{FAKE_GATEWAY_KEY}\n"}, "side")
        self.repo.git("checkout", "-q", "main")
        self.repo.commit({"main.txt": "x\n"}, "main work")
        self.repo.git("merge", "-q", "--no-ff", "-m", "merge", "side")
        code, out = self.scan()
        self.assertEqual(code, 1)
        self.assertIn("side.txt:1: gateway client key", out)

    def test_diverged_history_and_bad_patterns_cannot_check(self):
        self.repo.commit({"a.txt": "a\n"}, "a")
        code, out = run(["scan", "HEAD", self.repo.base], self.repo.path, {"PUBLISH_PRIVATE_PATTERNS": "# none"})
        self.assertEqual(code, 2, out)
        self.assertIn("not an ancestor", out)
        code, out = self.scan("(unclosed")
        self.assertEqual(code, 2)
        self.assertIn("line 1 is not a valid regex", out)
        code, out = self.scan("")
        self.assertEqual(code, 2, "an unset pattern list fails instead of skipping the check")
        self.assertIn("PUBLISH_PRIVATE_PATTERNS is empty", out)

    def test_content_that_looks_like_diff_headers_is_still_scanned(self):
        self.repo.commit({"notes.diff": f"++ b/{FAKE_GATEWAY_KEY}\nBinary files a/x and b/y differ\nok\n", "odd name ?.txt": "box.home.lan\n"}, "tricky")
        code, out = self.scan("home\\.lan")
        self.assertEqual(code, 1, out)
        self.assertIn("notes.diff:1: gateway client key", out)
        self.assertIn("odd name ?.txt:1: private pattern #1", out)


FAKE_CODERABBIT = r"""#!/usr/bin/env python3
import json, os, sys
log = os.environ["FAKE_CR_LOG"]
with open(log, "a") as f:
    f.write(json.dumps({"argv": sys.argv[1:], "home": os.environ["HOME"], "cwd_head": os.popen("git rev-parse HEAD").read().strip(), "env": sorted(os.environ)}) + "\n")
scenario = os.environ["FAKE_CR_SCENARIO"]
emit = lambda e: print(json.dumps(e), flush=True)
emit({"type": "review_context", "workingDirectory": os.getcwd()})
if scenario == "pass":
    emit({"type": "finding", "severity": "minor", "fileName": "src/a.rs", "startLine": 1, "title": "naming", "comment": "consider a clearer name"})
    emit({"type": "complete", "status": "review_completed", "gate": {"threshold": "major", "status": "passed", "blockingFindings": 0}})
    sys.exit(0)
if scenario == "blocked":
    emit({"type": "finding", "severity": "critical", "fileName": "src/a.rs", "startLine": 2, "title": "Home path committed", "comment": "Leaks " + "x9" * 20})
    emit({"type": "complete", "status": "review_completed", "gate": {"threshold": "major", "status": "blocked", "blockingFindings": 1}})
    sys.exit(2)
if scenario == "rate_limited":
    emit({"type": "error", "errorType": "rate_limit", "message": "Rate limit exceeded, try again in 12 minutes"})
    sys.exit(1)
if scenario == "reused":
    emit({"type": "complete", "status": "review_completed", "reused": True, "gate": {"threshold": "major", "status": "incomplete"}})
    sys.exit(1)
if scenario == "reused_passed":
    emit({"type": "complete", "status": "review_completed", "reused": True, "gate": {"threshold": "major", "status": "passed"}})
    sys.exit(0)
if scenario == "per_commit":
    subject = os.popen("git show -s --format=%s HEAD").read().strip()
    if "bad" in subject:
        emit({"type": "finding", "severity": "major", "fileName": "x", "title": "bad commit"})
        emit({"type": "complete", "status": "review_completed", "gate": {"threshold": "major", "status": "blocked", "blockingFindings": 1}})
        sys.exit(2)
    emit({"type": "complete", "status": "review_completed", "gate": {"threshold": "major", "status": "passed"}})
    sys.exit(0)
if scenario == "incomplete_with_blocker":
    emit({"type": "finding", "severity": "major", "fileName": "x", "title": "blocker"})
    emit({"type": "complete", "status": "review_completed", "gate": {"threshold": "major", "status": "incomplete", "blockingFindings": 1}})
    sys.exit(1)
if scenario == "first":
    base = sys.argv[sys.argv.index("--base-commit") + 1]
    files = os.popen("git diff --name-only " + base + " HEAD").read().split()
    emit({"type": "finding", "severity": "info", "fileName": ",".join(sorted(files)), "title": "seen"})
    emit({"type": "complete", "status": "review_completed", "gate": {"threshold": "major", "status": "passed"}})
    sys.exit(0)
if scenario == "lying":
    emit({"type": "complete", "status": "review_completed", "outcome": "failed"})
    sys.exit(0)
if scenario == "skipped":
    emit({"type": "complete", "status": "review_skipped", "findings": 0})
    sys.exit(0)
print("auth failed: invalid API key", file=sys.stderr)
sys.exit(1)
"""


class ReviewTests(unittest.TestCase):
    def setUp(self):
        self.repo = Repo()
        self.head = self.repo.commit({"src/a.rs": "fn a() {}\n"}, "add a")
        self.bin = self.repo.path.parent / f"{self.repo.path.name}-coderabbit"
        self.bin.write_text(FAKE_CODERABBIT)
        self.bin.chmod(0o755)
        self.log = self.repo.path.parent / f"{self.repo.path.name}-cr.log"
        self.home = tempfile.TemporaryDirectory()
        self.addCleanup(self.home.cleanup)
        self.addCleanup(lambda: (self.bin.unlink(missing_ok=True), self.log.unlink(missing_ok=True)))

    def review(self, scenario: str, base: str | None = None, home: str | None = None) -> tuple[int, str]:
        env = {"CODERABBIT_BIN": str(self.bin), "FAKE_CR_LOG": str(self.log), "FAKE_CR_SCENARIO": scenario,
               "CODERABBIT_HOME": self.home.name if home is None else home}
        return run(["review", self.repo.base if base is None else base, "HEAD"], self.repo.path, env)

    def calls(self) -> list[dict]:
        return [json.loads(line) for line in self.log.read_text().splitlines()] if self.log.exists() else []

    def test_a_passed_gate_publishes_and_reports_lesser_findings(self):
        code, out = self.review("pass")
        self.assertEqual(code, 0, out)
        self.assertIn("[minor] src/a.rs:1: naming", out)
        call = self.calls()[0]
        argv = call["argv"]
        for flag in ["--agent", "--fresh", "--committed"]:
            self.assertIn(flag, argv)
        self.assertEqual(argv[argv.index("--base-commit") + 1], f"{self.head}^", "reviewed against its parent")
        self.assertEqual(argv[argv.index("--gate") + 1], "major")
        self.assertNotIn("--use-credits", argv, "never spends paid credits")
        self.assertNotIn("--api-key", argv)
        self.assertEqual(call["home"], self.home.name, "the CLI runs with the login directory as its home")
        instructions = Path(argv[argv.index("-c") + 1])
        self.assertFalse(instructions.is_relative_to(self.home.name), "nothing is written into the login directory")
        self.assertFalse(instructions.exists(), "the instructions file is removed afterwards")
        self.assertEqual(call["cwd_head"], self.head, "it reviews the commit being published")

    def test_no_credentials_reach_coderabbit(self):
        code, out = run(["review", self.repo.base, "HEAD"], self.repo.path, {
            "CODERABBIT_BIN": str(self.bin), "FAKE_CR_LOG": str(self.log), "FAKE_CR_SCENARIO": "pass",
            "CODERABBIT_HOME": self.home.name, "GIT_SSH_COMMAND": "ssh -i /tmp/deploy-key",
            "PUBLISH_PRIVATE_PATTERNS": "secret-host", "REGISTRY_TOKEN": "t", "FAKE_KEEP": "kept"})
        self.assertEqual(code, 0, out)
        env = self.calls()[0]["env"]
        for name in ["GIT_SSH_COMMAND", "PUBLISH_PRIVATE_PATTERNS", "REGISTRY_TOKEN"]:
            self.assertNotIn(name, env)
        self.assertIn("FAKE_KEEP", env)

    def test_the_reason_for_an_incomplete_review_is_shown(self):
        code, out = self.review("lying")
        self.assertEqual(code, 2)
        self.assertIn('"outcome": "failed"', out)

    def test_a_blocked_gate_blocks_and_redacts(self):
        code, out = self.review("blocked")
        self.assertEqual(code, 1)
        self.assertIn("[critical] src/a.rs:2: Home path committed", out)
        self.assertIn("gate blocked", out)
        self.assertNotIn("x9" * 20, out, "token-like text in findings is redacted")

    def test_anything_but_a_complete_passed_review_fails_closed(self):
        for scenario, expect in [("rate_limited", "Rate limit exceeded"), ("reused", "earlier review instead of running a new one"),
                                 ("reused_passed", "earlier review instead of running a new one"),
                                 ("lying", "didn't complete"), ("broken", "invalid API key")]:
            code, out = self.review(scenario)
            self.assertEqual(code, 2, f"{scenario}: {out}")
            self.assertIn(expect, out, scenario)

    def test_each_new_commit_is_reviewed_and_passes_are_remembered(self):
        second = self.repo.commit({"src/b.rs": "fn b() {}\n"}, "add b")
        self.repo.git("checkout", "-q", "--detach", second)
        code, out = self.review("per_commit")
        self.assertEqual(code, 0, out)
        calls = self.calls()
        self.assertEqual([c["cwd_head"] for c in calls], [self.head, second], "one review per commit, in order")
        self.assertEqual([c["argv"][c["argv"].index("--base-commit") + 1] for c in calls], [f"{self.head}^", f"{second}^"])
        self.assertEqual(self.repo.git("rev-parse", "HEAD"), second, "a detached checkout is restored")
        self.assertNotIn("publish-gate-review", self.repo.git("branch"))
        code, out = self.review("per_commit")
        self.assertEqual((code, len(self.calls())), (0, 2), "a rerun doesn't review passed commits again")
        self.assertIn("passed earlier", out)

    def test_a_bad_commit_in_the_middle_blocks_even_if_head_is_clean(self):
        self.repo.commit({"leak.txt": "bad\n"}, "bad: add something")
        self.repo.commit({"leak.txt": "fine\n"}, "clean it up")
        code, out = self.review("per_commit")
        self.assertEqual(code, 1, out)
        self.assertIn("bad commit", out)
        self.assertEqual(len(self.calls()), 2, "stops at the blocked commit")
        self.assertEqual(self.repo.git("rev-parse", "--abbrev-ref", "HEAD"), "main")

    def test_a_blocking_finding_blocks_even_if_the_review_was_incomplete(self):
        code, out = self.review("incomplete_with_blocker")
        self.assertEqual(code, 1, out)

    def test_no_changes_is_a_pass(self):
        self.assertEqual(self.review("skipped")[0], 0)

    def test_nothing_new_needs_no_review_and_setup_errors_are_clear(self):
        code, out = run(["review", "HEAD", "HEAD"], self.repo.path, {"CODERABBIT_BIN": str(self.bin), "CODERABBIT_HOME": self.home.name})
        self.assertEqual((code, self.calls()), (0, []))
        for home in ["", "/nonexistent/login"]:
            code, out = self.review("pass", home=home)
            self.assertEqual(code, 2, home)
            self.assertIn("CODERABBIT_HOME", out)
        code, out = self.review("first", base="")
        self.assertEqual(code, 0, out)
        self.assertIn("README.md,src/a.rs: seen", out, "a first publish reviews every file")
        self.assertEqual(self.repo.git("rev-parse", "--abbrev-ref", "HEAD"), "main", "back on the original branch")
        self.assertNotIn("publish-gate-review", self.repo.git("branch"), "temporary branch removed")
        self.assertEqual(self.repo.git("rev-parse", "HEAD"), self.head)
        code, out = run(["review", self.repo.base, "HEAD"], self.repo.path,
                        {"CODERABBIT_BIN": "/nonexistent/coderabbit", "CODERABBIT_HOME": self.home.name})
        self.assertEqual(code, 2)
        self.assertIn("CodeRabbit CLI not found", out)


class FakeLLM(http.server.BaseHTTPRequestHandler):
    reply = {"findings": []}
    status = 200
    seen: list = []

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        FakeLLM.seen.append({"auth": self.headers["Authorization"], "body": body})
        content = self.reply if isinstance(self.reply, str) else json.dumps(self.reply)
        data = json.dumps({"choices": [{"message": {"content": content}}]}).encode()
        self.send_response(self.status)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, *args):
        pass


class FallbackTests(unittest.TestCase):
    """CodeRabbit can't give a verdict here, so the fallback model decides."""

    @classmethod
    def setUpClass(cls):
        cls.server = http.server.HTTPServer(("127.0.0.1", 0), FakeLLM)
        threading.Thread(target=cls.server.serve_forever, daemon=True).start()
        cls.llm = {"REVIEW_BASE_URL": f"http://127.0.0.1:{cls.server.server_port}/v1", "REVIEW_API_KEY": "ci-key", "REVIEW_MODEL": "m"}

    @classmethod
    def tearDownClass(cls):
        cls.server.shutdown()
        cls.server.server_close()

    def setUp(self):
        self.repo = Repo()
        self.head = self.repo.commit({"src/a.rs": "fn a() {}\n", "src/admin/ui/vendor/big.js": "x" * 100, "Cargo.lock": "lock\n"}, "add a")
        self.bin = self.repo.path.parent / f"{self.repo.path.name}-coderabbit"
        self.bin.write_text(FAKE_CODERABBIT)
        self.bin.chmod(0o755)
        self.log = self.repo.path.parent / f"{self.repo.path.name}-cr.log"
        self.home = tempfile.TemporaryDirectory()
        self.addCleanup(self.home.cleanup)
        self.addCleanup(lambda: (self.bin.unlink(missing_ok=True), self.log.unlink(missing_ok=True)))
        FakeLLM.reply, FakeLLM.status, FakeLLM.seen = {"findings": []}, 200, []
        real_sleep = gate.time.sleep
        gate.time.sleep = lambda _s: None
        self.addCleanup(setattr, gate.time, "sleep", real_sleep)

    def review(self, scenario="rate_limited", llm=True, base=None, home=None):
        env = {"CODERABBIT_BIN": str(self.bin), "FAKE_CR_LOG": str(self.log), "FAKE_CR_SCENARIO": scenario,
               "CODERABBIT_HOME": self.home.name if home is None else home, **(self.llm if llm else {})}
        return run(["review", self.repo.base if base is None else base, "HEAD"], self.repo.path, env)

    def test_the_fallback_decides_when_coderabbit_is_rate_limited(self):
        code, out = self.review()
        self.assertEqual(code, 0, out)
        self.assertIn("falling back to m", out)
        sent = FakeLLM.seen[0]
        self.assertEqual(sent["auth"], "Bearer ci-key")
        diff = sent["body"]["messages"][1]["content"]
        self.assertIn("src/a.rs", diff)
        self.assertNotIn("vendor/big.js", diff)
        self.assertNotIn("Cargo.lock", diff)
        self.assertIn(self.head, Path(self.home.name, "publish-gate-passed").read_text(), "a fallback pass is remembered")

    def test_a_high_fallback_finding_blocks(self):
        FakeLLM.reply = {"findings": [{"severity": "HIGH", "file": "src/a.rs", "line": 1, "title": "leaks a host", "detail": "remove it"}]}
        code, out = self.review()
        self.assertEqual(code, 1)
        self.assertIn("[high] src/a.rs:1: leaks a host", out)

    def test_a_coderabbit_block_is_final(self):
        code, out = self.review("blocked")
        self.assertEqual(code, 1)
        self.assertEqual(FakeLLM.seen, [], "the fallback is not asked")

    def test_a_missing_login_falls_back_too(self):
        code, out = self.review(home="/nonexistent/login")
        self.assertEqual(code, 0, out)
        self.assertIn("CODERABBIT_HOME", out)

    def test_without_a_fallback_no_verdict_fails_closed(self):
        code, out = self.review(llm=False)
        self.assertEqual(code, 2)
        self.assertEqual(FakeLLM.seen, [])

    def test_fallback_failures_fail_closed(self):
        FakeLLM.status = 500
        code, out = self.review()
        self.assertEqual(code, 2)
        self.assertEqual(len(FakeLLM.seen), 3, "retried")
        FakeLLM.status, FakeLLM.reply = 200, "I think it looks fine!"
        self.assertEqual(self.review()[0], 2)

    def test_fallback_replies_are_parsed_defensively(self):
        FakeLLM.reply = '<think>{"findings": "no"}</think>Here:\n```json\n{"findings": [{"severity": "critical", "file": "x", "title": "t", "detail": "' + FAKE_KEY + '"}]}\n```'
        code, out = self.review()
        self.assertEqual(code, 1, "an unknown severity counts as high")
        self.assertNotIn(FAKE_KEY, out, "token-like text is redacted")

    def test_a_first_publish_falls_back_to_the_whole_tree(self):
        self.repo.commit({f"src/f{i}.rs": ("// line\n" * 4000) for i in range(3)}, "big")
        code, out = self.review(base="")
        self.assertEqual(code, 0, out)
        self.assertGreaterEqual(len(FakeLLM.seen), 2, "a big diff is split")
        sent = "".join(s["body"]["messages"][1]["content"] for s in FakeLLM.seen)
        self.assertIn("README.md", sent)


if __name__ == "__main__":
    unittest.main()
