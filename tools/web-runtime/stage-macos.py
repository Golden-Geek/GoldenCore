"""Stage a macOS browser executable with its CEF framework and sandbox helpers."""

import argparse
import plistlib
import shutil
import struct
import tempfile
import tomllib
from pathlib import Path


APP = "Golden Web Runtime"
IDENTIFIER = "org.golden-video.web-runtime"
FRAMEWORK = "Chromium Embedded Framework"
HELPERS = {
    "": "",
    " (Alerts)": ".alerts",
    " (GPU)": ".gpu",
    " (Plugin)": ".plugin",
    " (Renderer)": ".renderer",
}
CPU_TYPES = {0x01000007: "x86_64", 0x0100000C: "arm64"}
VERSION = tomllib.loads(Path(__file__).with_name("Cargo.toml").read_text("utf-8"))["package"]["version"]


def architecture(executable):
    with executable.open("rb") as binary:
        header = binary.read(8)
    if len(header) != 8:
        raise ValueError(f"Missing Mach-O header in {executable}")
    magic, cpu = struct.unpack("<II", header)
    if magic != 0xFEEDFACF or cpu not in CPU_TYPES:
        raise ValueError(f"Expected a thin x86_64 or arm64 macOS binary in {executable}")
    return CPU_TYPES[cpu]


def write_app(parent, name, identifier, executable):
    contents = parent / f"{name}.app" / "Contents"
    binaries = contents / "MacOS"
    binaries.mkdir(parents=True)
    program = binaries / name
    shutil.copyfile(executable, program)
    program.chmod(0o755)
    with (contents / "Info.plist").open("wb") as info:
        plistlib.dump({
            "CFBundleDevelopmentRegion": "en",
            "CFBundleDisplayName": name,
            "CFBundleExecutable": name,
            "CFBundleIdentifier": identifier,
            "CFBundleInfoDictionaryVersion": "6.0",
            "CFBundleName": name,
            "CFBundlePackageType": "APPL",
            "CFBundleShortVersionString": VERSION,
            "CFBundleVersion": VERSION,
            "LSMinimumSystemVersion": "13.0",
            "LSUIElement": True,
            "NSSupportsAutomaticGraphicsSwitching": True,
        }, info)
    return contents, program


def stage(cef, executable, destination):
    framework = cef / f"{FRAMEWORK}.framework"
    if not framework.is_dir():
        framework = cef / "Release" / f"{FRAMEWORK}.framework"
    license_file = cef / "LICENSE.txt"
    arch = architecture(executable)
    for binary in [framework / FRAMEWORK, framework / "Libraries/libcef_sandbox.dylib"]:
        if architecture(binary) != arch:
            raise ValueError(f"CEF architecture differs from the {arch} browser helper: {binary}")
    if not (framework / "Resources/icudtl.dat").is_file():
        raise ValueError(f"Missing CEF ICU data in {framework}")
    if not license_file.is_file():
        raise ValueError(f"Missing CEF license in {cef}")
    if destination.exists() or destination.is_symlink():
        raise FileExistsError(f"Staging destination already exists: {destination}")

    with tempfile.TemporaryDirectory(prefix=".stage-cef-", dir=destination.parent) as temp:
        bundle_root = Path(temp) / "runtime"
        contents, program = write_app(bundle_root, APP, IDENTIFIER, executable)
        frameworks = contents / "Frameworks"
        shutil.copytree(framework, frameworks / framework.name, symlinks=True)
        for suffix, identifier_suffix in HELPERS.items():
            write_app(frameworks, f"{APP} Helper{suffix}", f"{IDENTIFIER}.helper{identifier_suffix}", executable)
        shutil.copyfile(license_file, bundle_root / "CEF-LICENSE.txt")
        shutil.copyfile(Path(__file__).with_name("CHROMIUM-KEYCODE-LICENSE"), bundle_root / "CHROMIUM-KEYCODE-LICENSE")
        credits = cef / "CREDITS.html"
        if credits.is_file():
            shutil.copyfile(credits, bundle_root / "CEF-CREDITS.html")
        relative = program.relative_to(bundle_root)
        bundle_root.rename(destination)
    return destination / relative


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cef", type=Path, help="resolved CEF SDK directory")
    parser.add_argument("helper", type=Path, help="built golden-web-helper executable")
    parser.add_argument("destination", type=Path, help="new staging directory")
    args = parser.parse_args()
    try:
        executable = stage(args.cef.resolve(strict=True), args.helper.resolve(strict=True), args.destination.absolute())
    except (ValueError, OSError) as error:
        parser.exit(1, f"{error}\n")
    print(executable)


if __name__ == "__main__":
    main()
