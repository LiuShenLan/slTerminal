import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch


ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))

from scripts import check_code_policy as policy


class TempRepository:
    def __init__(self, files):
        self._temp = tempfile.TemporaryDirectory()
        self.root = Path(self._temp.name)
        for relative, content in files.items():
            path = self.root / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(content, encoding="utf-8")

    def __enter__(self):
        self._patch = patch.object(policy, "ROOT", self.root)
        self._patch.start()
        return self

    def __exit__(self, *args):
        self._patch.stop()
        self._temp.cleanup()


class CfgTests(unittest.TestCase):
    def test_win32_in_business_cfg_is_rejected(self):
        source = "#[cfg(windows)]\nfn f() {\n    windows_sys::Win32::System::x();\n}\n"
        with TempRepository({"slterm_app/src/foo.rs": source}):
            findings = policy.check_cfg_branches(["slterm_app/src/foo.rs"])
        self.assertEqual(
            findings,
            [("slterm_app/src/foo.rs", 1, "cfg-win32", "业务模块的 cfg(windows) 含 Win32 调用")],
        )

    def test_std_metadata_branch_and_platform_file_are_allowed(self):
        metadata = (
            "#[cfg(windows)]\n"
            "fn f(m: &Metadata) -> bool {\n"
            "    use std::os::windows::fs::MetadataExt as _;\n"
            "    m.file_attributes() & 0x400 != 0\n"
            "}\n"
        )
        with TempRepository(
            {
                "slterm_app/src/foo.rs": metadata,
                "slterm_app/src/tray.rs": "#[cfg(windows)]\nfn f() { windows_sys::x(); }\n",
            }
        ):
            findings = policy.check_cfg_branches(
                ["slterm_app/src/foo.rs", "slterm_app/src/tray.rs"]
            )
        self.assertEqual(findings, [])


    def test_unconditional_win32_outside_platform_boundary_is_rejected(self):
        source = "use windows_sys::Win32::System::Console::GetConsoleCP;\n"
        with TempRepository(
            {
                "slterm_app/src/foo.rs": source,
                "slterm_app/src/tray.rs": source,
                "slterm_terminal/src/tty/windows/foo.rs": source,
            }
        ):
            findings = policy.check_win32_boundary(
                [
                    "slterm_app/src/foo.rs",
                    "slterm_app/src/tray.rs",
                    "slterm_terminal/src/tty/windows/foo.rs",
                ]
            )
        self.assertEqual(len(findings), 1)
        self.assertEqual(findings[0][0], "slterm_app/src/foo.rs")
        self.assertEqual(findings[0][2], "win32-boundary")

    def test_registry_and_credential_api_names_outside_boundary_are_rejected(self):
        sources = {
            "slterm_app/src/business_a.rs": "let key = winreg::RegKey::predef(root);\n",
            "slterm_app/src/business_b.rs": "RegOpenKeyExW(root, path, 0, KEY_READ, &mut key);\n",
            "slterm_app/src/business_c.rs": "CredReadW(target, CRED_TYPE_GENERIC, None, &mut raw);\n",
            "slterm_app/src/platform/system_proxy.rs": "let key = winreg::RegKey::predef(root);\n",
        }
        with TempRepository(sources):
            findings = policy.check_win32_boundary(list(sources))
        self.assertEqual(
            [(item[0], item[2]) for item in findings],
            [
                ("slterm_app/src/business_a.rs", "win32-boundary"),
                ("slterm_app/src/business_b.rs", "win32-boundary"),
                ("slterm_app/src/business_c.rs", "win32-boundary"),
            ],
        )


