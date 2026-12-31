#!/usr/bin/env python3
"""Build release artifacts for SysEnv Editor using only the Python stdlib.

This is a packaging/build script, the only place Python is used in this
project. It builds a Debian binary package (.deb), a relocatable release
tarball, and SHA256SUMS. It can run ``cargo build --release`` first or package
existing binaries (``--no-build``).

Examples:
    scripts/package.py
    scripts/package.py --no-build --binary-dir target/release --out-dir dist
    scripts/package.py --self-test
"""

from __future__ import annotations

import argparse
import gzip
import hashlib
import io
import os
import platform
import re
import subprocess
import sys
import tarfile
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Iterable, Sequence

PACKAGE = "sysenv-editor"
APP_ID = "io.github.codyedwin.SysEnvEditor"
REPO_URL = "https://github.com/CodyEdwin/sys-env-editor"
MAINTAINER = "Cody Edwin <CodyEdwin@users.noreply.github.com>"
REPO_ROOT = Path(__file__).resolve().parent.parent

DESKTOP_NAME = f"{APP_ID}.desktop"
METAINFO_NAME = f"{APP_ID}.metainfo.xml"
ICON_NAME = f"{APP_ID}.svg"
DOC_FILES = ("README.md", "CHANGELOG.md", "SECURITY.md")

POSTINST = """#!/bin/sh
set -e

if [ "$1" = "configure" ]; then
    if command -v gtk-update-icon-cache >/dev/null 2>&1; then
        gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
    fi
    if command -v update-desktop-database >/dev/null 2>&1; then
        update-desktop-database -q /usr/share/applications || true
    fi
fi

exit 0
"""

POSTRM = """#!/bin/sh
set -e

if [ "$1" = "remove" ] || [ "$1" = "purge" ]; then
    if command -v gtk-update-icon-cache >/dev/null 2>&1; then
        gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
    fi
    if command -v update-desktop-database >/dev/null 2>&1; then
        update-desktop-database -q /usr/share/applications || true
    fi
fi

exit 0
"""


@dataclass(frozen=True)
class PayloadFile:
    """A file destined for a package or archive."""

    path: str
    mode: int
    data: bytes

    @property
    def size(self) -> int:
        return len(self.data)


class PackagingError(RuntimeError):
    """Raised for invalid inputs or a failed packaging step."""


# ---------------------------------------------------------------------------
# Small utilities


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def md5_bytes(data: bytes) -> str:
    return hashlib.md5(data, usedforsecurity=False).hexdigest()


def read_bytes(path: Path, label: str) -> bytes:
    try:
        return path.read_bytes()
    except OSError as error:
        raise PackagingError(f"cannot read {label} at {path}: {error}") from error


def epoch_from_environment() -> int:
    raw = os.environ.get("SOURCE_DATE_EPOCH")
    if raw:
        try:
            return int(raw)
        except ValueError as error:
            raise PackagingError("SOURCE_DATE_EPOCH must be an integer") from error
    return int(time.time())


def normalize_mode(mode: int) -> int:
    return 0o755 if mode & 0o111 else 0o644


def version_from_cargo(repo_root: Path) -> str:
    cargo_toml = read_bytes(repo_root / "Cargo.toml", "Cargo.toml").decode("utf-8")
    match = re.search(
        r"(?ms)^\[workspace\.package\]\s*(.*?)(?=^\[|\Z)", cargo_toml
    )
    if not match:
        raise PackagingError("Cargo.toml has no [workspace.package] section")
    version = re.search(r'^version\s*=\s*"([^"]+)"', match.group(1), re.MULTILINE)
    if not version:
        raise PackagingError("Cargo.toml [workspace.package] has no version")
    return version.group(1)


def resolve_version(repo_root: Path) -> str:
    """Reads the workspace version and verifies docs/AppStream agree with it."""
    version = version_from_cargo(repo_root)
    if not re.fullmatch(r"\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?", version):
        raise PackagingError(f"unsupported version format: {version!r}")

    metainfo_path = repo_root / "data" / METAINFO_NAME
    metainfo = read_bytes(metainfo_path, "AppStream metainfo").decode("utf-8")
    if f'<release version="{version}"' not in metainfo:
        raise PackagingError(
            f"{metainfo_path} has no <release version=\"{version}\"> entry"
        )

    changelog_path = repo_root / "CHANGELOG.md"
    changelog = read_bytes(changelog_path, "CHANGELOG.md").decode("utf-8")
    if not re.search(rf"^## \[{re.escape(version)}\]", changelog, re.MULTILINE):
        raise PackagingError(f"{changelog_path} has no '## [{version}]' section")
    return version


