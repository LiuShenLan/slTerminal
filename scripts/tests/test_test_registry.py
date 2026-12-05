import sys
import unittest
from pathlib import Path
from unittest.mock import patch


ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))

from scripts import check_test_registry as registry


class SectionTests(unittest.TestCase):
    def test_conditional_section_stops_at_next_heading(self):
        text = (
            "## 条件跳过用例\n"
            "- `first_test`\n"
            "## 验收与测试\n"
            "- `not_registered`\n"
        )
        self.assertEqual(registry.conditional_section(text), "- `first_test`")

    def test_registered_names_strip_module_paths(self):
        names = registry.registered_names("`mod.rs::some_test_name` `file.rs::other_test`")
        self.assertIn("some_test_name", names)
        self.assertIn("other_test", names)


class SkipSiteTests(unittest.TestCase):
    def collect(self, files, exemptions):
        contents = {registry.EXEMPTIONS: exemptions, **files}
        with patch.object(registry, "tracked_rust_files", return_value=list(files)):
            with patch.object(registry, "read", side_effect=lambda path: contents[path]):
                return registry.collect()

    def test_registered_skip_is_clean(self):
        findings = self.collect(
            {
                "crate/tests/a.rs": (
                    "#[test]\n"
                    "fn registered_test() {\n"
                    "    eprintln!(\"环境缺失，跳过\");\n"
                    "}\n"
                )
            },
            "## 条件跳过用例\n- `registered_test`\n",
        )
        self.assertEqual(findings, [])

    def test_unregistered_skip_is_reported(self):
        findings = self.collect(
            {
                "crate/tests/a.rs": (
                    "#[test]\n"
                    "fn missing_test() {\n"
                    "    eprintln!(\"环境缺失，跳过\");\n"
                    "}\n"
                )
            },
            "## 条件跳过用例\n- `other_test`\n",
        )
        self.assertEqual(
            findings,
            [("crate/tests/a.rs", 3, "skip-unregistered", "missing_test (skip)")],
        )

    def test_ignore_attribute_is_reported(self):
        findings = self.collect(
            {
                "crate/tests/a.rs": (
                    "#[ignore]\n"
                    "#[test]\n"
                    "fn ignored_test() {}\n"
                )
            },
            "## 条件跳过用例\n",
        )
        self.assertEqual(
            findings,
            [("crate/tests/a.rs", 1, "skip-unregistered", "ignored_test (#[ignore])")],
        )

    def test_env_gate_is_reported(self):
        findings = self.collect(
            {
                "crate/tests/a.rs": (
                    "#[test]\n"
                    "fn gated_test() {\n"
                    "    let _ = std::env::var(\"SLTERM_TEST_STORE\");\n"
                    "}\n"
                )
            },
            "## 条件跳过用例\n",
        )
        self.assertEqual(
            findings,
            [("crate/tests/a.rs", 3, "skip-unregistered", "gated_test (env)")],
        )

    def test_production_skip_text_is_ignored(self):
        findings = self.collect(
            {"crate/src/lib.rs": "fn helper() { eprintln!(\"跳过\"); }\n"},
            "## 条件跳过用例\n",
        )
        self.assertEqual(findings, [])

    def test_inline_test_module_skip_is_reported(self):
        source = (
            "fn production() {}\n"
            "\n"
            "#[cfg(test)]\n"
            "mod tests {\n"
            "    #[test]\n"
            "    fn inline_test() {\n"
            "        eprintln!(\"环境缺失，跳过\");\n"
            "    }\n"
            "}\n"
        )
        findings = self.collect(
            {"crate/src/lib.rs": source},
            "## 条件跳过用例\n",
        )
        self.assertEqual(
            findings,
            [("crate/src/lib.rs", 7, "skip-unregistered", "inline_test (skip)")],
        )

    def test_env_name_in_comment_and_const_is_not_a_gate(self):
        source = (
            "#[cfg(test)]\n"
            "mod tests {\n"
            "    /// 显式设 `SLTERM_TEST_STORE=1` 才运行。\n"
            "    const STORE_ENV: &str = \"SLTERM_TEST_STORE\";\n"
            "    #[test]\n"
            "    fn regular_test() {}\n"
            "}\n"
        )
        findings = self.collect(
            {"crate/src/lib.rs": source},
            "## 条件跳过用例\n",
        )
        self.assertEqual(findings, [])

    def test_registered_inline_test_module_skip_is_clean(self):
        source = (
            "#[cfg(all(test, feature = \"gpui-test-support\"))]\n"
            "mod tests {\n"
            "    #[test]\n"
            "    fn inline_registered() {\n"
            "        let _ = std::env::var(\"SLTERM_TEST_STORE\");\n"
            "    }\n"
            "}\n"
        )
        findings = self.collect(
            {"crate/src/lib.rs": source},
            "## 条件跳过用例\n- `inline_registered`\n",
        )
        self.assertEqual(findings, [])

    def test_production_code_after_inline_tests_is_ignored(self):
        source = (
            "#[cfg(test)]\n"
            "mod tests {\n"
            "    #[test]\n"
            "    fn checked() {}\n"
            "}\n"
            "\n"
            "fn after_tests() { eprintln!(\"跳过\"); }\n"
        )
        findings = self.collect(
            {"crate/src/lib.rs": source},
            "## 条件跳过用例\n",
        )
        self.assertEqual(findings, [])

    def test_stale_allowlist_entry_is_reported(self):
        with patch.dict(registry.SKIP_ALLOWLIST, {"ghost_test": "test"}, clear=True):
            findings = self.collect({"crate/tests/a.rs": ""}, "## 条件跳过用例\n")
        self.assertEqual(
            findings,
            [("scripts/check_test_registry.py", 1, "allowlist-stale", "ghost_test")],
        )


if __name__ == "__main__":
    unittest.main()
