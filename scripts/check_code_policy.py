#!/usr/bin/env python3
"""代码红线静态门禁：平台分支、颜色、写盘、凭据形态与前台阻塞。

只做确定性文本判定；每条白名单都必须仍命中，失配即失败。
"""

from __future__ import annotations

import argparse
import re
import subprocess
import sys
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]

TEST_PATH_MARKERS = ("/tests/", "_tests.rs", "/tests.rs", "_tests/")
TEST_CFG_RE = re.compile(r"^\s*#\[cfg\([^)]*\btest\b")
CFG_WINDOWS_RE = re.compile(r"#\[cfg\((?!not\()([^)]*\bwindows\b[^)]*)\)\]")
WIN32_RE = re.compile(
    r"\bwindows_sys\b|\bwindows::Win32\b|\bwinapi\b|#\[link\(|"
    r"\bwinreg\b|\bReg[A-Z][A-Za-z0-9_]*\b|\bCred[A-Z][A-Za-z0-9_]*\b"
)
PLATFORM_PREFIXES = (
    "slterm_app/src/platform/",
    "slterm_terminal/src/tty/windows/",
)
# 不在 platform/ 目录、但属于封闭平台实现的文件；新增 Win32 调用应落在这些边界。
PLATFORM_FILES = {
    "slterm_app/src/tray.rs": "托盘 Shell_NotifyIcon 封闭实现",
    "slterm_app/src/taskbar.rs": "任务栏 ITaskbarList3 封闭实现",
    "slterm_app/src/windowing/focus.rs": "窗口聚焦 Win32 封闭实现",
    "slterm_app/src/ai_hook/windows.rs": "hook 命名管道与进程身份 Win32 封闭实现",
    "slterm_app/src/atomic_file.rs": "原子替换与文件锁 Win32 封闭实现",
    "slterm_app/src/gpui_terminal/keymap/win32.rs": "Win32 输入记录适配封闭实现",
    "slterm_app/src/panic.rs": "启动期错误弹窗 Win32 封闭实现",
}

# 业务代码里的 Windows 条件编译只允许无 Win32 调用的元数据分支。
CFG_ALLOWLIST = {
    "slterm_hook/src/lib.rs": "helper 进程的命名管道 FFI 边界，#[link] 编译期必需",
}

COLOR_RE = re.compile(r"\b(?:gpui::)?(?:rgba?|hsla?)\(\s*(?:0x|\d)")
COLOR_DEFINITION_PREFIXES = (
    "slterm_app/src/gpui_terminal/colors.rs",
    "slterm_app/src/app_shell/editor_theme.rs",
)

WRITE_RE = re.compile(r"\b(?:std::fs::)?fs::write\(|\bFile::create\(")
WRITE_ALLOWLIST = {
    "slterm_app/build/i18n.rs": ("fs::write", "构建期生成 i18n 输出"),
    "slterm_app/src/persistence/startup/recovery.rs": (
        "fs::write",
        "零字节隔离哨兵，不存在半写内容",
    ),
    "slterm_terminal/src/tty/windows/conpty.rs": (
        "fs::write",
        "临时文件写入后 rename",
    ),
}

SECRET_PATTERNS = (
    re.compile(r"\bsk-[A-Za-z0-9_-]{16,}"),
    re.compile(r"\bghp_[A-Za-z0-9]{20,}"),
    re.compile(r"\bgithub_pat_[A-Za-z0-9_]{20,}"),
    re.compile(r"\bAKIA[0-9A-Z]{16}\b"),
    re.compile(r"\bxox[baprs]-[A-Za-z0-9-]{10,}"),
    re.compile(r"\bAIza[0-9A-Za-z_-]{30,}"),
    re.compile(r"-----BEGIN (?:RSA |OPENSSH |EC |PGP )?PRIVATE KEY-----"),
)