def debian_architecture(machine: str) -> str:
    mapping = {
        "x86_64": "amd64",
        "amd64": "amd64",
        "aarch64": "arm64",
        "arm64": "arm64",
        "armv7l": "armhf",
    }
    return mapping.get(machine, machine)


# ---------------------------------------------------------------------------
# Archive writers


def _tar_info(name: str, size: int, mode: int, mtime: int, directory: bool = False) -> tarfile.TarInfo:
    info = tarfile.TarInfo(name)
    info.size = 0 if directory else size
    info.mode = 0o755 if directory else normalize_mode(mode)
    info.mtime = mtime
    info.uid = 0
    info.gid = 0
    info.uname = "root"
    info.gname = "root"
    info.type = tarfile.DIRTYPE if directory else tarfile.REGTYPE
    return info


def make_tar_gz(
    entries: Sequence[PayloadFile],
    mtime: int,
    top_level: str = ".",
) -> bytes:
    """Creates a deterministic gzip-compressed tar archive.

    Parent directories are emitted explicitly with mode 0755 so extraction
    creates a sensible tree even for tools that do not synthesize parents.
    """
    raw = io.BytesIO()
    with gzip.GzipFile(
        filename="", mode="wb", fileobj=raw, mtime=mtime, compresslevel=9
    ) as gz:
        with tarfile.open(fileobj=gz, mode="w", format=tarfile.GNU_FORMAT) as archive:
            directories: list[str] = []
            for entry in entries:
                parts = entry.path.split("/")[:-1]
                for index in range(1, len(parts) + 1):
                    directory = "/".join(parts[:index])
                    if directory not in directories:
                        directories.append(directory)
            prefix = "" if top_level == "." else top_level.rstrip("/") + "/"
            if top_level != ".":
                info = _tar_info(prefix.rstrip("/"), 0, 0o755, mtime, directory=True)
                archive.addfile(info)
            for directory in sorted(directories):
                info = _tar_info(f"{prefix}{directory}", 0, 0o755, mtime, directory=True)
                archive.addfile(info)
            for entry in sorted(entries, key=lambda item: item.path):
                name = f"{prefix}{entry.path.lstrip('/')}"
                info = _tar_info(name, entry.size, entry.mode, mtime)
                archive.addfile(info, io.BytesIO(entry.data))
    return raw.getvalue()


def _ar_member(name: str, data: bytes, mtime: int) -> bytes:
    if len(name) > 16:
        raise PackagingError(f"ar member name too long: {name!r}")
    if name.endswith("/"):
        raise PackagingError("ar member names must not include a trailing slash")
    header = (
        f"{name:<16}"
        f"{mtime:<12}"
        f"{0:<6}"
        f"{0:<6}"
        f"{0o100644:<8o}"
        f"{len(data):<10}"
        "`\n"
    ).encode("ascii")
    if len(header) != 60:
        raise PackagingError(f"internal error: ar header is {len(header)} bytes")
    payload = data
    if len(payload) % 2 == 1:
        payload += b"\n"
    return header + payload


def make_ar(members: Sequence[tuple[str, bytes]], mtime: int) -> bytes:
    """Writes a SysV/GNU-style ar archive as required by .deb packages."""
    chunks = [b"!<arch>\n"]
    for name, data in members:
        chunks.append(_ar_member(name, data, mtime))
    return b"".join(chunks)


