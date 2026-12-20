#!/usr/bin/env python3
"""按文件类别统计仓库规模，区分生产与测试 Rust 行数。"""

from __future__ import annotations

import posixpath
import re
import subprocess
import sys
from collections import defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
RUST_ROOTS = ("slterm_app", "slterm_terminal", "slterm_completions", "slterm_hook", "slterm_settings", "slterm_split", "slterm_runtime_protocol", "slterm_path", "slterm_document", "slterm_workspace", "slterm_sidebar", "slterm_agents", "slterm_hooks")
BINARY_SUFFIXES = {".ttf", ".otf", ".exe", ".dll", ".ico", ".png", ".svg", ".woff2", ".icns"}
MOD_RE = re.compile(r"(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*;")
PATH_RE = re.compile(r'#\[path\s*=\s*"([^"]+)"\]')
INCLUDE_RE = re.compile(r'include!\("([^"]+)"\)')
TEST_ATTR_RE = re.compile(r"cfg\([^)]*\btest\b")


def tracked_files() -> list[str]:
    raw = subprocess.check_output(["git", "-C", str(ROOT), "ls-files"], text=True, encoding="utf-8")
    return [line for line in raw.splitlines() if (ROOT / line).exists()]


def read_text(path: str) -> str:
    return (ROOT / path).read_text(encoding="utf-8", errors="replace")


def line_count(path: str) -> int:
    data = (ROOT / path).read_bytes()
    return data.count(b"\n") + int(bool(data) and not data.endswith(b"\n"))


def strip_comment(line: str) -> str:
    return re.sub(r"//.*", "", line)


def module_dir(declaring_file: str) -> str:
    base = posixpath.basename(declaring_file)
    directory = posixpath.dirname(declaring_file)
    if base in ("mod.rs", "lib.rs", "main.rs"):
        return directory
    return posixpath.join(directory, posixpath.splitext(base)[0])


def module_target(declaring_file: str, name: str, path_attr: str | None, fileset: set[str]) -> str | None:
    if path_attr is not None:
        cand = posixpath.normpath(posixpath.join(posixpath.dirname(declaring_file), path_attr))
        return cand if cand in fileset else None
    base_dir = module_dir(declaring_file)
    for cand in (posixpath.join(base_dir, name + ".rs"), posixpath.join(base_dir, name, "mod.rs")):
        if cand in fileset:
            return cand
    return None


def classify_test_files(rust_files: list[str], texts: dict[str, str]) -> set[str]:
    fileset = set(rust_files)
    declared_test: set[str] = set()
    includes: dict[str, list[str]] = defaultdict(list)
    for f in rust_files:
        attrs: list[str] = []
        lines = texts[f].splitlines()
        for i, line in enumerate(lines):
            s = line.strip()
            if s.startswith("#["):
                attrs.append(s)
                continue
            m = MOD_RE.match(s)
            if m:
                attr_text = " ".join(attrs)
                if TEST_ATTR_RE.search(attr_text):
                    pm = PATH_RE.search(attr_text)
                    target = module_target(f, m.group(1), pm.group(1) if pm else None, fileset)
                    if target:
                        declared_test.add(target)
            im = INCLUDE_RE.search(s)
            if im:
                base = posixpath.dirname(f)
                target = posixpath.normpath(posixpath.join(base, im.group(1)))
                includes[f].append(target)
            if s and not s.startswith("//"):
                attrs = []
    test_files = set(declared_test)
    changed = True
    while changed:
        changed = False
        for f in rust_files:
            if f in test_files:
                continue
            base = posixpath.basename(f)
            d = posixpath.dirname(f)
            if base == "mod.rs":
                owner = module_target(d + "/mod.rs", posixpath.basename(d), None, fileset)
            else:
                owner = next((c for c in (posixpath.join(d, "mod.rs"), d + ".rs") if c in fileset), None)
            if owner in test_files:
                test_files.add(f)
                changed = True
        for f in list(test_files):
            for target in includes.get(f, []):
                if target in fileset and target not in test_files:
                    test_files.add(target)
                    changed = True
    return test_files


