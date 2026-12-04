#!/usr/bin/env python3
"""文档一致性门禁：链接、路径、符号、结构、术语表、文档地图与发布事实。

真值源全部取自仓库本身：git 索引、源码标识符、Cargo 清单与术语表结构。
不联网、不执行构建，只做确定性解析。
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
import tomllib
from pathlib import Path
from urllib.parse import unquote


ROOT = Path(__file__).resolve().parents[1]

EXCLUDED_PREFIXES = (
    "assets/corpus/",
    "assets/skills/",
    "slterm_terminal/vendor/",
    "target/",
    "dist/",
)

# 文档中合法存在、但不在源码标识符集合里的术语或占位符；每条都必须带理由。
SYMBOL_ALLOWLIST = {
    "sk-test": "凭据红线允许的假值前缀",
    "SeCreateSymbolicLinkPrivilege": "Windows 账户权限名，不是仓库符号",
    "maintenance_restore": "定向测试过滤前缀，命中 maintenance_restore_tests",
    "try_load_at": "禁止回归的旧 API 名，作为负面示例出现",
}

# 路径型 token 的首段白名单；未命中且无文件扩展名的片段按普通文字处理。
KNOWN_ROOTS = {
    ".claude",
    ".github",
    "architecture",
    "assets",
    "build",
    "e2e-tests",
    "release-notes",
    "scripts",
    "src",
    "tests",
    "vendor",
    "slterm_app",
    "slterm_terminal",
    "slterm_completions",
    "slterm_hook",
    "slterm_settings",
    "slterm_split",
    "slterm_runtime_protocol",
    "slterm_path",
    "slterm_document",
    "slterm_workspace",
    "slterm_sidebar",
    "slterm_agents",
    "slterm_hooks",
}

# 历史沿革文档描述上游/旧栈事实，不对当前源码符号做解析。
HISTORICAL_DOCS = {".claude/docs/architecture/provenance.md"}

# 子域文档与模块文档必须存在的固定锚点。
REQUIRED_HEADINGS = ("## 决策与红线", "## 验收与测试")

COMMAND_DOCS = (
    ".claude/docs/operations/commands.md",
    ".claude/docs/release/packaging.md",
    "scripts/release-checklist.md",
)

LINK_RE = re.compile(r"!?\[[^\]]*\]\(([^)]+)\)")
HEADING_RE = re.compile(r"^(#{1,6})\s+(.+?)\s*#*\s*$")
INLINE_CODE_RE = re.compile(r"(?<!`)`([^`\n]+)`(?!`)")
FENCE_RE = re.compile(r"```[^\n]*\n(.*?)```", re.DOTALL)
ENTRY_RE = re.compile(r"^\*\*(.+?)\*\*：")
BOLD_RE = re.compile(r"\*\*([^*\n]+)\*\*")
HEX40_RE = re.compile(r"\b[0-9a-f]{40}\b")
TEMP_REF_RE = re.compile(r"temp/[A-Za-z0-9_.-]+")

# 常见合法外部协议；Windows 盘符单独排除。
EXTERNAL_SCHEMES = ("http:", "https:", "mailto:", "ftp:", "data:", "file:")

# 代码行内 token 的排除项：命令、占位符、环境变量与正则片段。
SYMBOL_EXCLUDED_PREFIXES = ("--", "-", "$", "%", "/", "~", "\\")


def git_lines(*args: str) -> list[str]:
    result = subprocess.run(
        ["git", *args], cwd=ROOT, capture_output=True, check=True
    )
    return [line for line in result.stdout.decode("utf-8").split("\0") if line]


class Repository:
    """一次加载 git 索引与源码符号，供所有检查复用。"""

    def __init__(self) -> None:
        self.files: set[str] = set()
        self.directories: set[str] = {"."}
        for relative in git_lines("ls-files", "-z"):
            self.files.add(relative)
            parent = Path(relative).parent
            while parent.as_posix() not in ("", "."):
                self.directories.add(parent.as_posix())
                parent = parent.parent
        self.markdown = sorted(path for path in self.files if path.endswith(".md"))
        self.source_text = ""
        self.identifiers: set[str] = set()
        self._load_source_index()

    def _load_source_index(self) -> None:
        identifier_re = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")
        parts: list[str] = []
        for relative in self.files:
            if any(relative.startswith(prefix) for prefix in EXCLUDED_PREFIXES):
                continue
            if relative.endswith(".md"):
                continue
            path = ROOT / relative
            try:
                text = path.read_text(encoding="utf-8")
            except (OSError, UnicodeDecodeError):
                continue
            parts.append(text)
            self.identifiers.update(identifier_re.findall(text))
        self.source_text = "\n".join(parts)

    def exists(self, relative: str) -> bool:
        clean = relative.rstrip("/")
        return clean in self.files or clean in self.directories

    def read(self, relative: str) -> str:
        return (ROOT / relative).read_text(encoding="utf-8")


def is_long_term(relative: str) -> bool:
    return (
        relative in {"GLOSSARY.md", ".claude/CLAUDE.md", "scripts/release-checklist.md"}
        or (relative.startswith(".claude/docs/") and relative.endswith(".md"))
        or Path(relative).name == "CLAUDE.md"
    )


def module_documents(repository: Repository) -> list[str]:
    return [
        relative
        for relative in repository.files
        if Path(relative).name == "CLAUDE.md" and relative != ".claude/CLAUDE.md"
    ]


def subdomain_documents(repository: Repository) -> list[str]:
    return [
        relative
        for relative in repository.files
        if relative.startswith(".claude/docs/") and relative.endswith(".md")
    ]


def heading_anchors(text: str) -> set[str]:
    anchors: set[str] = set()
    seen: dict[str, int] = {}
    for line in text.splitlines():
        match = HEADING_RE.match(line)
        if not match:
            continue
        heading = match.group(2)
        heading = re.sub(r"`([^`]*)`", r"\1", heading)
        heading = re.sub(r"\[([^\]]*)\]\([^)]*\)", r"\1", heading)
        slug = heading.strip().lower()
        slug = re.sub(r"[^\w\- ]", "", slug, flags=re.UNICODE)
        slug = slug.replace(" ", "-")
        count = seen.get(slug, 0)
        seen[slug] = count + 1
        anchors.add(slug if count == 0 else f"{slug}-{count}")
    return anchors


def normalize_link(raw: str) -> str:
    target = raw.strip()
    if target.startswith("<") and ">" in target:
        target = target[1 : target.index(">")]
    elif " " in target:
        target = target.split()[0]
    return target.replace("\\", "/")


def check_links(relative: str, text: str, repository: Repository) -> list[tuple[int, str, str]]:
    findings: list[tuple[int, str, str]] = []
    for line_no, line in enumerate(text.splitlines(), 1):
        for raw in LINK_RE.findall(line):
            target = normalize_link(raw)
            if not target or target.startswith(EXTERNAL_SCHEMES):
                continue
            if re.match(r"^[A-Za-z]:/", target):
                continue
            path_part, separator, fragment = target.partition("#")
            fragment = unquote(fragment)
            if not path_part:
                if separator and fragment and fragment not in heading_anchors(text):
                    findings.append((line_no, "link-anchor", target))
                continue
            path_part = unquote(path_part)
            if path_part.startswith("/"):
                absolute = path_part.lstrip("/")
            else:
                absolute = (Path(relative).parent / path_part).as_posix()
            normalized = Path(absolute).as_posix()
            if normalized.startswith(".."):
                findings.append((line_no, "link-path", target))
                continue
            if not repository.exists(normalized):
                findings.append((line_no, "link-path", target))
                continue
            if separator and fragment and normalized.endswith(".md"):
                try:
                    anchors = heading_anchors(repository.read(normalized))
                except (OSError, UnicodeDecodeError):
                    continue
                if fragment not in anchors:
                    findings.append((line_no, "link-anchor", target))
    return findings


def looks_like_path(token: str) -> bool:
    return "/" in token or "\\" in token


def resolve_path(relative: str, path_part: str, repository: Repository) -> str | None:
    """按文档目录、仓库根与唯一后缀依次解析路径。"""
    clean = path_part.strip("/")
    if not clean:
        return None
    candidates: list[str] = []
    if not path_part.startswith("/"):
        candidates.append((Path(relative).parent / clean).as_posix())
    candidates.append(clean)
    for candidate in candidates:
        if repository.exists(candidate):
            return candidate
    suffix = "/" + clean
    for tracked in sorted(repository.files):
        if tracked.endswith(suffix):
            return tracked
    for directory in sorted(repository.directories):
        if directory.endswith(suffix):
            return directory
    return None


def is_checked_path(token: str) -> bool:
    """只有带扩展名的文件或已知根下的多段路径才做存在性校验。"""
    normalized = token.replace("\\", "/").rstrip(".,;:!?")
    path_part = normalized.split("::", 1)[0]
    if not path_part:
        return False
    if path_part.startswith(("target/", "dist/", "~", ".claude/settings")):
        return False
    if re.match(r"^[A-Za-z]:/", path_part):
        return False
    if "X.Y.Z" in path_part:
        return False
    if re.fullmatch(r"[A-Za-z0-9_.-]+\.[A-Za-z0-9]+", path_part):
        return True
    first = path_part.strip("/").split("/", 1)[0]
    return first in KNOWN_ROOTS and "/" in path_part.strip("/")


def check_code_spans(
    relative: str,
    text: str,
    repository: Repository,
) -> list[tuple[int, str, str]]:
    findings: list[tuple[int, str, str]] = []
    historical = relative in HISTORICAL_DOCS
    for line_no, line in enumerate(text.splitlines(), 1):
        for match in INLINE_CODE_RE.finditer(line):
            token = match.group(1).strip()
            if not token or any(char in token for char in "(){}<>*|= "):
                continue
            if token.startswith(SYMBOL_EXCLUDED_PREFIXES):
                continue
            if re.fullmatch(r"[A-Z][A-Z0-9_]+", token):
                continue
            if re.fullmatch(r"[0-9a-fA-F]{7,}", token):
                continue
            if token.startswith(("HKCU", "HKLM", "HKEY_")):
                continue
            if token in SYMBOL_ALLOWLIST:
                continue
            if looks_like_path(token):
                if not is_checked_path(token):
                    continue
                normalized = token.replace("\\", "/").rstrip(".,;:!?")
                path_part, separator, symbol = normalized.partition("::")
                resolved = resolve_path(relative, path_part, repository)
                if resolved is None:
                    findings.append((line_no, "code-path", token))
                    continue
                if separator and symbol and resolved in repository.files:
                    try:
                        body = repository.read(resolved)
                    except (OSError, UnicodeDecodeError):
                        body = ""
                    if re.search(rf"\b{re.escape(symbol)}\b", body) is None:
                        findings.append((line_no, "code-symbol", token))
                continue
            if re.fullmatch(r"[A-Za-z0-9_.-]+\.(?:py|ps1)", token):
                if not any(path.endswith("/" + token) for path in repository.files):
                    findings.append((line_no, "code-script", token))
                continue
            if re.fullmatch(r"[A-Za-z0-9_.-]+\.[A-Za-z0-9]+", token):
                # 裸文件名按外部配置或约定处理，不强行解析到仓库。
                continue
            if historical:
                continue
            if re.fullmatch(r"[a-z][a-z0-9_]*", token) and (
                token.count("_") >= 2 or len(token) >= 16
            ):
                if token not in repository.identifiers:
                    findings.append((line_no, "code-symbol", token))
                continue
            if re.fullmatch(r"[A-Z][A-Za-z0-9]+", token) and len(token) >= 6:
                if token not in repository.identifiers:
                    findings.append((line_no, "code-symbol", token))
                continue
            if re.fullmatch(r"[a-z][a-z0-9_-]*(?:\.[a-z0-9_-]+)+", token) and len(token) >= 5:
                if token in repository.source_text:
                    continue
                last = token.rsplit(".", 1)[-1]
                if last not in repository.identifiers:
                    findings.append((line_no, "code-symbol", token))
    return findings


def check_structure(text: str) -> list[tuple[int, str, str]]:
    findings: list[tuple[int, str, str]] = []
    for heading in REQUIRED_HEADINGS:
        if heading not in text:
            findings.append((1, "doc-structure", heading))
    return findings


def check_temp_references(text: str) -> list[tuple[int, str, str]]:
    findings: list[tuple[int, str, str]] = []
    for line_no, line in enumerate(text.splitlines(), 1):
        for match in TEMP_REF_RE.finditer(line):
            findings.append((line_no, "temp-reference", match.group(0)))
    return findings


def check_glossary(repository: Repository) -> list[tuple[str, int, str, str]]:
    relative = "GLOSSARY.md"
    text = repository.read(relative)
    findings: list[tuple[str, int, str, str]] = []
    entries: list[tuple[str, set[str], int]] = []
    current: set[str] = set()
    for line_no, line in enumerate(text.splitlines(), 1):
        match = ENTRY_RE.match(line)
        if match:
            full = match.group(1).strip()
            base = re.split(r"[（(]", full)[0].strip()
            alias_match = re.search(r"[（(]([^）)]+)[）)]", full)
            aliases = {base}
            if alias_match:
                aliases.add(alias_match.group(1).strip())
            current = aliases
            if not base:
                findings.append((relative, line_no, "glossary-entry", line.strip()))
                continue
            entries.append((base, aliases, line_no))
            continue
        if line.startswith("_Avoid_:"):
            for avoided in re.split(r"[、,]", line[len("_Avoid_:") :]):
                base = re.split(r"[（(]", avoided.strip())[0].strip()
                if base and base in current:
                    findings.append((relative, line_no, "glossary-self-avoid", base))
    names = [base for base, _, _ in entries]
    for name, _, line_no in entries:
        if names.count(name) > 1:
            findings.append((relative, line_no, "glossary-duplicate", name))
    defined = {alias for _, aliases, _ in entries for alias in aliases}
    for line_no, line in enumerate(text.splitlines(), 1):
        for match in BOLD_RE.finditer(line):
            if match.start() == 0 and ENTRY_RE.match(line):
                continue
            span = match.group(1).strip()
            base = re.split(r"[（(]", span)[0].strip()
            if base not in defined:
                findings.append((relative, line_no, "glossary-cross-reference", span))
    return findings


def check_vendor_anchors(repository: Repository) -> list[tuple[str, int, str, str]]:
    findings: list[tuple[str, int, str, str]] = []
    for relative in repository.files:
        if not relative.startswith("vendor/") or not relative.endswith("/CLAUDE.md"):
            continue
        vendor_root = Path(relative).parent
        vcs_path = (vendor_root / ".cargo_vcs_info.json").as_posix()
        text = repository.read(relative)
        match = HEX40_RE.search(text)
        if not match or vcs_path not in repository.files:
            continue
        data = json.loads(repository.read(vcs_path))
        expected = data.get("git", {}).get("sha1", "")
        if expected and expected != match.group(0):
            findings.append((relative, 1, "vendor-anchor", f"{match.group(0)} != {expected}"))
    return findings


def check_doc_map(repository: Repository) -> list[tuple[str, int, str, str]]:
    relative = ".claude/CLAUDE.md"
    text = repository.read(relative)
    findings: list[tuple[str, int, str, str]] = []
    section: list[str] = []
    in_section = False
    for line in text.splitlines():
        if line.startswith("## 文档地图"):
            in_section = True
            continue
        if in_section and line.startswith("## "):
            break
        if in_section:
            section.append(line)
    listed = {
        token.replace("\\", "/")
        for line in section
        for token in INLINE_CODE_RE.findall(line)
    }
    for entry in sorted(listed):
        if not repository.exists(entry):
            findings.append((relative, 1, "doc-map-path", entry))
    required = set(subdomain_documents(repository)) | {"GLOSSARY.md", "release-notes/"}
    for entry in sorted(required - listed):
        findings.append((relative, 1, "doc-map-missing", entry))
    return findings


def check_workspace_documents(repository: Repository) -> list[tuple[str, int, str, str]]:
    manifest = tomllib.loads(repository.read("Cargo.toml"))
    findings: list[tuple[str, int, str, str]] = []
    for member in manifest.get("workspace", {}).get("members", []):
        relative = f"{member}/CLAUDE.md"
        if relative not in repository.files:
            findings.append(("Cargo.toml", 1, "module-doc-missing", relative))
    return findings


def package_names(repository: Repository) -> set[str]:
    names: set[str] = set()
    for relative in repository.files:
        if not relative.endswith("Cargo.toml"):
            continue
        try:
            data = tomllib.loads(repository.read(relative))
        except (tomllib.TOMLDecodeError, UnicodeDecodeError):
            continue
        name = data.get("package", {}).get("name")
        if name:
            names.add(name)
    return names


def test_targets(repository: Repository) -> set[str]:
    targets: set[str] = set()
    for relative in repository.files:
        if not relative.endswith("Cargo.toml"):
            continue
        try:
            data = tomllib.loads(repository.read(relative))
        except (tomllib.TOMLDecodeError, UnicodeDecodeError):
            continue
        for target in data.get("test", []):
            name = target.get("name")
            if name:
                targets.add(name)
    for relative in repository.files:
        match = re.search(r"(?:^|/)tests/([^/]+)\.rs$", relative)
        if match:
            targets.add(match.group(1))
    return targets


def check_commands(
    repository: Repository,
    packages: set[str],
    targets: set[str],
) -> list[tuple[str, int, str, str]]:
    findings: list[tuple[str, int, str, str]] = []
    script_re = re.compile(r"(scripts/[A-Za-z0-9_./-]+\.(?:py|ps1|md))")
    target_re = re.compile(r"--test\s+([A-Za-z0-9_]+)")
    package_re = re.compile(r"(?:^|\s)(?:-p|--package)\s+([A-Za-z0-9_-]+)")
    for relative in COMMAND_DOCS:
        if relative not in repository.files:
            continue
        text = repository.read(relative)
        for fence in FENCE_RE.findall(text):
            for line in fence.splitlines():
                for script in script_re.findall(line):
                    if script not in repository.files:
                        findings.append((relative, 1, "command-script", script))
                for target in target_re.findall(line):
                    if target not in targets:
                        findings.append((relative, 1, "command-test-target", target))
                for package in package_re.findall(line):
                    if package not in packages:
                        findings.append((relative, 1, "command-package", package))
    return findings


def check_allowlist_freshness(repository: Repository) -> list[tuple[str, int, str, str]]:
    corpus = "\n".join(
        repository.read(relative)
        for relative in repository.markdown
        if is_long_term(relative)
    )
    findings: list[tuple[str, int, str, str]] = []
    for token in SYMBOL_ALLOWLIST:
        if token not in corpus:
            findings.append(("scripts/check_doc_consistency.py", 1, "allowlist-stale", token))
    return findings


def collect(repository: Repository) -> list[tuple[str, int, str, str]]:
    findings: list[tuple[str, int, str, str]] = []
    packages = package_names(repository)
    targets = test_targets(repository)
    for relative in repository.markdown:
        if any(relative.startswith(prefix) for prefix in EXCLUDED_PREFIXES):
            continue
        try:
            text = repository.read(relative)
        except (OSError, UnicodeDecodeError):
            continue
        for line_no, rule, detail in check_links(relative, text, repository):
            findings.append((relative, line_no, rule, detail))
        if is_long_term(relative):
            for line_no, rule, detail in check_code_spans(relative, text, repository):
                findings.append((relative, line_no, rule, detail))
            for line_no, rule, detail in check_temp_references(text):
                findings.append((relative, line_no, rule, detail))
    for relative in module_documents(repository) + subdomain_documents(repository):
        try:
            text = repository.read(relative)
        except (OSError, UnicodeDecodeError):
            continue
        for line_no, rule, detail in check_structure(text):
            findings.append((relative, line_no, rule, detail))
    findings.extend(check_glossary(repository))
    findings.extend(check_vendor_anchors(repository))
    findings.extend(check_doc_map(repository))
    findings.extend(check_workspace_documents(repository))
    findings.extend(check_commands(repository, packages, targets))
    findings.extend(check_allowlist_freshness(repository))
    return findings


def report(findings: list[tuple[str, int, str, str]]) -> None:
    for relative, line_no, rule, detail in findings:
        print(f"ERROR: {relative}:{line_no}:{rule}: {detail}")
    print(f"Doc consistency: {len(findings)} finding(s)")


def main() -> int:
    parser = argparse.ArgumentParser(description="Document consistency gate")
    parser.add_argument("mode", nargs="?", default="full", choices=("full", "report"))
    options = parser.parse_args()
    try:
        findings = collect(Repository())
    except (OSError, subprocess.CalledProcessError, tomllib.TOMLDecodeError) as error:
        print(f"Doc consistency check could not complete: {error}", file=sys.stderr)
        return 2
    report(findings)
    if options.mode == "report":
        return 0
    return int(bool(findings))


if __name__ == "__main__":
    raise SystemExit(main())