UI_PREFIXES = ("slterm_app/src/app_shell/", "slterm_app/src/gpui_terminal/")
TEST_CFG_ATTR_RE = re.compile(r"^\s*#\[cfg\(\s*(?:(?:all|any)\(\s*)?test\b")
# 应用界面逻辑尺寸必须经 ui_scale::px；裸 px(非零数字字面量)绕过缩放。
UI_RAW_PX_RE = re.compile(r"(?<![\w:])px\(\s*-?(\d+(?:\.\d+)?)\s*\)")
BLOCK_PATTERNS = {
    "block-on": re.compile(r"\bblock_on\("),
    "thread-sleep": re.compile(r"\bthread::sleep\("),
    "command": re.compile(r"\bCommand::new\("),
    "network": re.compile(
        r"\bureq::(?:get|post|put|delete|request)\(|\breqwest::blocking\b|\bTcpStream\b"
    ),
    "sync-fs": re.compile(r"\bstd::fs::(?:read|read_dir|read_link|write|metadata)\("),
    "thread-join": re.compile(r"\.join\(\)"),
    "terminal-command-send": re.compile(r"\.send\(\s*Msg::(?!Shutdown)"),
    "platform-sync": re.compile(
        r"\b(?:system_proxy::read|read_environment_snapshot|refresh_environment|"
        r"wait_tray_available)\s*\("
    ),
}
# (路径, 模式) -> (当前允许次数, 理由)；次数只减不增。
BLOCK_ALLOWLIST: dict[tuple[str, str], tuple[int, str]] = {
    ("slterm_app/src/app_shell/app_root/explorer.rs", "sync-fs"): (
        3,
        "文件树单层扫描在后台执行体运行",
    ),
    ("slterm_app/src/app_shell/app_root/git_changes.rs", "sync-fs"): (
        1,
        "索引内容比对在后台执行体运行",
    ),
    ("slterm_app/src/app_shell/app_root/settings_backup.rs", "sync-fs"): (
        2,
        "备份读取在 executor.spawn 内运行",
    ),
    ("slterm_app/src/app_shell/app_root/settings_controls.rs", "sync-fs"): (
        1,
        "真实路径校验只允许后台执行体调用",
    ),
    ("slterm_app/src/app_shell/app_root/settings_import.rs", "sync-fs"): (
        2,
        "设置导入读取在后台执行体运行",
    ),
    ("slterm_app/src/app_shell/app_root/startup_notices.rs", "sync-fs"): (
        2,
        "启动构建期读取 4KB 确认文件，前台事件循环尚未创建",
    ),
    ("slterm_app/src/app_shell/documents.rs", "sync-fs"): (
        1,
        "文档加载只允许后台执行体调用",
    ),
    ("slterm_app/src/app_shell/file_operation_service.rs", "sync-fs"): (
        1,
        "文件计划指纹计算只允许后台调用",
    ),
    ("slterm_app/src/app_shell/paste_journal.rs", "sync-fs"): (
        2,
        "粘贴日志哈希在后台任务运行",
    ),
    ("slterm_app/src/app_shell/fs_watch.rs", "thread-join"): (
        1,
        "watcher 关闭路径等待工作线程终止",
    ),
    ("slterm_app/src/app_shell/global_close.rs", "thread-join"): (
        2,
        "全局关闭工作线程交接失败与正常回收",
    ),
    ("slterm_app/src/app_shell/workspace_writer_shutdown.rs", "thread-join"): (
        5,
        "关闭路径等待写线程与转发器收敛",
    ),
    ("slterm_app/src/app_shell/shell_events.rs", "thread-join"): (
        1,
        "hook 事件泵停止位收束，等待线程在固定轮询间隔内退出",
    ),
    ("slterm_app/src/gpui_terminal/session.rs", "thread-join"): (
        1,
        "PTY 会话回收只允许后台关闭协调器调用",
    ),
    ("slterm_app/src/gpui_terminal/event_mailbox.rs", "block-on"): (
        1,
        "有界事件邮箱投递，等待消费者腾出容量",
    ),
}


def tracked_files() -> list[str]:
    result = subprocess.run(
        ["git", "ls-files", "-z"], cwd=ROOT, capture_output=True, check=True
    )
    return [item for item in result.stdout.decode("utf-8").split("\0") if item]


def is_test_path(relative: str) -> bool:
    return any(marker in relative for marker in TEST_PATH_MARKERS)


def production_text(relative: str) -> str:
    text = (ROOT / relative).read_text(encoding="utf-8", errors="ignore")
    lines = text.splitlines()
    for index, line in enumerate(lines):
        if not TEST_CFG_RE.match(line):
            continue
        lookahead = lines[index : index + 4]
        if any(re.match(r"^\s*(?:pub\([^)]*\)\s*)?mod\s+", item) for item in lookahead):
            return "\n".join(lines[:index])
    return text


