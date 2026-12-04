import json
import sys
import unittest
from pathlib import Path
from unittest.mock import patch


ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))

from scripts import check_doc_consistency as consistency


class FakeRepository:
    def __init__(self, files=None, contents=None, identifiers=None, source_text=""):
        self.files = set(files or [])
        self.directories = {"."}
        for relative in self.files:
            parent = Path(relative).parent
            while parent.as_posix() not in ("", "."):
                self.directories.add(parent.as_posix())
                parent = parent.parent
        self.contents = dict(contents or {})
        self.identifiers = set(identifiers or [])
        self.source_text = source_text
        self.markdown = sorted(path for path in self.files if path.endswith(".md"))

    def exists(self, relative):
        clean = relative.rstrip("/")
        return clean in self.files or clean in self.directories

    def read(self, relative):
        return self.contents[relative]


class LinkTests(unittest.TestCase):
    def test_missing_link_and_anchor_are_reported(self):
        repository = FakeRepository(
            files=["docs/a.md", "docs/b.md"],
            contents={
                "docs/a.md": "[ok](b.md) [bad](missing.md) [anchor](b.md#决策与红线) [no](#缺失)",
                "docs/b.md": "## 决策与红线\n",
            },
        )
        findings = consistency.check_links("docs/a.md", repository.read("docs/a.md"), repository)
        self.assertEqual(
            findings,
            [(1, "link-path", "missing.md"), (1, "link-anchor", "#缺失")],
        )

    def test_external_links_are_skipped(self):
        repository = FakeRepository(files=["docs/a.md"], contents={"docs/a.md": ""})
        findings = consistency.check_links(
            "docs/a.md", "[x](https://example.com/a.md) [y](mailto:a@b.c)", repository
        )
        self.assertEqual(findings, [])


class CodeSpanTests(unittest.TestCase):
    def test_relative_path_and_suffix_resolution(self):
        files = [
            "slterm_app/src/app_shell/CLAUDE.md",
            "slterm_app/src/app_shell/platform/CLAUDE.md",
            "slterm_app/src/event_loop/mod.rs",
        ]
        repository = FakeRepository(files=files)
        text = "`platform/CLAUDE.md` `slterm_app/src/event_loop/mod.rs`"
        self.assertEqual(consistency.check_code_spans(files[0], text, repository), [])

    def test_missing_path_is_reported(self):
        repository = FakeRepository(files=["slterm_app/src/lib.rs"])
        findings = consistency.check_code_spans(
            "slterm_app/src/CLAUDE.md", "`slterm_app/src/missing.rs`", repository
        )
        self.assertEqual(findings, [(1, "code-path", "slterm_app/src/missing.rs")])

    def test_symbols_hashes_and_dotted_keys(self):
        repository = FakeRepository(
            identifiers={"document_autosave", "ProjectSnapshot"},
            source_text="app.focus",
        )
        text = (
            "`document_autosave` `ProjectSnapshot` `app.focus` "
            "`interaction.document_autosave` `old_missing_symbol` `MissingType` "
            "`e537d528c508e8607d0f5f9fd25e5902f40d661e`"
        )
        findings = consistency.check_code_spans("docs/x.md", text, repository)
        self.assertEqual(
            findings,
            [
                (1, "code-symbol", "old_missing_symbol"),
                (1, "code-symbol", "MissingType"),
            ],
        )

    def test_scripts_and_bare_files(self):
        repository = FakeRepository(files=["scripts/tests/package-release.tests.ps1"])
        text = "`package-release.tests.ps1` `missing.ps1` `unreleased.md`"
        findings = consistency.check_code_spans("docs/x.md", text, repository)
        self.assertEqual(findings, [(1, "code-script", "missing.ps1")])


class StructureAndTempTests(unittest.TestCase):
    def test_structure_requires_both_headings(self):
        self.assertEqual(
            consistency.check_structure("## 决策与红线\n"),
            [(1, "doc-structure", "## 验收与测试")],
        )
        self.assertEqual(consistency.check_structure("## 决策与红线\n## 验收与测试\n"), [])

    def test_temp_file_references_are_rejected(self):
        findings = consistency.check_temp_references("见 temp/notes.md 与 `temp/` 目录")
        self.assertEqual(findings, [(1, "temp-reference", "temp/notes.md")])


