#!/bin/bash
# Compiles the Windows installer (assets/windows/postden.iss) for one target into
# dist/postden-<version>-<target>-setup.exe, from a postden.exe built for that target. Runs on
# Windows with Inno Setup 6, which the GitHub windows-2025 image ships.
set -euo pipefail
cd "$(dirname "$0")/.."

target="${1:?Usage: $0 <rust target triple> <postden.exe>}"
exe="${2:?Usage: $0 <rust target triple> <postden.exe>}"
# CI passes the validated version; locally, read it from Cargo.toml.
version="${VERSION:-$(python3 scripts/release.py version)}"

case "$target" in
  x86_64-pc-windows-msvc) arch=x64compatible ;;
  aarch64-pc-windows-msvc) arch=arm64 ;;
  *) echo "Not a Windows target: $target" >&2; exit 1 ;;
esac

iscc="${ISCC:-}"
if [[ -z "$iscc" ]]; then
  for candidate in iscc "/c/Program Files (x86)/Inno Setup 6/ISCC.exe" "/c/Program Files/Inno Setup 6/ISCC.exe"; do
    if command -v "$candidate" >/dev/null 2>&1; then
      iscc="$candidate"
      break
    fi
  done
fi
[[ -n "$iscc" ]] || { echo 'Inno Setup 6 (ISCC.exe) not found; set ISCC to its path.' >&2; exit 1; }

mkdir -p dist
name="postden-$version-$target-setup"
# ISCC is a Windows program: hand it Windows paths, and keep Git Bash from rewriting its
# `/Dname=value` switches into paths.
winpath() { cygpath -w "$1" 2>/dev/null || echo "$1"; }
MSYS_NO_PATHCONV=1 MSYS2_ARG_CONV_EXCL='*' "$iscc" /Qp \
  "/DVersion=$version" \
  "/DNumericVersion=${version%%-*}" \
  "/DArch=$arch" \
  "/DSource=$(winpath "$(realpath "$exe")")" \
  "/DOutputDir=$(winpath "$PWD/dist")" \
  "/DOutputBaseFilename=$name" \
  "$(winpath "$PWD/assets/windows/postden.iss")"
echo "Ready: dist/$name.exe"