def cfg_windows_blocks(lines: list[str], start: int) -> str:
    depth = 0
    started = False
    collected: list[str] = []
    for line in lines[start : start + 200]:
        collected.append(line)
        depth += line.count("{") - line.count("}")
        if "{" in line:
            started = True
        if started and depth <= 0:
            break
        if not started and len(collected) > 8:
            break
    return "\n".join(collected)


def check_cfg_branches(files: list[str]) -> list[tuple[str, int, str, str]]:
    findings: list[tuple[str, int, str, str]] = []
    for relative in files:
        if (
            is_test_path(relative)
            or relative.startswith(PLATFORM_PREFIXES)
            or relative in PLATFORM_FILES
            or relative in CFG_ALLOWLIST
        ):
            continue
        text = production_text(relative)
        lines = text.splitlines()
        for line_no, line in enumerate(lines, 1):
            if not CFG_WINDOWS_RE.search(line):
                continue
            block = cfg_windows_blocks(lines, line_no - 1)
            if WIN32_RE.search(block):
                findings.append(
                    (relative, line_no, "cfg-win32", "业务模块的 cfg(windows) 含 Win32 调用")
                )
    return findings


def check_win32_boundary(files: list[str]) -> list[tuple[str, int, str, str]]:
    findings: list[tuple[str, int, str, str]] = []
    for relative in files:
        if (
            is_test_path(relative)
            or relative.startswith(PLATFORM_PREFIXES)
            or relative in PLATFORM_FILES
            or relative in CFG_ALLOWLIST
        ):
            continue
        text = production_text(relative)
        for line_no, line in enumerate(text.splitlines(), 1):
            if WIN32_RE.search(line):
                findings.append(
                    (
                        relative,
                        line_no,
                        "win32-boundary",
                        "平台封装模块外出现 Win32 调用",
                    )
                )
    return findings


def check_colors(files: list[str]) -> list[tuple[str, int, str, str]]:
    findings: list[tuple[str, int, str, str]] = []
    for relative in files:
        if not relative.startswith("slterm_app/src/") or is_test_path(relative):
            continue
        if relative.startswith(COLOR_DEFINITION_PREFIXES):
            continue
        text = production_text(relative)
        for line_no, line in enumerate(text.splitlines(), 1):
            if COLOR_RE.search(line):
                findings.append((relative, line_no, "hardcoded-color", line.strip()))
    return findings


def production_lines_without_tests(text: str) -> list[tuple[int, str]]:
    """返回剔除 cfg(test) 项后的原始行号行；不截断测试项之后的业务代码。"""
    lines = text.splitlines()
    result: list[tuple[int, str]] = []
    index = 0
    while index < len(lines):
        line = lines[index]
        if not TEST_CFG_ATTR_RE.match(line):
            result.append((index + 1, line))
            index += 1
            continue
        index += 1
        while index < len(lines) and lines[index].lstrip().startswith("#["):
            index += 1
        depth = 0
        seen_brace = False
        while index < len(lines):
            current = lines[index]
            depth += current.count("{") - current.count("}")
            if "{" in current:
                seen_brace = True
            index += 1
            if seen_brace:
                if depth <= 0:
                    break
            elif ";" in current:
                break
    return result


def check_ui_scale_px(files: list[str]) -> list[tuple[str, int, str, str]]:
    findings: list[tuple[str, int, str, str]] = []
    for relative in files:
        if not relative.startswith(UI_PREFIXES) or is_test_path(relative):
            continue
        text = (ROOT / relative).read_text(encoding="utf-8", errors="ignore")
        for line_no, line in production_lines_without_tests(text):
            for match in UI_RAW_PX_RE.finditer(line):
                if float(match.group(1)) == 0.0:
                    continue
                findings.append((relative, line_no, "unscaled-ui-px", line.strip()))
                break
    return findings


def check_writes(files: list[str]) -> list[tuple[str, int, str, str]]:
    findings: list[tuple[str, int, str, str]] = []
    for relative in files:
        if is_test_path(relative):
            continue
        text = production_text(relative)
        for line_no, line in enumerate(text.splitlines(), 1):
            match = WRITE_RE.search(line)
            if not match:
                continue
            allowed = WRITE_ALLOWLIST.get(relative)
            if allowed and allowed[0] in match.group(0):
                continue
            findings.append((relative, line_no, "direct-write", line.strip()))
    return findings