class ColorAndWriteTests(unittest.TestCase):
    def test_component_color_is_rejected_but_theme_is_allowed(self):
        color = "let c = gpui::hsla(0.1, 0.2, 0.3, 1.0);\n"
        with TempRepository(
            {
                "slterm_app/src/app_shell/foo.rs": color,
                "slterm_app/src/gpui_terminal/colors.rs": color,
            }
        ):
            findings = policy.check_colors(
                ["slterm_app/src/app_shell/foo.rs", "slterm_app/src/gpui_terminal/colors.rs"]
            )
        self.assertEqual(len(findings), 1)
        self.assertEqual(findings[0][0], "slterm_app/src/app_shell/foo.rs")

    def test_direct_write_is_rejected_unless_allowlisted(self):
        write = "std::fs::write(path, bytes)?;\n"
        with TempRepository(
            {
                "slterm_app/src/foo.rs": write,
                "slterm_app/build/i18n.rs": write,
            }
        ):
            findings = policy.check_writes(["slterm_app/src/foo.rs", "slterm_app/build/i18n.rs"])
        self.assertEqual(
            findings,
            [("slterm_app/src/foo.rs", 1, "direct-write", "std::fs::write(path, bytes)?;")],
        )

    def test_test_modules_are_excluded_from_production_scan(self):
        source = (
            "fn production() {}\n"
            "#[cfg(test)]\n"
            "mod tests {\n"
            "    fn helper() { std::fs::write(path, b\"x\"); }\n"
            "}\n"
        )
        with TempRepository({"slterm_app/src/foo.rs": source}):
            findings = policy.check_writes(["slterm_app/src/foo.rs"])
        self.assertEqual(findings, [])


class UiScaleTests(unittest.TestCase):
    def test_bare_px_literal_is_rejected_but_scaled_forms_allowed(self):
        sources = {
            "slterm_app/src/app_shell/dialog.rs": (
                "fn f() { let a = px(560.0); let b = px(12.0 * zoom * ui_scale()); }\n"
            ),
            "slterm_app/src/gpui_terminal/view.rs": (
                "fn g() { let a = crate::app_shell::ui_scale::px(16.0); let z = px(0.0); }\n"
            ),
            "slterm_app/src/platform/dialog.rs": "fn p() { let a = px(560.0); }\n",
        }
        with TempRepository(sources):
            findings = policy.check_ui_scale_px(list(sources))
        self.assertEqual(
            findings,
            [
                (
                    "slterm_app/src/app_shell/dialog.rs",
                    1,
                    "unscaled-ui-px",
                    "fn f() { let a = px(560.0); let b = px(12.0 * zoom * ui_scale()); }",
                )
            ],
        )

    def test_cfg_test_items_do_not_hide_following_production_code(self):
        source = (
            "#[cfg(all(test, feature = \"gpui-test-support\"))]\n"
            "mod tests {\n"
            "    fn helper() { let _ = px(12.0); }\n"
            "}\n"
            "fn production() { let _ = px(24.0); }\n"
        )
        with TempRepository({"slterm_app/src/app_shell/foo.rs": source}):
            findings = policy.check_ui_scale_px(["slterm_app/src/app_shell/foo.rs"])
        self.assertEqual(
            findings,
            [("slterm_app/src/app_shell/foo.rs", 5, "unscaled-ui-px", "fn production() { let _ = px(24.0); }")],
        )


class SecretTests(unittest.TestCase):
    def test_realistic_secret_shape_is_rejected_and_placeholder_allowed(self):
        with TempRepository(
            {
                "leak.txt": "sk-" + "a" * 24 + "\n",
                "fixture.rs": "let token = \"sk-test-abcdefghijklmnop\";\n",
            }
        ):
            findings = policy.check_secrets(["leak.txt", "fixture.rs"])
        self.assertEqual(len(findings), 1)
        self.assertEqual(findings[0][0], "leak.txt")


