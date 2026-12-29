#!/usr/bin/env python3
"""Checks the commits about to be published to a public mirror, so nothing private leaves.

    publish_gate.py scan   <base> <head>   # secrets and private strings in the new commits
    publish_gate.py review <base> <head>   # an LLM reviews the diff; blocks on high severity

<base> is the commit the public mirror already has (empty for a first publish); every commit in
base..head is checked. Standard library only, so any CI runner with Python 3.10+ and git works.

scan
  Looks at every added line, file path and commit header (author, committer, message) in the
  new commits. It blocks on well-known secret formats (built in) and on the regexes in
  PUBLISH_PRIVATE_PATTERNS: one per line, case-insensitive, `#` comments. Keep that list in a
  CI secret, not in the repository: it names exactly what must not be published. A line marked
  `publish-gate: allow` is exempt from the built-in secret rules (never from private patterns).
  Findings never print the matched text. An empty list is an error (it would silently skip half
  the check); with nothing private to protect, set it to a comment such as `# none`.

review
  Sends the combined diff (vendored files, the lockfile and binaries left out) to an
  OpenAI-compatible chat endpoint: REVIEW_BASE_URL (ending in /v1), REVIEW_API_KEY,
  REVIEW_MODEL. Findings are high, medium or low; any high one blocks. It fails closed: if the
  review can't be run, nothing is published.

Exit codes: 0 pass, 1 blocked, 2 couldn't check.
"""
import json
import os
import re
import subprocess
import sys
import time
import urllib.error
import urllib.request
from dataclasses import dataclass

