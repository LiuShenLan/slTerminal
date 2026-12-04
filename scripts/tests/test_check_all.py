import contextlib
import io
import sys
import unittest
from pathlib import Path
from unittest.mock import patch


ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))

from scripts import check_all


class GateTests(unittest.TestCase):
    def run_main(self, codes):
        gates = tuple(
            (f"gate{index}", f"scripts/gate{index}.py", ())
            for index in range(len(codes))
        )
        with patch.object(check_all, "GATES", gates):
            with patch.object(check_all, "run_gate", side_effect=codes):
                output = io.StringIO()
                with contextlib.redirect_stdout(output):
                    code = check_all.main()
        return code, output.getvalue()

    def test_all_passing_returns_zero(self):
        code, output = self.run_main([0, 0])
        self.assertEqual(code, 0)
        self.assertIn("2 passed, 0 failed", output)

    def test_failure_returns_one_and_names_gate(self):
        code, output = self.run_main([0, 1])
        self.assertEqual(code, 1)
        self.assertIn("1 passed, 1 failed", output)
        self.assertIn("FAILED: gate1", output)

    def test_every_check_script_is_aggregated(self):
        scripts = {
            path.name
            for path in (ROOT / "scripts").glob("check_*.py")
            if path.name != "check_all.py"
        }
        aggregated = {Path(script).name for _, script, _ in check_all.GATES}
        self.assertEqual(scripts, aggregated)


if __name__ == "__main__":
    unittest.main()