def parse_ar_names(archive: bytes) -> list[str]:
    """Minimal ar listing used by --self-test."""
    if not archive.startswith(b"!<arch>\n"):
        raise PackagingError("not an ar archive")
    offset = 8
    names: list[str] = []
    while offset < len(archive):
        if offset + 60 > len(archive):
            raise PackagingError("truncated ar header")
        header = archive[offset : offset + 60]
        if header[58:60] != b"`\n":
            raise PackagingError("bad ar header terminator")
        name = header[0:16].decode("ascii").rstrip()
        size = int(header[48:58].decode("ascii").strip())
        names.append(name.rstrip("/"))
        offset += 60 + size + (size % 2)
    return names


# ---------------------------------------------------------------------------
# Debian package


def copyright_text(repo_root: Path) -> str:
    license_text = read_bytes(repo_root / "LICENSE", "LICENSE").decode("utf-8")
    body = license_text.strip().splitlines()[1:]
    formatted = "\n".join((" " + line) if line.strip() else " ." for line in body)
    return (
        "Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/\n"
        "Upstream-Name: SysEnv Editor\n"
        f"Upstream-Contact: {MAINTAINER}\n"
        f"Source: {REPO_URL}\n"
        "\n"
        "Files: *\n"
        "Copyright: 2026 Cody Edwin\n"
        "License: MIT\n"
        "\n"
        "License: MIT\n"
        f"{formatted}\n"
    )


def build_control(version: str, architecture: str, installed_size_kib: int) -> str:
    return (
        f"Package: {PACKAGE}\n"
        f"Version: {version}\n"
        "Section: admin\n"
        "Priority: optional\n"
        f"Architecture: {architecture}\n"
        f"Installed-Size: {installed_size_kib}\n"
        f"Maintainer: {MAINTAINER}\n"
        "Depends: libc6 (>= 2.39), libgtk-4-1 (>= 4.12), libadwaita-1-0 (>= 1.5), "
        "pkexec | policykit-1, adwaita-icon-theme\n"
        f"Homepage: {REPO_URL}\n"
        "Description: native GTK4 environment-variable editor\n"
        " SysEnv Editor is a Rust and GTK4/libadwaita application for inspecting and\n"
        " editing Linux environment variables. It manages system-wide variables in\n"
        " /etc/environment through a small polkit helper and per-user variables in\n"
        " ~/.config/environment.d/90-sysenv-editor.conf. Changes are reviewed before\n"
        " being applied, and system changes are backed up and written atomically.\n"
    )


def collect_deb_files(repo_root: Path, binary_dir: Path) -> list[PayloadFile]:
    sources: list[tuple[str, Path, int]] = [
        ("usr/bin/sysenv-editor", binary_dir / "sysenv-editor", 0o755),
        ("usr/lib/sysenv-editor/sysenv-helper", binary_dir / "sysenv-helper", 0o755),
        (f"usr/share/applications/{DESKTOP_NAME}", repo_root / "data" / DESKTOP_NAME, 0o644),
        (f"usr/share/metainfo/{METAINFO_NAME}", repo_root / "data" / METAINFO_NAME, 0o644),
        (
            f"usr/share/icons/hicolor/scalable/apps/{ICON_NAME}",
            repo_root / "data" / "icons" / "hicolor" / "scalable" / "apps" / ICON_NAME,
            0o644,
        ),
        ("usr/share/doc/sysenv-editor/copyright", None, 0o644),
    ]
    for name in DOC_FILES:
        sources.append((f"usr/share/doc/sysenv-editor/{name}", repo_root / name, 0o644))

    files: list[PayloadFile] = []
    for destination, source, mode in sources:
        if source is None:
            data = copyright_text(repo_root).encode("utf-8")
        else:
            data = read_bytes(source, destination)
        files.append(PayloadFile(destination, mode, data))
    return files


