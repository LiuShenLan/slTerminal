"""应用图标生成器的像素级可复现校验。"""

from __future__ import annotations

import importlib.util
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory

from PIL import Image

ROOT = Path(__file__).resolve().parents[2]
MODULE_PATH = ROOT / "scripts" / "generate-app-icon.py"


def load_generator():
    spec = importlib.util.spec_from_file_location("generate_app_icon", MODULE_PATH)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class AppIconTests(unittest.TestCase):
    def setUp(self) -> None:
        self.generator = load_generator()

    def test_check_rejects_icon_frames_that_differ_from_master_resize(self) -> None:
        with TemporaryDirectory() as directory:
            root = Path(directory)
            master = root / "master.png"
            icon = root / "app-icon.ico"
            Image.new("RGBA", (256, 256), (10, 20, 30, 255)).save(master)
            self.generator.generate_icon(master, icon)
            self.assertEqual(self.generator.check_icon(icon, master), [])

            Image.new("RGBA", (256, 256), (200, 10, 10, 255)).save(master)
            errors = self.generator.check_icon(icon, master)
            self.assertTrue(
                any("pixels differ" in error for error in errors),
                f"母版变化后必须报像素不一致: {errors}",
            )

    def test_check_keeps_size_and_png_contract(self) -> None:
        with TemporaryDirectory() as directory:
            root = Path(directory)
            master = root / "master.png"
            icon = root / "app-icon.ico"
            Image.new("RGBA", (256, 256), (1, 2, 3, 255)).save(master)
            self.generator.generate_icon(master, icon)
            self.assertEqual(
                [entry[0] for entry in self.generator.ico_entries(icon.read_bytes())],
                list(self.generator.SIZES),
            )


if __name__ == "__main__":
    unittest.main()