# Well-known credential formats. Each must be specific enough not to fire on ordinary code.
SECRET_RULES = [
    ("private key block", r"-----BEGIN [A-Z ]*PRIVATE KEY-----"),
    ("OpenAI-style API key", r"\bsk-(?:proj-|sp-)?[A-Za-z0-9]{20,}"),
    ("gateway client key", r"\btpg_[0-9a-f]{64}\b"),
    ("realtime client secret", r"\bek_[0-9a-f]{64}\b"),
    ("GitHub token", r"\b(?:gh[pousr]_[A-Za-z0-9]{36,}|github_pat_[A-Za-z0-9_]{60,})"),
    ("AWS access key", r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b"),
    ("Alibaba Cloud access key", r"\bLTAI[0-9A-Za-z]{12,}\b"),
    ("Slack token", r"\bxox[abprs]-[A-Za-z0-9-]{10,}"),
    ("Google API key", r"\bAIza[0-9A-Za-z_-]{35}\b"),
    ("JWT", r"\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}"),
]
ALLOW_MARKER = "publish-gate: allow"
# Generated files that never belong in the repository; they also carry build-machine paths.
ARTIFACT_PATH = re.compile(r"(^|/)(__pycache__|target|node_modules|\.venv)/|\.(pyc|pyo|o|so|dylib|class)$|(^|/)\.DS_Store$")

# Left out of the AI review: generated or third-party, and large.
REVIEW_EXCLUDES = [":!src/admin/ui/vendor", ":!Cargo.lock", ":!*.png", ":!*.jpg", ":!*.mp3", ":!*.mp4", ":!*.wav"]
CHUNK_CHARS = 60_000
FILE_CHARS = 40_000
SEVERITIES = ("high", "medium", "low")


class GateError(Exception):
    """The check couldn't run (exit 2)."""


# ---- git ------------------------------------------------------------------------------------

def git(*args: str) -> str:
    result = subprocess.run(["git", *args], capture_output=True, text=True, errors="replace")
    if result.returncode != 0:
        raise GateError(f"git {' '.join(args)}: {result.stderr.strip()}")
    return result.stdout


def commit_range(base: str, head: str) -> str:
    return f"{base}..{head}" if base else head


def new_commits(base: str, head: str) -> list[str]:
    if base and subprocess.run(["git", "merge-base", "--is-ancestor", base, head]).returncode != 0:
        raise GateError(f"{base[:12]} is not an ancestor of {head[:12]}: the mirror has history this branch doesn't")
    return git("rev-list", "--reverse", commit_range(base, head)).split()


@dataclass
class Text:
    """One piece of scanned text and where it came from."""
    commit: str
    where: str
    text: str


def commit_texts(commit: str) -> list[Text]:
    header = git("show", "-s", "--format=%an <%ae>%n%cn <%ce>%n%B", commit)
    texts = [Text(commit, "commit header", header)]
    # -M finds renames, so a moved file isn't rescanned as added; a merge is compared with its
    # first parent, so it can't carry content in unseen.
    diff = ["-c", "core.quotePath=false", "show", "--format=", "--no-color", "--no-ext-diff", "-M", "--diff-merges=first-parent"]
    for path, binary in changed_files(commit, diff):
        texts.append(Text(commit, path, path))
        if binary:
            # Scanned as raw bytes: compiled files and archives hold plain strings.
            blob = subprocess.run(["git", "cat-file", "blob", f"{commit}:{path}"], capture_output=True)
            if blob.returncode != 0:
                raise GateError(f"reading {path} at {commit[:12]}: {blob.stderr.decode(errors='replace').strip()}")
            texts.append(Text(commit, f"{path} (binary)", blob.stdout.decode("latin-1")))
    path, line, in_hunk = "?", 0, False
    for raw in git(*diff, "--unified=0", commit).splitlines():
        # Headers come only between "diff --git" and the first hunk, so added content that
        # happens to look like a header ("+++ x") is still content.
        if raw.startswith("diff --git "):
            in_hunk = False
        elif not in_hunk and raw.startswith("+++ "):
            path = header_path(raw[4:])
        elif raw.startswith("@@"):
            in_hunk = True
            m = re.search(r"\+(\d+)", raw)
            line = int(m.group(1)) if m else 0
        elif in_hunk and raw.startswith("+"):
            texts.append(Text(commit, f"{path}:{line}", raw[1:]))
            line += 1
    return texts


def header_path(field: str) -> str:
    """A "+++ " header's path: git adds a tab after names with spaces and quotes unusual ones."""
    field = field.rstrip("\t")
    if len(field) > 1 and field[0] == field[-1] == '"':
        field = field[1:-1]
    return field[2:] if field.startswith("b/") else field


def changed_files(commit: str, diff: list[str]) -> list[tuple[str, bool]]:
    """(path, is binary) for each file added or changed, from NUL-separated numstat, so odd
    file names need no unquoting. Binary files show "-" counts."""
    fields = git(*diff, "--numstat", "-z", commit).split("\0")
    files, i = [], 0
    while i < len(fields) and fields[i]:
        added, _deleted, path = fields[i].split("\t", 2)
        if path == "":  # a rename: old and new paths follow as their own fields
            path, i = fields[i + 2], i + 3
        else:
            i += 1
        files.append((path, added == "-"))
    return [(p, b) for p, b in files if subprocess.run(
        ["git", "cat-file", "-e", f"{commit}:{p}"], capture_output=True).returncode == 0]


# ---- scan -----------------------------------------------------------------------------------

def private_rules(spec: str) -> list[tuple[str, re.Pattern]]:
    rules = []
    for n, line in enumerate(spec.splitlines(), 1):
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        try:
            rules.append((f"private pattern #{n}", re.compile(line, re.I)))
        except re.error as e:
            raise GateError(f"PUBLISH_PRIVATE_PATTERNS line {n} is not a valid regex: {e}") from e
    return rules


def scan_texts(texts: list[Text], private: list[tuple[str, re.Pattern]]) -> list[str]:
    secret = [(name, re.compile(rx, re.ASCII)) for name, rx in SECRET_RULES]
    findings = []
    for t in texts:
        if t.where == t.text and ARTIFACT_PATH.search(t.text):
            findings.append(f"{t.commit[:12]} {t.where}: build artifact (add it to .gitignore)")
        allowed = ALLOW_MARKER in t.text
        for name, rx in (private if allowed else secret + private):
            for m in rx.finditer(t.text):
                findings.append(f"{t.commit[:12]} {t.where}: {name} ({redact(m.group(0))})")
    return findings


def redact(value: str) -> str:
    """Enough to find the match, not enough to reuse or read it."""
    return f"{len(value)} chars" if len(value) < 12 else f"{value[:3]}…, {len(value)} chars"


def cmd_scan(base: str, head: str) -> int:
    spec = os.environ.get("PUBLISH_PRIVATE_PATTERNS", "")
    if not spec.strip():
        raise GateError("PUBLISH_PRIVATE_PATTERNS is empty or unset; set it (to '# none' if nothing is private)")
    private = private_rules(spec)
    commits = new_commits(base, head)
    findings = [f for c in commits for f in scan_texts(commit_texts(c), private)]
    print(f"scanned {len(commits)} commit(s) against {len(SECRET_RULES)} secret formats and {len(private)} private pattern(s)")
    for f in findings:
        print(f"BLOCKED {f}")
    return 1 if findings else 0


# ---- review ---------------------------------------------------------------------------------

PROMPT = """You review commits before they are published to a public open-source repository.
Report only real problems in the changes shown (lines starting with + are new):

- high: a secret or credential; private or personally identifying information that must not be
  public (personal names other than in LICENSE/authorship, emails, home directory paths, private
  hostnames, internal domains or IP addresses, internal service names); a security
  vulnerability; a bug that clearly breaks behaviour.
- medium: a likely bug, missing error handling, a risky change.
- low: anything else worth a look. Don't report style, formatting or naming preferences.

Placeholders such as example.com, your-gateway.example, 127.0.0.1 and test fixtures with fake
keys are fine. Never repeat a secret or private value in your answer: describe where it is.

Answer with one JSON object and nothing else:
{"findings": [{"severity": "high|medium|low", "file": "path", "line": 0, "title": "short", "detail": "why, and the fix"}]}
Use {"findings": []} when there is nothing to report."""


def review_chunks(diff: str) -> list[str]:
    files = re.split(r"(?m)^(?=diff --git )", diff)
    chunks, current = [], ""
    for f in filter(None, files):
        if len(f) > FILE_CHARS:
            f = f[:FILE_CHARS] + "\n[… rest of this file's diff omitted: too large to review]\n"
        if current and len(current) + len(f) > CHUNK_CHARS:
            chunks.append(current)
            current = ""
        current += f
    if current:
        chunks.append(current)
    return chunks


def extract_json(content: str) -> dict:
    """The first JSON object in a reply, ignoring thinking, fences or prose around it."""
    content = re.sub(r"(?s)<think>.*?</think>", "", content)
    decoder = json.JSONDecoder()
    for m in re.finditer(r"\{", content):
        try:
            value, _ = decoder.raw_decode(content, m.start())
        except json.JSONDecodeError:
            continue
        if isinstance(value, dict) and "findings" in value:
            return value
    raise GateError("the reviewer's reply had no findings object")


def normalise(findings) -> list[dict]:
    if not isinstance(findings, list):
        raise GateError("'findings' is not a list")
    out = []
    for f in findings:
        if not isinstance(f, dict):
            continue
        severity = str(f.get("severity", "")).lower()
        # Fail closed: "critical", a typo or a missing severity counts as high.
        out.append({
            "severity": severity if severity in SEVERITIES else "high",
            "file": str(f.get("file") or "?"),
            "line": f.get("line") if isinstance(f.get("line"), int) else None,
            "title": str(f.get("title") or "(untitled)"),
            "detail": str(f.get("detail") or ""),
        })
    return out


def ask(base_url: str, key: str, model: str, chunk: str, messages: str) -> list[dict]:
    body = {
        "model": model,
        "temperature": 0,
        "response_format": {"type": "json_object"},
        "messages": [
            {"role": "system", "content": PROMPT},
            {"role": "user", "content": f"Commit messages:\n{messages}\n\nDiff:\n{chunk}"},
        ],
    }
    last = None
    for attempt in range(3):
        req = urllib.request.Request(
            f"{base_url.rstrip('/')}/chat/completions",
            data=json.dumps(body).encode(),
            headers={"Authorization": f"Bearer {key}", "Content-Type": "application/json"},
        )
        try:
            with urllib.request.urlopen(req, timeout=300) as resp:
                reply = json.load(resp)
            return normalise(extract_json(reply["choices"][0]["message"]["content"] or "")["findings"])
        except urllib.error.HTTPError as e:
            last = f"HTTP {e.code}: {e.read()[:300].decode(errors='replace')}"
            if e.code < 500 and e.code != 429:
                break
        except (urllib.error.URLError, TimeoutError, KeyError, GateError, json.JSONDecodeError) as e:
            last = str(e)
        time.sleep(5 * (attempt + 1))
    raise GateError(f"review request failed: {last}")


def tokenlike(text: str) -> str:
    """Belt and braces: hide anything shaped like a credential in what the reviewer wrote."""
    return re.sub(r"[A-Za-z0-9_\-]{32,}", "[redacted]", text)


def cmd_review(base: str, head: str) -> int:
    env = {k: os.environ.get(k, "") for k in ("REVIEW_BASE_URL", "REVIEW_API_KEY", "REVIEW_MODEL")}
    missing = [k for k, v in env.items() if not v]
    if missing:
        raise GateError(f"set {', '.join(missing)}")
    if not new_commits(base, head):
        print("no new commits")
        return 0
    rng = commit_range(base, head)
    # A first publish is reviewed as a diff from the empty tree.
    start = base or git("hash-object", "-t", "tree", "/dev/null").strip()
    diff = git("diff", "--no-color", "--no-ext-diff", "-M", start, head, "--", ".", *REVIEW_EXCLUDES)
    messages = git("log", "--format=- %s (author %an <%ae>, committer %cn <%ce>)%n%b", rng)
    chunks = review_chunks(diff) or [""]
    findings = []
    for n, chunk in enumerate(chunks, 1):
        print(f"reviewing part {n}/{len(chunks)} ({len(chunk)} chars) with {env['REVIEW_MODEL']}")
        findings += ask(env["REVIEW_BASE_URL"], env["REVIEW_API_KEY"], env["REVIEW_MODEL"], chunk, messages)
    findings.sort(key=lambda f: SEVERITIES.index(f["severity"]))
    for f in findings:
        where = f"{f['file']}:{f['line']}" if f["line"] else f["file"]
        print(f"[{f['severity']}] {where}: {tokenlike(f['title'])}\n    {tokenlike(f['detail'])}")
    high = sum(f["severity"] == "high" for f in findings)
    print(f"{len(findings)} finding(s), {high} high")
    return 1 if high else 0


def main(argv: list[str]) -> int:
    if len(argv) != 4 or argv[1] not in ("scan", "review"):
        print(__doc__)
        return 2
    try:
        return (cmd_scan if argv[1] == "scan" else cmd_review)(argv[2], argv[3])
    except GateError as e:
        print(f"error: {e}")
        return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv))
