#!/usr/bin/env python3
"""Renders every ```mermaid block in the repo's markdown the way GitHub does (mermaid in a
browser, securityLevel "strict"), with the current mermaid release and the 11.x line GitHub has
long used, and fails on any diagram that doesn't render.

    pip install playwright && playwright install chromium   # once; needs npm on PATH
    python3 scripts/check-diagrams.py                        # all tracked *.md files
    python3 scripts/check-diagrams.py docs/architecture.md --out /tmp/diagrams   # + PNGs

Set CHROMIUM=/usr/bin/chromium to use a system browser.
"""
import argparse
import os
import re
import subprocess
import sys
import tarfile
from pathlib import Path

from playwright.sync_api import sync_playwright

VERSIONS = ["11.12.2", "13.0.0"]
ROOT = Path(__file__).resolve().parent.parent
CACHE = Path(os.environ.get("XDG_CACHE_HOME", Path.home() / ".cache")) / "qwen-token-plan-gateway-mermaid"

RENDER = """async (src) => {
  const out = document.getElementById('out');
  try {
    const { svg } = await mermaid.render('d' + Math.random().toString(36).slice(2), src);
    out.innerHTML = svg;
    return out.querySelector('svg .error-icon, svg .error-text') ? 'rendered an error diagram' : null;
  } catch (e) {
    return String(e.message || e).split('\\n').slice(0, 4).join(' | ');
  }
}"""


def mermaid_bundle(version: str) -> Path:
    js = CACHE / version / "package" / "dist" / "mermaid.min.js"
    if not js.exists():
        (CACHE / version).mkdir(parents=True, exist_ok=True)
        try:
            packed = subprocess.run(
                ["npm", "pack", "--silent", f"mermaid@{version}"],
                cwd=CACHE / version, check=True, capture_output=True, text=True,
            )
        except (OSError, subprocess.CalledProcessError) as e:
            raise SystemExit(f"fetching mermaid {version} with npm failed: {getattr(e, 'stderr', '') or e}")
        tgz = packed.stdout.strip().splitlines()[-1]
        with tarfile.open(CACHE / version / tgz) as t:
            t.extractall(CACHE / version, filter="data")
    return js


def diagrams(paths):
    for path in paths:
        text = Path(path).read_text()
        # Any fence (``` or ~~~, 3 or more), indented or not, closed by the same fence.
        for m in re.finditer(r"^[ \t]*(`{3,}|~{3,})mermaid[^\n]*\n(.*?)^[ \t]*\1[ \t]*$", text, re.S | re.M):
            yield path, text[: m.start()].count("\n") + 1, m.group(2)


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("files", nargs="*")
    ap.add_argument("--out", help="write a PNG of each diagram here")
    args = ap.parse_args()
    files = args.files or subprocess.run(
        ["git", "ls-files", "-z", "*.md"], cwd=ROOT, check=True, capture_output=True, text=True
    ).stdout.split("\0")[:-1]
    found = list(diagrams(str(ROOT / f) if not os.path.isabs(f) else f for f in files))
    if not found:
        print("no mermaid diagrams found: nothing was checked")
        return 1
    if args.out:
        os.makedirs(args.out, exist_ok=True)
    failures = 0
    with sync_playwright() as p:
        browser = p.chromium.launch(executable_path=os.environ.get("CHROMIUM") or None)
        for version in VERSIONS:
            page = browser.new_page(device_scale_factor=2)
            page.set_content("<body style='margin:0;background:#fff'><div id=out></div></body>")
            page.add_script_tag(path=str(mermaid_bundle(version)))
            page.evaluate("() => mermaid.initialize({startOnLoad: false, securityLevel: 'strict'})")
            for path, line, src in found:
                error = page.evaluate(RENDER, src)
                where = f"{os.path.relpath(path, ROOT)}:{line}"
                print(f"mermaid {version:8} {where:32} {'ok' if not error else 'FAIL: ' + error}")
                failures += bool(error)
                if args.out and not error and version == VERSIONS[-1]:
                    name = where.replace("/", "_").replace(":", "-")
                    page.locator("#out svg").screenshot(path=f"{args.out}/{name}.png")
            page.close()
        browser.close()
    print(f"{len(found)} diagrams, {failures} failures")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