def assemble_deb(
    version: str,
    architecture: str,
    deb_files: Sequence[PayloadFile],
    mtime: int,
) -> bytes:
    """Builds a complete .deb archive from prepared payload files."""
    installed_kib = max(1, (sum(entry.size for entry in deb_files) + 1023) // 1024)
    installed_kib += 4 * len({entry.path.rsplit("/", 1)[0] for entry in deb_files})

    md5sums = "".join(
        f"{md5_bytes(entry.data)}  {entry.path}\n"
        for entry in sorted(deb_files, key=lambda item: item.path)
    ).encode("utf-8")
    control_files = [
        PayloadFile("control", 0o644, build_control(version, architecture, installed_kib).encode("utf-8")),
        PayloadFile("md5sums", 0o644, md5sums),
        PayloadFile("postinst", 0o755, POSTINST.encode("utf-8")),
        PayloadFile("postrm", 0o755, POSTRM.encode("utf-8")),
    ]
    control_tar = make_tar_gz(control_files, mtime)
    data_tar = make_tar_gz(deb_files, mtime, top_level="./")
    return make_ar(
        [
            ("debian-binary", b"2.0\n"),
            ("control.tar.gz", control_tar),
            ("data.tar.gz", data_tar),
        ],
        mtime,
    )


# ---------------------------------------------------------------------------
# Relocatable tarball


def collect_tarball_files(repo_root: Path, binary_dir: Path) -> list[PayloadFile]:
    sources: list[tuple[str, Path, int]] = [
        ("bin/sysenv-editor", binary_dir / "sysenv-editor", 0o755),
        ("bin/sysenv-helper", binary_dir / "sysenv-helper", 0o755),
        (f"share/applications/{DESKTOP_NAME}", repo_root / "data" / DESKTOP_NAME, 0o644),
        (f"share/metainfo/{METAINFO_NAME}", repo_root / "data" / METAINFO_NAME, 0o644),
        (
            f"share/icons/hicolor/scalable/apps/{ICON_NAME}",
            repo_root / "data" / "icons" / "hicolor" / "scalable" / "apps" / ICON_NAME,
            0o644,
        ),
        ("LICENSE", repo_root / "LICENSE", 0o644),
    ]
    for name in DOC_FILES:
        sources.append((name, repo_root / name, 0o644))
    return [
        PayloadFile(destination, mode, read_bytes(source, destination))
        for destination, source, mode in sources
    ]


def tarball_base_name(version: str, machine: str) -> str:
    return f"{PACKAGE}-{version}-{machine}-linux"


# ---------------------------------------------------------------------------
# Build driver


def run_cargo_build(repo_root: Path) -> None:
    cargo = os.environ.get("CARGO", "cargo")
    command = [cargo, "build", "--release", "--locked", "--workspace"]
    print("+", " ".join(command), flush=True)
    try:
        subprocess.run(command, cwd=repo_root, check=True)
    except FileNotFoundError as error:
        raise PackagingError(
            "cargo was not found; install Rust or pass --no-build with prebuilt binaries"
        ) from error
    except subprocess.CalledProcessError as error:
        raise PackagingError(f"cargo build failed with exit code {error.returncode}") from error


def ensure_binaries(binary_dir: Path) -> tuple[Path, Path]:
    editor = binary_dir / "sysenv-editor"
    helper = binary_dir / "sysenv-helper"
    missing = [str(path) for path in (editor, helper) if not path.is_file()]
    if missing:
        raise PackagingError(
            "missing release binaries: " + ", ".join(missing) + ". "
            "Run without --no-build or pass --binary-dir."
        )
    return editor, helper


def write_checksums(out_dir: Path, names: Iterable[str]) -> Path:
    lines = []
    for name in sorted(names):
        digest = sha256_bytes((out_dir / name).read_bytes())
        lines.append(f"{digest}  {name}\n")
    checksums = out_dir / "SHA256SUMS"
    checksums.write_text("".join(lines), encoding="utf-8")
    return checksums


def self_test() -> None:
    """Exercises archive writers/readers without touching the filesystem."""
    sample = [
        PayloadFile("usr/bin/hello", 0o755, b"#!/bin/sh\necho hi\n"),
        PayloadFile("usr/share/doc/demo/README.md", 0o644, b"# demo\n"),
    ]
    mtime = 1_700_000_000
    control_tar = make_tar_gz(
        [PayloadFile("control", 0o644, b"Package: demo\n")], mtime
    )
    data_tar = make_tar_gz(sample, mtime, top_level="./")
    archive = make_ar(
        [("debian-binary", b"2.0\n"), ("control.tar.gz", control_tar), ("data.tar.gz", data_tar)],
        mtime,
    )
    assert parse_ar_names(archive) == ["debian-binary", "control.tar.gz", "data.tar.gz"]

    with tarfile.open(fileobj=io.BytesIO(data_tar), mode="r:gz") as tar:
        names = tar.getnames()
        assert "./usr/bin/hello" in names, names
        extracted = tar.extractfile("./usr/bin/hello")
        assert extracted is not None
        assert extracted.read() == sample[0].data
        assert tar.getmember("./usr/bin/hello").mode == 0o755

    with tarfile.open(fileobj=io.BytesIO(control_tar), mode="r:gz") as tar:
        control = tar.extractfile("control")
        assert control is not None
        assert control.read() == b"Package: demo\n"

    # Determinism: same inputs and timestamp produce identical bytes.
    assert make_ar([("debian-binary", b"2.0\n")], mtime) == make_ar(
        [("debian-binary", b"2.0\n")], mtime
    )
    assert make_ar([("x", b"abc")], mtime) == make_ar([("x", b"abc")], mtime)
    print("package.py self-test: OK")


def parse_args(argv: Sequence[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Build the SysEnv Editor Debian package, release tarball and checksums."
    )
    parser.add_argument("--version", help="expected version (must match Cargo.toml)")
    parser.add_argument(
        "--binary-dir",
        type=Path,
        help="directory containing sysenv-editor and sysenv-helper (default: target/release)",
    )
    parser.add_argument(
        "--out-dir", type=Path, help="artifact output directory (default: dist)"
    )
    parser.add_argument(
        "--arch",
        help="Debian architecture override (default: derived from the host, e.g. amd64)",
    )
    parser.add_argument(
        "--no-build",
        action="store_true",
        help="use existing binaries instead of running cargo build --release --locked",
    )
    parser.add_argument("--skip-deb", action="store_true", help="do not build a .deb")
    parser.add_argument("--skip-tar", action="store_true", help="do not build the tarball")
    parser.add_argument(
        "--self-test",
        action="store_true",
        help="run in-memory archive self-tests and exit",
    )
    return parser.parse_args(argv)


def main(argv: Sequence[str] | None = None) -> int:
    args = parse_args(sys.argv[1:] if argv is None else argv)
    if args.self_test:
        self_test()
        return 0
    if args.skip_deb and args.skip_tar:
        raise PackagingError("--skip-deb and --skip-tar together leave nothing to build")

    repo_root = REPO_ROOT
    version = resolve_version(repo_root)
    if args.version and args.version != version:
        raise PackagingError(
            f"--version {args.version} does not match Cargo.toml version {version}"
        )

    binary_dir = (args.binary_dir or repo_root / "target" / "release").resolve()
    out_dir = (args.out_dir or repo_root / "dist").resolve()
    if not args.no_build:
        run_cargo_build(repo_root)
    ensure_binaries(binary_dir)
    out_dir.mkdir(parents=True, exist_ok=True)

    machine = platform.machine()
    architecture = args.arch or debian_architecture(machine)
    mtime = epoch_from_environment()
    artifacts: list[str] = []

    if not args.skip_deb:
        deb_name = f"{PACKAGE}_{version}_{architecture}.deb"
        deb_files = collect_deb_files(repo_root, binary_dir)
        deb_bytes = assemble_deb(version, architecture, deb_files, mtime)
        (out_dir / deb_name).write_bytes(deb_bytes)
        artifacts.append(deb_name)
        print(f"built {out_dir / deb_name} ({len(deb_bytes)} bytes)")

    if not args.skip_tar:
        base = tarball_base_name(version, machine)
        tar_name = f"{base}.tar.gz"
        tar_files = collect_tarball_files(repo_root, binary_dir)
        tar_bytes = make_tar_gz(tar_files, mtime, top_level=base)
        (out_dir / tar_name).write_bytes(tar_bytes)
        artifacts.append(tar_name)
        print(f"built {out_dir / tar_name} ({len(tar_bytes)} bytes)")

    checksums = write_checksums(out_dir, artifacts)
    print(f"wrote {checksums}")
    for name in artifacts:
        digest = hashlib.sha256((out_dir / name).read_bytes()).hexdigest()
        print(f"sha256 {digest}  {name}")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except PackagingError as error:
        print(f"package.py: error: {error}", file=sys.stderr)
        raise SystemExit(1) from error
