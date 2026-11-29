"""Pack a staged browser helper as a gzip-compressed ustar archive and emit its pin."""

import argparse
import gzip
import hashlib
import json
import tarfile
from pathlib import Path, PurePosixPath
from urllib.parse import urlsplit


def archive_metadata(info):
    if not (info.isdir() or info.isfile() or info.issym()):
        raise ValueError(f"Unsupported runtime archive member: {info.name}")
    info.uid = info.gid = info.mtime = 0
    info.uname = info.gname = ""
    return info


def verify_link(member, source, target_platform):
    relative = member.relative_to(source)
    depth = len(relative.parts) - 1
    target = member.readlink()
    if not target.parts or target.anchor or "windows" in target_platform:
        raise ValueError(f"Unsupported runtime archive link: {relative}")
    for part in target.parts:
        depth += -1 if part == ".." else 1
        if depth < 0:
            raise ValueError(f"Runtime archive link escapes the staging directory: {relative}")
    if not member.resolve(strict=True).is_relative_to(source):
        raise ValueError(f"Runtime archive link escapes the staging directory: {relative}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--directory", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--executable", required=True, type=PurePosixPath)
    parser.add_argument("--protocol", required=True, type=int)
    parser.add_argument("--target", required=True)
    parser.add_argument("--url", required=True)
    args = parser.parse_args()

    source = args.directory.resolve(strict=True)
    output = args.output.resolve()
    executable = source.joinpath(*args.executable.parts)
    if (
        args.executable.is_absolute()
        or ".." in args.executable.parts
        or executable.is_symlink()
        or not executable.resolve().is_relative_to(source)
        or not executable.is_file()
    ):
        parser.error("The launch executable must be a file inside the staging directory.")
    if output.is_relative_to(source) or not output.name.endswith(".tar.gz"):
        parser.error("Choose a new .tar.gz archive outside the staging directory.")
    url = urlsplit(args.url)
    if url.scheme != "https" or not url.hostname or url.username is not None:
        parser.error("The runtime archive needs an HTTPS distribution URL.")

    with output.open("xb") as file:
        try:
            with gzip.GzipFile(filename="", fileobj=file, mode="wb", mtime=0) as compressed:
                with tarfile.open(fileobj=compressed, mode="w|", format=tarfile.USTAR_FORMAT) as archive:
                    for member in sorted(source.rglob("*")):
                        if member.is_symlink():
                            verify_link(member, source, args.target)
                        archive.add(member, arcname=member.relative_to(source).as_posix(),
                                    recursive=False, filter=archive_metadata)
        except (ValueError, OSError, RuntimeError, tarfile.TarError):
            file.close()
            output.unlink()
            raise

    with output.open("rb") as file:
        digest = hashlib.file_digest(file, "sha256").hexdigest()
    package = {
        "protocol": args.protocol,
        "bytes": output.stat().st_size,
        "sha256": digest,
        "executable": args.executable.as_posix(),
    }
    print(json.dumps({args.target: {"url": args.url, "package": package}}, indent=2))


if __name__ == "__main__":
    main()
