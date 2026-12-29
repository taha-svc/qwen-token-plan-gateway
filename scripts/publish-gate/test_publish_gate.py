"""End-to-end tests for publish_gate.py: a real throwaway git repository, and a fake
OpenAI-compatible endpoint for the review. Run: python3 -m unittest discover scripts/publish-gate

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


class FakeReviewer(http.server.BaseHTTPRequestHandler):
    reply = {"findings": []}
    status = 200
    seen: list = []

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        FakeReviewer.seen.append({"auth": self.headers["Authorization"], "body": body})
        content = self.reply if isinstance(self.reply, str) else json.dumps(self.reply)
        data = json.dumps({"choices": [{"message": {"content": content}}]}).encode()
        self.send_response(self.status)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, *args):
        pass


class ReviewTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.server = http.server.HTTPServer(("127.0.0.1", 0), FakeReviewer)
        threading.Thread(target=cls.server.serve_forever, daemon=True).start()
        cls.env = {"REVIEW_BASE_URL": f"http://127.0.0.1:{cls.server.server_port}/v1", "REVIEW_API_KEY": "ci-key", "REVIEW_MODEL": "m"}

    @classmethod
    def tearDownClass(cls):
        cls.server.shutdown()

    def setUp(self):
        self.repo = Repo()
        self.repo.commit({"src/a.rs": "fn a() {}\n", "src/admin/ui/vendor/big.js": "x" * 100, "Cargo.lock": "lock\n"}, "add a")
        FakeReviewer.reply, FakeReviewer.status, FakeReviewer.seen = {"findings": []}, 200, []
        real_sleep = gate.time.sleep
        gate.time.sleep = lambda _s: None
        self.addCleanup(setattr, gate.time, "sleep", real_sleep)

    def tearDown(self):
        self.repo.dir.cleanup()

    def review(self, base=None):
        return run(["review", self.repo.base if base is None else base, "HEAD"], self.repo.path, self.env)

    def test_no_findings_passes_and_skips_vendored_files(self):
        code, out = self.review()
        self.assertEqual(code, 0, out)
        sent = FakeReviewer.seen[0]
        self.assertEqual(sent["auth"], "Bearer ci-key")
        diff = sent["body"]["messages"][1]["content"]
        self.assertIn("src/a.rs", diff)
        self.assertIn("add a", diff, "commit messages are reviewed too")
        self.assertNotIn("vendor/big.js", diff)
        self.assertNotIn("Cargo.lock", diff)

    def test_unknown_severity_counts_as_high(self):
        FakeReviewer.reply = {"findings": [{"severity": "critical", "file": "a", "title": "t", "detail": "d"}, {"file": "b", "title": "no severity"}]}
        code, out = self.review()
        self.assertEqual(code, 1)
        self.assertIn("2 high", out)

    def test_commit_identities_reach_the_reviewer(self):
        self.repo.commit({"b.txt": "b\n"}, "who", email="dev@personal.example")
        self.review()
        self.assertIn("dev@personal.example", FakeReviewer.seen[-1]["body"]["messages"][1]["content"])

    def test_high_blocks_lower_only_report(self):
        FakeReviewer.reply = {"findings": [{"severity": "low", "file": "src/a.rs", "line": 1, "title": "naming", "detail": "d"}]}
        self.assertEqual(self.review()[0], 0)
        FakeReviewer.reply = {"findings": [{"severity": "HIGH", "file": "src/a.rs", "line": 1, "title": "leaks a host", "detail": "remove it"}]}
        code, out = self.review()
        self.assertEqual(code, 1)
        self.assertIn("[high] src/a.rs:1: leaks a host", out)

    def test_replies_wrapped_in_thinking_or_fences_still_parse(self):
        FakeReviewer.reply = '<think>{"findings": "no"}</think>Here you go:\n```json\n{"findings": [{"severity": "high", "file": "x", "title": "t", "detail": "' + FAKE_KEY + '"}]}\n```'
        code, out = self.review()
        self.assertEqual(code, 1, out)
        self.assertNotIn(FAKE_KEY, out, "token-like text in findings is redacted")

    def test_fails_closed_when_the_reviewer_is_unavailable_or_unreadable(self):
        FakeReviewer.status = 500
        code, out = self.review()
        self.assertEqual(code, 2)
        self.assertEqual(len(FakeReviewer.seen), 3, "retried")
        FakeReviewer.status, FakeReviewer.reply = 200, "I think it looks fine!"
        self.assertEqual(self.review()[0], 2)
        code, out = run(["review", self.repo.base, "HEAD"], self.repo.path, {**self.env, "REVIEW_MODEL": ""})
        self.assertEqual(code, 2)
        self.assertIn("REVIEW_MODEL", out)

    def test_first_publish_reviews_everything_and_big_diffs_are_split(self):
        self.repo.commit({f"src/f{i}.rs": ("// line\n" * 4000) for i in range(3)}, "big")
        code, out = self.review(base="")
        self.assertEqual(code, 0, out)
        self.assertGreaterEqual(len(FakeReviewer.seen), 2)
        first = FakeReviewer.seen[0]["body"]["messages"][1]["content"]
        self.assertIn("README.md", "".join(s["body"]["messages"][1]["content"] for s in FakeReviewer.seen))
        self.assertLessEqual(len(first), gate.CHUNK_CHARS + 2000)

    def test_nothing_new_is_a_pass_without_a_request(self):
        code, out = run(["review", "HEAD", "HEAD"], self.repo.path, self.env)
        self.assertEqual((code, FakeReviewer.seen), (0, []))


if __name__ == "__main__":
    unittest.main()