def inline_test_mask(text: str) -> set[int]:
    lines = text.splitlines()
    covered: set[int] = set()
    i = 0
    while i < len(lines):
        s = lines[i].strip()
        if s.startswith("#[") and TEST_ATTR_RE.search(s):
            j = i
            while j < len(lines) and lines[j].strip().startswith("#["):
                j += 1
            if j < len(lines) and re.match(r"\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+\w+\s*\{", lines[j]):
                depth = 0
                started = False
                k = j
                while k < len(lines):
                    for ch in strip_comment(lines[k]):
                        if ch == "{":
                            depth += 1
                            started = True
                        elif ch == "}":
                            depth -= 1
                    if started and depth <= 0:
                        break
                    k += 1
                covered.update(range(i, k + 1))
                i = k + 1
                continue
            i = j
            continue
        i += 1
    return covered


def main() -> int:
    files = tracked_files()
    rust_files = [f for f in files if f.endswith(".rs") and f.split("/", 1)[0] in RUST_ROOTS]
    build_files = {f for f in rust_files if posixpath.basename(f) == "build.rs" or "/build/" in f}
    rust_src = [f for f in rust_files if "/src/" in f or f in build_files]
    integration_tests = {f for f in rust_files if "/tests/" in f}
    texts = {f: read_text(f) for f in rust_src}
    test_files = classify_test_files(rust_src, texts)
    prod_by: dict[str, int] = defaultdict(int)
    test_by: dict[str, int] = defaultdict(int)
    prod_files = test_file_count = 0
    for f in rust_files:
        if f in integration_tests:
            test_by[f.split("/", 1)[0]] += len(read_text(f).splitlines())
            test_file_count += 1
            continue
        total = len(texts[f].splitlines())
        crate = f.split("/", 1)[0]
        if f in test_files:
            test_by[crate] += total
            test_file_count += 1
            continue
        covered = inline_test_mask(texts[f])
        prod_lines = total - len(covered)
        prod_by[crate] += prod_lines
        test_by[crate] += len(covered)
        prod_files += 1
    categories: dict[str, list[int]] = defaultdict(lambda: [0, 0, 0])
    for f in files:
        suffix = posixpath.splitext(f)[1].lower()
        top = f.split("/", 1)[0] if "/" in f else "(root)"
        if suffix == ".rs" and f.split("/", 1)[0] in RUST_ROOTS:
            continue
        if top == "vendor":
            key = "vendor"
        elif top == "licenses":
            key = "licenses"
        elif suffix in BINARY_SUFFIXES:
            key = "binary assets"
        elif suffix == ".md":
            key = "docs markdown"
        elif suffix in {".py", ".ps1", ".js", ".cjs", ".ts", ".iss"}:
            key = "scripts"
        elif suffix == ".json":
            key = "json data"
        elif suffix in {".toml", ".lock", ".yml", ".yaml", ".txt", ".gitignore", ".gitattributes", ".cargo", ".h", ".c", ""} or top in {"architecture", ".claude", ".githooks", ".github", "tools", "release-notes"}:
            key = "config and other text"
        else:
            key = "other"
        categories[key][0] += 1
        if key == "binary assets":
            categories[key][1] += (ROOT / f).stat().st_size
        else:
            try:
                categories[key][1] += line_count(f)
            except (UnicodeDecodeError, OSError):
                categories[key][1] += 0
        categories[key][2] += (ROOT / f).stat().st_size
    prod_total = sum(prod_by.values())
    test_total = sum(test_by.values())
    print("== Rust by crate: production lines | test lines ==")
    for crate in sorted(set(prod_by) | set(test_by), key=lambda c: -(prod_by.get(c, 0) + test_by.get(c, 0))):
        print(f"{crate:26s} {prod_by.get(crate, 0):8d} | {test_by.get(crate, 0):8d}")
    print(f"{'TOTAL':26s} {prod_total:8d} | {test_total:8d}")
    print()
    print(f"production Rust files: {prod_files}  test-only Rust files: {test_file_count}")
    print(f"production Rust lines: {prod_total}  (50% target: {prod_total // 2})")
    print(f"test Rust lines: {test_total}  ({test_total / (prod_total + test_total) * 100:.1f}% of Rust)")
    test_markers = sum(
        len(re.findall(r"#\[(?:gpui::)?test\b", read_text(f))) for f in rust_files
    )
    print(f"test functions (#[test] / #[gpui::test]): {test_markers}")
    print()
    print("== other tracked categories: files | lines-or-bytes | bytes ==")
    for key, (count, value, size) in sorted(categories.items(), key=lambda kv: -kv[1][2]):
        unit = "bytes" if key == "binary assets" else "lines"
        print(f"{key:26s} {count:5d} | {value:10d} {unit} | {size:10d} bytes")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
