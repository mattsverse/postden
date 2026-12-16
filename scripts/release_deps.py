"""Reuse compiled dependencies from compatible successful GitHub Actions builds."""

import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parent.parent


def toolchain(target):
    commands = [["rustc", "-vV"], ["cargo", "-V"]]
    if target.endswith("-apple-darwin"):
        commands += [["xcodebuild", "-version"], ["xcrun", "--show-sdk-build-version"]]
    elif target.endswith("-linux-gnu"):
        commands += [["cc", "--version"], ["ld.lld", "--version"],
                     ["dpkg-query", "-W", "libc6-dev", "libxkbcommon-dev"]]
    # The Windows runner image pins Visual Studio and the SDK.
    versions = [os.environ.get("ImageVersion"), os.environ.get("MACOSX_DEPLOYMENT_TARGET")]
    return versions + [subprocess.check_output(cmd, text=True) for cmd in commands]


def artifact_name(target, tools, dry_run):
    # release-please bumps the workspace version, but we always rebuild every local crate.
    manifest = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))
    lock = tomllib.loads((ROOT / "Cargo.lock").read_text(encoding="utf-8"))
    del manifest["workspace"]["package"]["version"]
    for package in lock["package"]:
        if "source" not in package:
            del package["version"]
    digest = hashlib.sha256(json.dumps([manifest, lock, tools]).encode())
    for pattern in manifest["workspace"]["members"]:
        for path in sorted(ROOT.glob(f"{pattern}/Cargo.toml")):
            digest.update(path.read_bytes())
    scope = "test" if dry_run else "ship"
    return f"deps-v1-{scope}-{target}-{digest.hexdigest()}"


def trusted(run, branch, dry_run):
    if run["conclusion"] != "success" or run["head_branch"] != branch:
        return False
    source = run["path"], run["event"]
    if dry_run:
        return source == (".github/workflows/release.yml", "workflow_dispatch")
    return branch == "main" and source in {
        (".github/workflows/nightly.yml", "schedule"),
        (".github/workflows/release-please.yml", "push"),
    }


def api(path):
    endpoint = f"repos/{os.environ['GITHUB_REPOSITORY']}/actions/{path}"
    return json.loads(subprocess.check_output(["gh", "api", endpoint], timeout=20))


def find_run(name, branch, dry_run):
    # A name alone is not proof of origin. PRs can upload artifacts with arbitrary names.
    for artifact in api(f"artifacts?name={name}")["artifacts"]:
        run = artifact["workflow_run"]
        if (
            artifact["expired"]
            or not run
            or run["head_branch"] != branch
            or str(run["head_repository_id"]) != os.environ["GITHUB_REPOSITORY_ID"]
        ):
            continue
        if trusted(api(f"runs/{run['id']}"), branch, dry_run):
            return run["id"]
    return ""


def find(target):
    dry_run = not os.environ["RELEASE_TAG"]
    name = artifact_name(target, toolchain(target), dry_run)
    print(f"name={name}")
    try:
        run_id = find_run(name, os.environ["GITHUB_REF_NAME"] if dry_run else "main", dry_run)
        print(f"run={run_id}")
    except (subprocess.SubprocessError, OSError, ValueError) as error:
        print(f"Dependency lookup failed, building from scratch: {error}", file=sys.stderr)


def pack(target, archive):
    # Only after uploading the product. This removes every workspace crate,
    # including postden-mail with the embedded Google client settings.
    subprocess.run(["cargo", "clean", "--workspace", "--locked", "--release",
                    "--target", target, "--target-dir", "target"], check=True)
    with tarfile.open(archive, "w:zst", level=1) as tar:
        tar.add("target/release")
        tar.add(f"target/{target}/release")


def restore(archive):
    # Extract beside target so a truncated archive cannot leave a partial build tree.
    with tempfile.TemporaryDirectory(dir=".") as staging:
        with tarfile.open(archive, "r:zst") as tar:
            tar.extractall(staging, filter="data")
        (Path(staging) / "target").rename("target")


if __name__ == "__main__":
    temp = Path(os.environ["RUNNER_TEMP"])
    if sys.argv[1] == "find":
        find(sys.argv[2])
    elif sys.argv[1] == "pack":
        pack(sys.argv[2], temp / "target.tar.zst")
    elif sys.argv[1] == "restore":
        restore(temp / "deps/target.tar.zst")
    else:
        sys.exit("Usage: release_deps.py find TARGET|pack TARGET|restore")
