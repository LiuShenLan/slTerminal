#!/usr/bin/env python3
"""测试登记门禁：运行时跳过与豁免表双向核对。

正向：豁免表「条件跳过用例」列出的测试必须真实存在。
反向：任何运行时跳过、环境门控或 #[ignore] 必须登记在同一节。
"""

from __future__ import annotations

import argparse
import re
import subprocess
import sys
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
EXEMPTIONS = ".claude/docs/testing/exemptions.md"
SECTION_HEADING = "## 条件跳过用例"

SKIP_MARKER_RE = re.compile(r"(?:eprintln!|println!)\(.*(?:跳过|SKIP)")
ENV_GATE_RE = re.compile(r"SLTERM_TEST_[A-Z0-9_]+")
IGNORE_RE = re.compile(r"#\[ignore\b")
FN_RE = re.compile(r"\bfn\s+([A-Za-z_][A-Za-z0-9_]*)")
TEST_ATTR_RE = re.compile(r"#\[(?:tokio::)?test\b")
INLINE_CODE_RE = re.compile(r"`([^`\n]+)`")

# 源码内联测试模块：`#[cfg(test)]` 或 `#[cfg(all(test, ...))]` 后的 `mod ... {`。
CFG_TEST_RE = re.compile(r"#\[cfg\((?:all\()?test\b")
MOD_DECL_RE = re.compile(
    r"^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+[A-Za-z_][A-Za-z0-9_]*\s*\{"
)
NON_CODE_LINE_RE = re.compile(r"^\s*(?:#\[|///|//!|//|/\*|\*|$)")
LINE_COMMENT_RE = re.compile(r"//.*$")
STRING_RE = re.compile(r'"(?:\\.|[^"\\])*"')
CHAR_RE = re.compile(r"'(?:\\.|[^'\\])'")
CONST_DECL_RE = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?const\b")


def code_brace_delta(line: str) -> int:
    """去掉行注释、字符串与字符字面量后的花括号净增量。"""
    text = LINE_COMMENT_RE.sub("", line)
    text = STRING_RE.sub('""', text)
    text = CHAR_RE.sub("''", text)
    return text.count("{") - text.count("}")


def inline_test_module_lines(lines: list[str]) -> set[int]:
    """返回源码内联测试模块内的行号（1-based）；模块外按生产代码处理。"""
    inside: set[int] = set()
    pending = False
    depth = 0
    for line_no, line in enumerate(lines, 1):
        if depth > 0:
            inside.add(line_no)
            depth = max(depth + code_brace_delta(line), 0)
            continue
        if pending:
            if NON_CODE_LINE_RE.match(line):
                continue
            if MOD_DECL_RE.match(line):
                pending = False
                inside.add(line_no)
                depth = max(code_brace_delta(line), 0)
                continue
            # cfg(test) 只修饰单个项而非模块：该行仍属生产区域。
            pending = False
        if CFG_TEST_RE.search(line):
            pending = True
    return inside

# 合法跳过点但豁免表无法按函数名登记的例外；每条必须带理由。
SKIP_ALLOWLIST = {}


def tracked_rust_files() -> list[str]:
    result = subprocess.run(
        ["git", "ls-files", "-z", "*.rs"], cwd=ROOT, capture_output=True, check=True
    )
    return [item for item in result.stdout.decode("utf-8").split("\0") if item]


def is_test_file(relative: str) -> bool:
    return (
        "/tests/" in relative
        or relative.endswith("_tests.rs")
        or relative.endswith("/tests.rs")
        or "_tests/" in relative
        or relative.startswith("tests/")
    )


def read(relative: str) -> str:
    return (ROOT / relative).read_text(encoding="utf-8")


def conditional_section(text: str) -> str:
    lines = text.splitlines()
    collected: list[str] = []
    active = False
    for line in lines:
        if line.startswith(SECTION_HEADING):
            active = True
            continue
        if active and line.startswith("## "):
            break
        if active:
            collected.append(line)
    return "\n".join(collected)


def skip_sites(files: list[str]) -> list[tuple[str, int, str, str]]:
    sites: list[tuple[str, int, str, str]] = []
    for relative in files:
        try:
            lines = read(relative).splitlines()
        except (OSError, UnicodeDecodeError):
            continue
        test_file = is_test_file(relative)
        inline_lines = set() if test_file else inline_test_module_lines(lines)
        current_fn = ""
        pending_ignore: int | None = None
        for line_no, line in enumerate(lines, 1):
            function = FN_RE.search(line)
            if function:
                current_fn = function.group(1)
                if pending_ignore is not None:
                    sites.append((relative, pending_ignore, current_fn, "#[ignore]"))
                    pending_ignore = None
            if IGNORE_RE.search(line):
                pending_ignore = line_no
            # 注释与 const 里的环境变量名只是声明，不是运行时门控。
            stripped = line.lstrip()
            if stripped.startswith(("//", "/*", "*")) or CONST_DECL_RE.match(line):
                continue
            if SKIP_MARKER_RE.search(line) or ENV_GATE_RE.search(line):
                marker = "env" if ENV_GATE_RE.search(line) else "skip"
                if not test_file and line_no not in inline_lines:
                    continue
                sites.append((relative, line_no, current_fn, marker))
    return sites


def registered_names(section: str) -> set[str]:
    names: set[str] = set()
    for token in INLINE_CODE_RE.findall(section):
        candidate = token.rsplit("::", 1)[-1].strip()
        if re.fullmatch(r"[a-z][a-z0-9_]*", candidate):
            names.add(candidate)
        names.add(token.strip())
    return names


def collect() -> list[tuple[str, int, str, str]]:
    files = tracked_rust_files()
    section = conditional_section(read(EXEMPTIONS))
    registered = registered_names(section)
    findings: list[tuple[str, int, str, str]] = []
    seen: set[tuple[str, str, str]] = set()
    for relative, line_no, function, marker in skip_sites(files):
        key = (relative, function, marker)
        if key in seen:
            continue
        seen.add(key)
        if not function:
            findings.append((relative, line_no, "skip-unregistered", marker))
            continue
        if function in SKIP_ALLOWLIST or function in registered:
            continue
        findings.append((relative, line_no, "skip-unregistered", f"{function} ({marker})"))
    for function in SKIP_ALLOWLIST:
        if function not in section:
            findings.append(
                ("scripts/check_test_registry.py", 1, "allowlist-stale", function)
            )
    return findings


def report(findings: list[tuple[str, int, str, str]]) -> None:
    for relative, line_no, rule, detail in findings:
        print(f"ERROR: {relative}:{line_no}:{rule}: {detail}")
    print(f"Test registry: {len(findings)} finding(s)")


def main() -> int:
    parser = argparse.ArgumentParser(description="Test exemption registry gate")
    parser.add_argument("mode", nargs="?", default="full", choices=("full", "report"))
    options = parser.parse_args()
    try:
        findings = collect()
    except (OSError, subprocess.CalledProcessError) as error:
        print(f"Test registry check could not complete: {error}", file=sys.stderr)
        return 2
    report(findings)
    if options.mode == "report":
        return 0
    return int(bool(findings))


if __name__ == "__main__":
    raise SystemExit(main())