class GlossaryTests(unittest.TestCase):
    def test_alias_cross_reference_and_self_avoid(self):
        text = (
            "**面板组（PanelGroup）**：布局叶节点。\n"
            "_Avoid_: 组\n"
            "**面板（Panel）**：内容为 **PanelGroup**。\n"
            "_Avoid_: Panel\n"
        )
        repository = FakeRepository(files=["GLOSSARY.md"], contents={"GLOSSARY.md": text})
        findings = consistency.check_glossary(repository)
        self.assertEqual(findings, [("GLOSSARY.md", 4, "glossary-self-avoid", "Panel")])

    def test_unknown_cross_reference_is_reported(self):
        text = "**项目（Project）**：引用 **MissingTerm**。\n"
        repository = FakeRepository(files=["GLOSSARY.md"], contents={"GLOSSARY.md": text})
        self.assertIn(
            ("GLOSSARY.md", 1, "glossary-cross-reference", "MissingTerm"),
            consistency.check_glossary(repository),
        )


class VendorAndStructureTests(unittest.TestCase):
    def test_vendor_anchor_must_match_vcs_info(self):
        anchor = "8cb4114a4d7e5bab75d74466422e032de31d83df"
        other = "9f62f346c6841d1af4ab3eb8267c73041c8c4ee6"
        files = ["vendor/x/CLAUDE.md", "vendor/x/.cargo_vcs_info.json"]
        repository = FakeRepository(
            files=files,
            contents={
                "vendor/x/CLAUDE.md": f"锚 `{anchor}`。\n",
                "vendor/x/.cargo_vcs_info.json": json.dumps({"git": {"sha1": other}}),
            },
        )
        self.assertEqual(
            consistency.check_vendor_anchors(repository),
            [("vendor/x/CLAUDE.md", 1, "vendor-anchor", f"{anchor} != {other}")],
        )

    def test_workspace_member_requires_module_document(self):
        repository = FakeRepository(
            files=["Cargo.toml"],
            contents={"Cargo.toml": '[workspace]\nmembers = ["slterm_app"]\n'},
        )
        self.assertEqual(
            consistency.check_workspace_documents(repository),
            [("Cargo.toml", 1, "module-doc-missing", "slterm_app/CLAUDE.md")],
        )


class CommandTests(unittest.TestCase):
    def test_command_facts_are_resolved(self):
        text = (
            "```\n"
            "python scripts/missing.py\n"
            "cargo test -p missing_package --test missing_target\n"
            "```\n"
        )
        repository = FakeRepository(
            files=[".claude/docs/operations/commands.md"],
            contents={".claude/docs/operations/commands.md": text},
        )
        with patch.object(consistency, "COMMAND_DOCS", (".claude/docs/operations/commands.md",)):
            findings = consistency.check_commands(repository, {"slterm"}, {"lib_tests"})
        self.assertIn(
            (".claude/docs/operations/commands.md", 1, "command-script", "scripts/missing.py"),
            findings,
        )
        self.assertIn(
            (
                ".claude/docs/operations/commands.md",
                1,
                "command-test-target",
                "missing_target",
            ),
            findings,
        )
        self.assertIn(
            (
                ".claude/docs/operations/commands.md",
                1,
                "command-package",
                "missing_package",
            ),
            findings,
        )


class AllowlistTests(unittest.TestCase):
    def test_stale_allowlist_entry_is_reported(self):
        repository = FakeRepository(
            files=["docs/CLAUDE.md"],
            contents={"docs/CLAUDE.md": "正文\n"},
        )
        with patch.dict(consistency.SYMBOL_ALLOWLIST, {"ghost_token": "test"}, clear=True):
            findings = consistency.check_allowlist_freshness(repository)
        self.assertEqual(
            findings,
            [("scripts/check_doc_consistency.py", 1, "allowlist-stale", "ghost_token")],
        )


if __name__ == "__main__":
    unittest.main()
