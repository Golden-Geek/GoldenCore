import hashlib
import json
import os
import plistlib
import struct
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path


TOOLS = Path(__file__).resolve().parents[2]
APP = "Golden Web Runtime"
FRAMEWORK = "Chromium Embedded Framework"
ARM64 = 0x0100000C
INTEL = 0x01000007


@unittest.skipUnless(os.name == "posix", "requires POSIX symbolic links")
class PackageTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.sdk = self.root / "sdk"
        self.framework = self.sdk / "Release" / f"{FRAMEWORK}.framework"
        version = self.framework / "Versions/A"
        (version / "Libraries").mkdir(parents=True)
        (version / "Resources").mkdir()
        (version / "Resources/icudtl.dat").touch()
        self.write_binary(version / FRAMEWORK, ARM64)
        self.write_binary(version / "Libraries/libcef_sandbox.dylib", ARM64)
        (self.framework / "Versions/Current").symlink_to("A")
        for member in [FRAMEWORK, "Libraries", "Resources"]:
            (self.framework / member).symlink_to(f"Versions/Current/{member}")
        (self.sdk / "LICENSE.txt").write_text("test license", encoding="utf-8")
        self.helper = self.root / "golden-web-helper"
        self.write_binary(self.helper, ARM64)
        self.stage = self.root / "staged"
        self.archive = self.root / "macos.tar.gz"

    def write_binary(self, path, arch):
        path.write_bytes(struct.pack("<II", 0xFEEDFACF, arch))

    def stage_app(self):
        return subprocess.run(
            [sys.executable, TOOLS / "stage-macos.py", self.sdk, self.helper, self.stage],
            capture_output=True, text=True, check=False,
        )

    def pack(self, executable):
        return subprocess.run(
            [
                sys.executable, TOOLS / "pack.py", "--directory", self.stage,
                "--output", self.archive, "--executable", executable.relative_to(self.stage),
                "--protocol", "3", "--target", "aarch64-apple-darwin",
                "--url", "https://example.com/macos.tar.gz",
            ],
            capture_output=True, text=True, check=False,
        )

    def test_framework_and_all_helpers_survive_packing(self):
        result = self.stage_app()
        self.assertEqual(result.returncode, 0, result.stderr)
        executable = Path(result.stdout.strip())
        self.assertEqual(executable, self.stage / f"{APP}.app" / "Contents/MacOS" / APP)
        self.assertTrue(os.access(executable, os.X_OK))
        contents = executable.parents[1]
        frameworks = contents / "Frameworks"
        package = self.pack(executable)
        self.assertEqual(package.returncode, 0, package.stderr)
        entry = json.loads(package.stdout)["aarch64-apple-darwin"]["package"]
        self.assertEqual(entry["executable"], executable.relative_to(self.stage).as_posix())
        self.assertEqual(entry["sha256"], hashlib.sha256(self.archive.read_bytes()).hexdigest())

        with tarfile.open(self.archive, "r:gz") as packed:
            framework = frameworks / self.framework.name
            alias = packed.getmember(str((framework / "Versions/Current").relative_to(self.stage)))
            self.assertTrue(alias.issym())
            self.assertEqual(alias.linkname, "A")
            self.assertTrue(packed.getmember(str((framework / "Libraries").relative_to(self.stage))).issym())
            identifiers = set()
            for name in ["", " (Alerts)", " (GPU)", " (Plugin)", " (Renderer)"]:
                helper_name = f"{APP} Helper{name}"
                helper = frameworks / f"{helper_name}.app/Contents"
                plist = packed.extractfile(str((helper / "Info.plist").relative_to(self.stage)))
                with plist:
                    config = plistlib.load(plist)
                self.assertEqual(config["CFBundleExecutable"], helper_name)
                self.assertTrue(config["LSUIElement"])
                identifiers.add(config["CFBundleIdentifier"])
                binary = packed.getmember(str((helper / "MacOS" / helper_name).relative_to(self.stage)))
                self.assertTrue(binary.isfile())
            self.assertEqual(len(identifiers), 5)

    def test_failed_staging_and_pack_leave_no_partial_output(self):
        self.write_binary(self.helper, INTEL)
        result = self.stage_app()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("architecture differs", result.stderr)
        self.assertFalse(self.stage.exists())
        self.write_binary(self.helper, ARM64)
        result = self.stage_app()
        self.assertEqual(result.returncode, 0, result.stderr)
        (self.stage / "escape").symlink_to("../sdk")
        result = self.pack(Path(result.stdout.strip()))
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("escapes", result.stderr)
        self.assertFalse(self.archive.exists())


if __name__ == "__main__":
    unittest.main()