def check_secrets(files: list[str]) -> list[tuple[str, int, str, str]]:
    findings: list[tuple[str, int, str, str]] = []
    for relative in files:
        path = ROOT / relative
        try:
            if path.stat().st_size > 1_000_000:
                continue
            text = path.read_text(encoding="utf-8", errors="ignore")
        except OSError:
            continue
        for line_no, line in enumerate(text.splitlines(), 1):
            for pattern in SECRET_PATTERNS:
                for match in pattern.finditer(line):
                    value = match.group(0)
                    if value.startswith("sk-test"):
                        continue
                    findings.append((relative, line_no, "secret-shape", value[:12] + "…"))
    return findings


def check_blocking(files: list[str]) -> list[tuple[str, int, str, str]]:
    sites: dict[tuple[str, str], list[int]] = {}
    for relative in files:
        if not relative.startswith(UI_PREFIXES) or is_test_path(relative):
            continue
        text = production_text(relative)
        for name, pattern in BLOCK_PATTERNS.items():
            for match in pattern.finditer(text):
                line_no = text.count("\n", 0, match.start()) + 1
                sites.setdefault((relative, name), []).append(line_no)
    findings: list[tuple[str, int, str, str]] = []
    for key, lines in sites.items():
        allowed = BLOCK_ALLOWLIST.get(key, (0, ""))[0]
        for line_no in lines[allowed:]:
            findings.append((key[0], line_no, "foreground-block", key[1]))
    for key, (allowed, _reason) in BLOCK_ALLOWLIST.items():
        actual = len(sites.get(key, []))
        if actual < allowed:
            findings.append((key[0], 1, "allowlist-stale", f"{key[1]} {actual}<{allowed}"))
    return findings


def check_write_allowlist(files: list[str]) -> list[tuple[str, int, str, str]]:
    findings: list[tuple[str, int, str, str]] = []
    for relative, (token, _reason) in WRITE_ALLOWLIST.items():
        if relative not in files or token not in production_text(relative):
            findings.append(
                ("scripts/check_code_policy.py", 1, "allowlist-stale", f"{relative}:{token}")
            )
    for relative in CFG_ALLOWLIST:
        if relative not in files:
            findings.append(
                ("scripts/check_code_policy.py", 1, "allowlist-stale", relative)
            )
            continue
        text = (ROOT / relative).read_text(encoding="utf-8", errors="ignore")
        if not CFG_WINDOWS_RE.search(text):
            findings.append(
                ("scripts/check_code_policy.py", 1, "allowlist-stale", relative)
            )
    return findings


def check_platform_allowlist(files: list[str]) -> list[tuple[str, int, str, str]]:
    findings: list[tuple[str, int, str, str]] = []
    for relative in PLATFORM_FILES:
        if relative not in files:
            findings.append(
                ("scripts/check_code_policy.py", 1, "allowlist-stale", relative)
            )
            continue
        if not WIN32_RE.search(production_text(relative)):
            findings.append(
                (
                    "scripts/check_code_policy.py",
                    1,
                    "allowlist-stale",
                    f"{relative}:no-win32",
                )
            )
    return findings


def collect(files: list[str] | None = None) -> list[tuple[str, int, str, str]]:
    entries = files if files is not None else tracked_files()
    rust_files = [relative for relative in entries if relative.endswith(".rs")]
    findings: list[tuple[str, int, str, str]] = []
    findings.extend(check_cfg_branches(rust_files))
    findings.extend(check_win32_boundary(rust_files))
    findings.extend(check_colors(rust_files))
    findings.extend(check_ui_scale_px(rust_files))
    findings.extend(check_writes(rust_files))
    findings.extend(check_secrets(entries))
    findings.extend(check_blocking(rust_files))
    findings.extend(check_write_allowlist(rust_files))
    findings.extend(check_platform_allowlist(rust_files))
    return findings


def report(findings: list[tuple[str, int, str, str]]) -> None:
    for relative, line_no, rule, detail in findings:
        print(f"ERROR: {relative}:{line_no}:{rule}: {detail}")
    print(f"Code policy: {len(findings)} finding(s)")


def main() -> int:
    parser = argparse.ArgumentParser(description="Code red-line static gate")
    parser.add_argument("mode", nargs="?", default="full", choices=("full", "report"))
    options = parser.parse_args()
    try:
        findings = collect()
    except (OSError, subprocess.CalledProcessError) as error:
        print(f"Code policy check could not complete: {error}", file=sys.stderr)
        return 2
    report(findings)
    if options.mode == "report":
        return 0
    return int(bool(findings))


if __name__ == "__main__":
    raise SystemExit(main())
