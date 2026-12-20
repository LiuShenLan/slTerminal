#!/usr/bin/env python3
"""从 vscode-icons 源码快照生成内嵌文件/文件夹图标资产与映射表。"""

from __future__ import annotations

import argparse
import json
import re
import shutil
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_SOURCE = ROOT / "temp" / "vscode-icons"
DEFAULT_ASSETS = ROOT / "assets" / "file-icons"
DEFAULT_RUST = ROOT / "slterm_app" / "src" / "app_shell" / "file_icons_data.rs"
ASSET_PREFIX = "icons/file-icons/"

DEFAULT_FILE = "default_file.svg"
DEFAULT_FOLDER = "default_folder.svg"
DEFAULT_FOLDER_OPENED = "default_folder_opened.svg"


class ManifestParseError(ValueError):
    """manifest 源码不符合预期结构。"""


class LanguageRef:
    def __init__(self, name: str) -> None:
        self.name = name


class ManifestParser:
    """最小 TS 对象字面量解析器：仅支持 manifest 所需语法。"""

    def __init__(self, text: str) -> None:
        self.text = text
        self.index = 0

    def parse(self):
        self._skip_ws()
        value = self._parse_value()
        return value

    def _skip_ws(self) -> None:
        while self.index < len(self.text):
            char = self.text[self.index]
            if char.isspace():
                self.index += 1
            elif self.text.startswith("//", self.index):
                newline = self.text.find("\n", self.index)
                self.index = len(self.text) if newline == -1 else newline + 1
            elif self.text.startswith("/*", self.index):
                end = self.text.find("*/", self.index + 2)
                if end == -1:
                    raise ManifestParseError("unterminated comment")
                self.index = end + 2
            else:
                return

    def _peek(self) -> str:
        self._skip_ws()
        if self.index >= len(self.text):
            raise ManifestParseError("unexpected end of manifest")
        return self.text[self.index]

    def _expect(self, char: str) -> None:
        if self._peek() != char:
            raise ManifestParseError(f"expected {char!r} at {self.index}")
        self.index += 1

    def _parse_value(self):
        char = self._peek()
        if char == "{":
            return self._parse_object()
        if char == "[":
            return self._parse_array()
        if char == "'":
            return self._parse_string()
        if char.isdigit() or char == "-":
            return self._parse_number()
        if char.isalpha() or char == "_":
            return self._parse_identifier_value()
        raise ManifestParseError(f"unexpected character {char!r} at {self.index}")

    def _parse_object(self) -> dict:
        self._expect("{")
        result: dict = {}
        while self._peek() != "}":
            char = self._peek()
            if char == "'":
                key = self._parse_string()
            else:
                key = self._parse_identifier()
            self._expect(":")
            result[key] = self._parse_value()
            if self._peek() == ",":
                self.index += 1
        self._expect("}")
        return result

    def _parse_array(self) -> list:
        self._expect("[")
        result = []
        while self._peek() != "]":
            result.append(self._parse_value())
            if self._peek() == ",":
                self.index += 1
        self._expect("]")
        return result

    def _parse_string(self) -> str:
        self._expect("'")
        chars = []
        while self.index < len(self.text):
            char = self.text[self.index]
            self.index += 1
            if char == "\\":
                if self.index >= len(self.text):
                    raise ManifestParseError("unterminated escape")
                escaped = self.text[self.index]
                self.index += 1
                chars.append({"n": "\n", "t": "\t", "r": "\r"}.get(escaped, escaped))
            elif char == "'":
                return "".join(chars)
            else:
                chars.append(char)
        raise ManifestParseError("unterminated string")

    def _parse_number(self):
        match = re.match(r"-?\d+(?:\.\d+)?", self.text[self.index :])
        if not match:
            raise ManifestParseError("invalid number")
        self.index += match.end()
        raw = match.group(0)
        return float(raw) if "." in raw else int(raw)

    def _parse_identifier(self) -> str:
        match = re.match(r"[A-Za-z_$][A-Za-z0-9_$]*", self.text[self.index :])
        if not match:
            raise ManifestParseError(f"invalid identifier at {self.index}")
        self.index += match.end()
        return match.group(0)

    def _parse_identifier_value(self):
        name = self._parse_identifier()
        if name == "true":
            return True
        if name == "false":
            return False
        if name == "null":
            return None
        if self._peek() == ".":
            self.index += 1
            member = self._parse_identifier()
            if name != "languages":
                raise ManifestParseError(f"unsupported reference {name}.{member}")
            return LanguageRef(member)
        if self._peek() == "(":
            raise ManifestParseError(f"unsupported call {name}()")
        raise ManifestParseError(f"unsupported identifier {name}")


