#!/usr/bin/env python3
"""本地静态门禁聚合入口：按固定顺序运行全部 Python 检查。

CI 仍分步执行以保留失败归因；本脚本只服务提交前快速自检。
"""

from __future__ import annotations

import subprocess
import sys
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]

# 新增 check_*.py 必须登记到这里；自测会核对覆盖。
GATES: tuple[tuple[str, str, tuple[str, ...]], ...] = (
    ("架构门禁", "scripts/check_architecture.py", ()),
    ("文档策略门禁", "scripts/check_doc_policy.py", ("full",)),
    ("文档一致性门禁", "scripts/check_doc_consistency.py", ("full",)),
    ("测试登记门禁", "scripts/check_test_registry.py", ("full",)),
    ("代码红线门禁", "scripts/check_code_policy.py", ("full",)),
    ("许可核验", "scripts/check_licenses.py", ()),
    ("随包运行时核验", "scripts/check_bundled_runtime.py", ()),
    ("禁名门禁", "scripts/check_brand_regress.py", ("full",)),
)


def run_gate(name: str, script: str, args: tuple[str, ...]) -> int:
    print(f"==> {name}: {script} {' '.join(args)}".rstrip())
    result = subprocess.run([sys.executable, script, *args], cwd=ROOT)
    return result.returncode


def main() -> int:
    failures: list[str] = []
    for name, script, args in GATES:
        if run_gate(name, script, args) != 0:
            failures.append(name)
    passed = len(GATES) - len(failures)
    print(f"Static gates: {passed} passed, {len(failures)} failed")
    for name in failures:
        print(f"FAILED: {name}")
    return int(bool(failures))


if __name__ == "__main__":
    raise SystemExit(main())