class BlockingTests(unittest.TestCase):
    def test_excess_blocking_call_is_reported(self):
        source = "fn f() {\n    thread::sleep(x);\n    thread::sleep(y);\n}\n"
        key = ("slterm_app/src/app_shell/foo.rs", "thread-sleep")
        with TempRepository({"slterm_app/src/app_shell/foo.rs": source}):
            with patch.dict(policy.BLOCK_ALLOWLIST, {key: (1, "test")}, clear=True):
                findings = policy.check_blocking(["slterm_app/src/app_shell/foo.rs"])
        self.assertEqual(
            findings,
            [("slterm_app/src/app_shell/foo.rs", 3, "foreground-block", "thread-sleep")],
        )

    def test_blocking_terminal_command_send_is_rejected_but_shutdown_allowed(self):
        source = (
            "fn f(sender: &EventLoopSender) {\n"
            "    let _ = sender.send(Msg::Input(bytes));\n"
            "    let _ = sender.send(Msg::Shutdown);\n"
            "    let _ = sender.try_send(Msg::Input(bytes));\n"
            "}\n"
        )
        with TempRepository({"slterm_app/src/app_shell/foo.rs": source}):
            with patch.dict(policy.BLOCK_ALLOWLIST, {}, clear=True):
                findings = policy.check_blocking(["slterm_app/src/app_shell/foo.rs"])
        self.assertEqual(
            findings,
            [
                (
                    "slterm_app/src/app_shell/foo.rs",
                    2,
                    "foreground-block",
                    "terminal-command-send",
                )
            ],
        )

    def test_blocking_platform_symbols_in_ui_prefix_are_rejected(self):
        sources = {
            "slterm_app/src/app_shell/foo.rs": "fn f() { let _ = crate::platform::system_proxy::read(); }\n",
            "slterm_app/src/gpui_terminal/bar.rs": "fn g() { tty::refresh_environment(&mut options); }\n",
            "slterm_app/src/app_shell/baz.rs": "fn h() { windows.wait_tray_available(timeout); }\n",
            "slterm_app/src/platform/local_environment.rs": "fn bg() { let _ = system_proxy::read(); }\n",
        }
        with TempRepository(sources):
            with patch.dict(policy.BLOCK_ALLOWLIST, {}, clear=True):
                findings = policy.check_blocking(list(sources))
        self.assertEqual(
            [(item[0], item[2], item[3]) for item in findings],
            [
                (
                    "slterm_app/src/app_shell/foo.rs",
                    "foreground-block",
                    "platform-sync",
                ),
                (
                    "slterm_app/src/gpui_terminal/bar.rs",
                    "foreground-block",
                    "platform-sync",
                ),
                (
                    "slterm_app/src/app_shell/baz.rs",
                    "foreground-block",
                    "platform-sync",
                ),
            ],
        )

    def test_shrunk_allowlist_is_stale(self):
        key = ("slterm_app/src/app_shell/foo.rs", "thread-sleep")
        with TempRepository({"slterm_app/src/app_shell/foo.rs": "fn f() {}\n"}):
            with patch.dict(policy.BLOCK_ALLOWLIST, {key: (1, "test")}, clear=True):
                findings = policy.check_blocking(["slterm_app/src/app_shell/foo.rs"])
        self.assertEqual(
            findings,
            [("slterm_app/src/app_shell/foo.rs", 1, "allowlist-stale", "thread-sleep 0<1")],
        )


class AllowlistTests(unittest.TestCase):
    def test_stale_write_allowlist_is_reported(self):
        with TempRepository({"other.rs": "fn f() {}\n"}):
            with patch.dict(
                policy.WRITE_ALLOWLIST,
                {"missing.rs": ("fs::write", "test")},
                clear=True,
            ):
                with patch.dict(policy.CFG_ALLOWLIST, {}, clear=True):
                    findings = policy.check_write_allowlist(["other.rs"])
        self.assertEqual(
            findings,
            [
                (
                    "scripts/check_code_policy.py",
                    1,
                    "allowlist-stale",
                    "missing.rs:fs::write",
                )
            ],
        )



    def test_platform_allowlist_must_still_match_win32_calls(self):
        with TempRepository(
            {
                "slterm_app/src/tray.rs": "fn f() { windows_sys::x(); }\n",
                "slterm_app/src/taskbar.rs": "fn f() {}\n",
            }
        ):
            with patch.dict(
                policy.PLATFORM_FILES,
                {
                    "slterm_app/src/tray.rs": "tray",
                    "slterm_app/src/taskbar.rs": "taskbar",
                    "slterm_app/src/missing.rs": "missing",
                },
                clear=True,
            ):
                findings = policy.check_platform_allowlist(
                    ["slterm_app/src/tray.rs", "slterm_app/src/taskbar.rs"]
                )
        self.assertEqual(
            findings,
            [
                (
                    "scripts/check_code_policy.py",
                    1,
                    "allowlist-stale",
                    "slterm_app/src/taskbar.rs:no-win32",
                ),
                (
                    "scripts/check_code_policy.py",
                    1,
                    "allowlist-stale",
                    "slterm_app/src/missing.rs",
                ),
            ],
        )


if __name__ == "__main__":
    unittest.main()