def parse_manifest(path: Path, export_name: str):
    text = path.read_text(encoding="utf-8")
    marker = re.search(rf"export\s+const\s+{re.escape(export_name)}\b[^=]*=", text)
    if not marker:
        raise ManifestParseError(f"missing export {export_name} in {path}")
    return ManifestParser(text[marker.end() :]).parse()


def load_manifests(source: Path):
    manifest_dir = source / "src" / "iconsManifest"
    languages = parse_manifest(manifest_dir / "languages.ts", "languages")
    files = parse_manifest(manifest_dir / "supportedExtensions.ts", "extensions")
    folders = parse_manifest(manifest_dir / "supportedFolders.ts", "extensions")
    return languages, files, folders


def _remove_first_dot(value: str) -> str:
    return value[1:] if value.startswith(".") else value


def _sort_by_icon(entries: list[dict]) -> list[dict]:
    return sorted(entries, key=lambda entry: entry["icon"])


def build_file_maps(languages: dict, files: dict) -> tuple[dict[str, str], dict[str, str]]:
    entries = [
        entry
        for entry in files.get("supported", [])
        if not entry.get("disabled") and entry.get("icon")
    ]
    names: dict[str, str] = {}
    extensions: dict[str, str] = {}

    for entry in _sort_by_icon(entries):
        icon = entry["icon"]
        for language_ref in entry.get("languages", []):
            language = languages[language_ref.name]
            for ext in language.get("knownExtensions", []):
                extensions[_remove_first_dot(ext).lower()] = icon
            for name in language.get("knownFilenames", []):
                names[name.lower()] = icon
        is_filename = bool(entry.get("filename"))
        for value in entry.get("extensions", []):
            if is_filename:
                names[value.lower()] = icon
            else:
                extensions[_remove_first_dot(value).lower()] = icon
        filename_globs = entry.get("filenamesGlob") or []
        extension_globs = entry.get("extensionsGlob") or []
        if filename_globs and extension_globs:
            for prefix in filename_globs:
                for suffix in extension_globs:
                    combined = f"{prefix}.{suffix}"
                    if is_filename:
                        names[combined.lower()] = icon
                    else:
                        extensions[_remove_first_dot(combined).lower()] = icon
    return names, extensions


def build_folder_map(folders: dict) -> dict[str, str]:
    entries = [
        entry
        for entry in folders.get("supported", [])
        if not entry.get("disabled") and entry.get("icon")
    ]
    names: dict[str, str] = {}
    for entry in _sort_by_icon(entries):
        icon = entry["icon"]
        for name in entry.get("extensions", []):
            names[name.lower()] = icon
    return names


def _asset_path(filename: str) -> str:
    return ASSET_PREFIX + filename


def _rust_string(value: str) -> str:
    return json.dumps(value, ensure_ascii=False)


def _rust_map_rows(rows: list[tuple[str, ...]], per_line: int = 4) -> str:
    rendered = [
        "    (" + ", ".join(_rust_string(item) for item in row) + ")," for row in rows
    ]
    return "\n".join(
        " ".join(rendered[index : index + per_line])
        for index in range(0, len(rendered), per_line)
    )


def select_asset_files(
    source: Path,
    file_names: dict[str, str],
    file_extensions: dict[str, str],
    folder_names: dict[str, str],
) -> list[str]:
    icons = source / "icons"
    files = {DEFAULT_FILE, DEFAULT_FOLDER, DEFAULT_FOLDER_OPENED}
    for icon in set(file_names.values()) | set(file_extensions.values()):
        files.add(f"file_type_{icon}.svg")
    for icon in set(folder_names.values()):
        files.add(f"folder_type_{icon}.svg")
        files.add(f"folder_type_{icon}_opened.svg")
    missing = sorted(name for name in files if not (icons / name).is_file())
    if missing:
        raise ManifestParseError(f"missing icon files: {', '.join(missing)}")
    return sorted(files)


