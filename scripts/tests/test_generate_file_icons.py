import json
import sys
from pathlib import Path
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from scripts import generate_file_icons


class GenerateFileIconsTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.root = Path(self.temporary.name)
        self.source = self.root / "vscode-icons"
        self.assets = self.root / "assets"
        self.index = self.root / "file-icons-index.json"
        icons = self.source / "icons"
        icons.mkdir(parents=True)
        (self.source / "src" / "iconsManifest").mkdir(parents=True)
        (self.source / "package.json").write_text(
            '{"name": "vscode-icons", "version": "13.0.0"}', encoding="utf-8"
        )
        for name in [
            "default_file.svg",
            "default_folder.svg",
            "default_folder_opened.svg",
            "file_type_rust.svg",
            "file_type_light_rust.svg",
            "file_type_markdown.svg",
            "file_type_toml.svg",
            "file_type_glob.svg",
            "file_type_exact.svg",
            "file_type_disabled.svg",
            "folder_type_src.svg",
            "folder_type_src_opened.svg",
            "folder_type_alpine.svg",
            "folder_type_alpine_opened.svg",
            "folder_type_light_alpine.svg",
            "folder_type_light_alpine_opened.svg",
            "folder_type_disabled.svg",
            "folder_type_disabled_opened.svg",
        ]:
            (icons / name).write_text(f"<svg>{name}</svg>", encoding="utf-8")
        (self.source / "src" / "iconsManifest" / "languages.ts").write_text(
            "export const languages = {\n"
            "  rust: { ids: 'rust', knownExtensions: ['rs'] },\n"
            "  markdown: { ids: 'markdown', knownExtensions: ['md'], knownFilenames: ['.markdownrc'] },\n"
            "} satisfies Record<string, Language>;\n",
            encoding="utf-8",
        )
        (self.source / "src" / "iconsManifest" / "supportedExtensions.ts").write_text(
            "export const extensions: FileCollection = {\n"
            "  default: { file: { icon: 'file' } },\n"
            "  supported: [\n"
            "    { icon: 'rust', languages: [languages.rust], light: true },\n"
            "    { icon: 'markdown', languages: [languages.markdown] },\n"
            "    { icon: 'toml', extensions: ['.toml'] },\n"
            "    { icon: 'glob', filenamesGlob: ['vite.config'], extensionsGlob: ['ts'], filename: true },\n"
            "    { icon: 'exact', extensions: ['.gitignore'], filename: true },\n"
            "    { icon: 'disabled', extensions: ['bad'], disabled: true },\n"
            "  ],\n"
            "};\n",
            encoding="utf-8",
        )
        (self.source / "src" / "iconsManifest" / "supportedFolders.ts").write_text(
            "export const extensions: FolderCollection = {\n"
            "  default: { folder: { icon: 'folder' }, root_folder: { icon: 'root_folder' } },\n"
            "  supported: [\n"
            "    { icon: 'src', extensions: ['src', 'SRC'] },\n"
            "    { icon: 'alpine', extensions: ['alpine'], light: true },\n"
            "    { icon: 'disabled', extensions: ['bad'], disabled: true },\n"
            "  ],\n"
            "};\n",
            encoding="utf-8",
        )

    def tearDown(self):
        self.temporary.cleanup()

    def test_generate_writes_selected_assets_and_sorted_maps(self):
        generate_file_icons.generate(self.source, self.assets, self.index)
        copied = sorted(path.name for path in self.assets.glob("*.svg"))
        self.assertEqual(
            copied,
            [
                "default_file.svg",
                "default_folder.svg",
                "default_folder_opened.svg",
                "file_type_exact.svg",
                "file_type_glob.svg",
                "file_type_markdown.svg",
                "file_type_rust.svg",
                "file_type_toml.svg",
                "folder_type_alpine.svg",
                "folder_type_alpine_opened.svg",
                "folder_type_src.svg",
                "folder_type_src_opened.svg",
            ],
        )

    def test_generate_merges_language_rules_and_skips_disabled(self):
        generate_file_icons.generate(self.source, self.assets, self.index)
        data = json.loads(self.index.read_text(encoding="utf-8"))
        files = dict(data["files"])
        extensions = dict(data["extensions"])
        folders = {key: (closed, opened) for key, closed, opened in data["folders"]}
        self.assertEqual(files[".gitignore"], "icons/file-icons/file_type_exact.svg")
        self.assertEqual(files[".markdownrc"], "icons/file-icons/file_type_markdown.svg")
        self.assertEqual(extensions["rs"], "icons/file-icons/file_type_rust.svg")
        self.assertEqual(
            files["vite.config.ts"], "icons/file-icons/file_type_glob.svg"
        )
        self.assertEqual(
            folders["src"],
            (
                "icons/file-icons/folder_type_src.svg",
                "icons/file-icons/folder_type_src_opened.svg",
            ),
        )
        text = self.index.read_text(encoding="utf-8")
        self.assertNotIn("file_type_disabled", text)
        self.assertNotIn("file_type_light", text)
        self.assertNotIn("folder_type_light", text)
        self.assertNotIn("folder_type_disabled", text)
        self.assertEqual(data["upstream"]["version"], "13.0.0")


if __name__ == "__main__":
    unittest.main()
