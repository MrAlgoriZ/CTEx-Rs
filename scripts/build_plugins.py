#!/usr/bin/env python3
"""Build all CTEx-Rs plugin dynamic libraries and install them into plugins/.

Cross-platform replacement for the former build_plugins.ps1 / build_plugins.sh
pair. Works unchanged on Windows, Linux and macOS with any Python >= 3.8.

Usage:
    python scripts/build_plugins.py [--release] [-r] [--target <TRIPLE>]

Notes:
    * Honors the CARGO_TARGET_DIR environment variable when set.
    * Library names follow the Rust cdylib convention of each platform:
      <crate>.dll (Windows), lib<crate>.so (Linux), lib<crate>.dylib (macOS).
"""

from __future__ import annotations

import argparse
import os
import platform
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PLUGINS_DIR = ROOT / "plugins"

# Plugin crates compiled by this script; every workspace member with
# crate-type = ["cdylib"] belongs here.
CRATES = ["ccxt_plugin", "additional_plugin"]


def library_name(crate: str) -> str:
    """Rust cdylib file name for the current host platform."""
    system = platform.system()
    if system == "Windows":
        return f"{crate}.dll"
    if system == "Darwin":
        return f"lib{crate}.dylib"
    # Linux and other POSIX systems (including Cygwin/MSYS shells via cargo).
    return f"lib{crate}.so"


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Build plugin libraries and copy them into plugins/."
    )
    parser.add_argument(
        "-r",
        "--release",
        action="store_true",
        help="build the release profile instead of debug",
    )
    parser.add_argument(
        "--target",
        default=None,
        help="forward a --target triple to cargo (cross compilation)",
    )
    return parser.parse_args()


def main() -> int:
    args = parse_args()

    profile_flag = ["--release"] if args.release else []
    profile_dir = "release" if args.release else "debug"

    target_root = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
    if args.target:
        target_root = target_root / args.target

    command = ["cargo", "build", *profile_flag]
    for crate in CRATES:
        command += ["-p", crate]
    if args.target:
        command += ["--target", args.target]

    print("Building plugins...")
    result = subprocess.run(command, cwd=ROOT)
    if result.returncode != 0:
        print("Plugin build failed", file=sys.stderr)
        return result.returncode

    for crate in CRATES:
        library = library_name(crate)
        source = target_root / profile_dir / library
        if not source.is_file():
            print(f"Missing build output: {source}", file=sys.stderr)
            return 1

        destination = PLUGINS_DIR / library
        shutil.copy2(source, destination)
        print(f"Installed {library} -> plugins/")

    print("Done. Plugins are ready in the plugins/ directory.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())