def render_rust_file(
    file_names: dict[str, str],
    file_extensions: dict[str, str],
    folder_names: dict[str, str],
    asset_files: list[str],
    version: str,
    commit: str,
) -> str:
    name_rows = [
        (key, _asset_path(f"file_type_{icon}.svg"))
        for key, icon in sorted(file_names.items())
    ]
    extension_rows = [
        (key, _asset_path(f"file_type_{icon}.svg"))
        for key, icon in sorted(file_extensions.items())
    ]
    folder_rows = [
        (
            key,
            _asset_path(f"folder_type_{icon}.svg"),
            _asset_path(f"folder_type_{icon}_opened.svg"),
        )
        for key, icon in sorted(folder_names.items())
    ]
    asset_rows = [
        (_asset_path(name), f"../../../assets/file-icons/{name}")
        for name in asset_files
    ]
    lines = [
        "//! 自动生成：vscode-icons 文件/文件夹图标映射与资产表；请勿手改。",
        f"//! 上游：vscode-icons {version}（commit {commit}，MIT）；生成脚本 scripts/generate_file_icons.py。",
        "",
        "#[rustfmt::skip]",
        "pub(super) const FILE_NAMES: &[(&str, &str)] = &[",
        _rust_map_rows(name_rows),
        "];",
        "",
        "#[rustfmt::skip]",
        "pub(super) const FILE_EXTENSIONS: &[(&str, &str)] = &[",
        _rust_map_rows(extension_rows),
        "];",
        "",
        "#[rustfmt::skip]",
        "pub(super) const FOLDER_NAMES: &[(&str, &str, &str)] = &[",
        _rust_map_rows(folder_rows),
        "];",
        "",
        f'pub(super) const DEFAULT_FILE_ICON: &str = {_rust_string(_asset_path(DEFAULT_FILE))};',
        f'pub(super) const DEFAULT_FOLDER_ICON: &str = {_rust_string(_asset_path(DEFAULT_FOLDER))};',
        f'pub(super) const DEFAULT_FOLDER_OPENED_ICON: &str = {_rust_string(_asset_path(DEFAULT_FOLDER_OPENED))};',
        "",
        "#[rustfmt::skip]",
        "pub(super) const FILE_ICON_ASSETS: &[(&str, &[u8])] = &[",
    ]
    rendered_assets = [
        f"    ({_rust_string(path)}, include_bytes!({_rust_string(relative)})),"
        for path, relative in asset_rows
    ]
    lines.extend(
        " ".join(rendered_assets[index : index + 4])
        for index in range(0, len(rendered_assets), 4)
    )
    lines.append("];")
    lines.append("")
    return "\n".join(lines)


def _source_metadata(source: Path) -> tuple[str, str]:
    package = json.loads((source / "package.json").read_text(encoding="utf-8"))
    version = str(package.get("version", "unknown"))
    commit = "unknown"
    try:
        result = subprocess.run(
            ["git", "-C", str(source), "rev-parse", "HEAD"],
            check=True,
            capture_output=True,
            text=True,
        )
        commit = result.stdout.strip()
    except (OSError, subprocess.CalledProcessError):
        pass
    return version, commit


def generate(source: Path, assets_dir: Path, rust_path: Path) -> None:
    languages, files, folders = load_manifests(source)
    file_names, file_extensions = build_file_maps(languages, files)
    folder_names = build_folder_map(folders)
    asset_files = select_asset_files(source, file_names, file_extensions, folder_names)
    version, commit = _source_metadata(source)

    assets_dir.mkdir(parents=True, exist_ok=True)
    expected = set(asset_files)
    for existing in assets_dir.glob("*.svg"):
        if existing.name not in expected:
            existing.unlink()
    for name in asset_files:
        shutil.copyfile(source / "icons" / name, assets_dir / name)
    rust_path.parent.mkdir(parents=True, exist_ok=True)
    rust_path.write_text(
        render_rust_file(
            file_names, file_extensions, folder_names, asset_files, version, commit
        ),
        encoding="utf-8",
        newline="\n",
    )


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", type=Path, default=DEFAULT_SOURCE)
    parser.add_argument("--assets-dir", type=Path, default=DEFAULT_ASSETS)
    parser.add_argument("--rust-out", type=Path, default=DEFAULT_RUST)
    args = parser.parse_args()
    generate(args.source, args.assets_dir, args.rust_out)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
