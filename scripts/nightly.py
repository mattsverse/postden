"""Choose the base for a nightly build and its incremental release notes."""

from datetime import UTC, datetime, timedelta
import json
import os
import subprocess
import sys

from release import NIGHTLY, VERSION, nightly_tag, project_version, version_parts


def published():
    # Ignore drafts, including failed builds. A retry can publish releases out of order.
    result = subprocess.check_output([
        "gh", "api", "--paginate", f"repos/{os.environ['GITHUB_REPOSITORY']}/releases?per_page=100",
        "--jq", '.[] | select(.draft | not) | [.tag_name, .prerelease, .published_at] | @json',
    ], text=True)
    return [json.loads(line) for line in result.splitlines()]


def previous(releases, stable, candidate, *, scheduled_at=None):
    """Return the last published nightly since stable, or stable itself. None means skip."""
    base = None
    newest = 0
    target = NIGHTLY.fullmatch(candidate[1:])
    if not candidate.startswith("v") or not target:
        raise ValueError(f"Invalid nightly tag: {candidate}")
    for tag, prerelease, published_at in releases:
        if not tag.startswith("v"):
            continue
        if not prerelease:
            if tag == stable and not newest:
                base = stable
            if VERSION.fullmatch(tag[1:]) and version_parts(tag[1:]) > version_parts(stable[1:]):
                raise ValueError(f"{candidate} has already been superseded by {tag}")
            continue
        match = NIGHTLY.fullmatch(tag[1:])
        if not match:
            continue
        if scheduled_at and scheduled_at - datetime.fromisoformat(published_at) < timedelta(hours=6):
            return None
        if version_parts(match["version"]) > version_parts(target["version"]):
            raise ValueError(f"A newer nightly has already shipped: {tag}")
        if match["version"] == target["version"] and int(match["build"]) > newest:
            base, newest = tag, int(match["build"])
    if newest > int(target["build"]):
        raise ValueError(f"A newer nightly has already shipped: {base}")
    return base


def app_changed(comparison):
    # A website-only change builds the same app.
    return comparison["status"] == "ahead" and any(
        not file["filename"].startswith("web/")
        for file in comparison["files"]
    )


def plan():
    version = project_version()
    build = subprocess.check_output(
        ["git", "show", "-s", "--format=%cd", "--date=format-local:%Y%m%d%H%M", "HEAD"],
        text=True, env={**os.environ, "TZ": "UTC"},
    ).strip()
    tag = nightly_tag(version, build)
    scheduled = os.environ["GITHUB_EVENT_NAME"] == "schedule"
    base = previous(published(), f"v{version}", tag, scheduled_at=datetime.now(UTC) if scheduled else None)
    if base is None:
        print("::notice::Waiting for a published base or the six-hour nightly interval.", file=sys.stderr)
        return
    sha = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
    comparison = subprocess.check_output([
        "gh", "api", f"repos/{os.environ['GITHUB_REPOSITORY']}/compare/{base}...{sha}?per_page=1",
    ])
    if not app_changed(json.loads(comparison)):
        print(f"::notice::No new app changes since {base}.", file=sys.stderr)
        return
    print(tag)


def notes(tag, stable):
    base = previous(published(), stable, tag)
    if base is None:
        raise ValueError(f"Waiting for {stable} to be published")
    if base == tag:
        raise ValueError(f"{tag} has already been published")
    result = subprocess.check_output([
        "gh", "api", "--method", "POST", f"repos/{os.environ['GITHUB_REPOSITORY']}/releases/generate-notes",
        "-f", f"tag_name={tag}", "-f", f"previous_tag_name={base}",
    ])
    # The version heading tells the updater these notes cover a single build.
    body = json.loads(result)["body"].removeprefix("## What's Changed").strip()
    # Pruning the preceding nightly deletes its tag while this release is still available.
    comparison = f"/compare/{base}...{tag}"
    if base != stable and comparison in body:
        sha = subprocess.check_output([
            "gh", "api", f"repos/{os.environ['GITHUB_REPOSITORY']}/commits/{base}",
            "-H", "Accept: application/vnd.github.sha",
        ], text=True).strip()
        body = body.replace(comparison, f"/compare/{sha}...{tag}")
    if base != stable:
        # The stable tag survives pruning, even after 24 builds in the same cycle.
        repo = os.environ["GITHUB_REPOSITORY"]
        body += f"\n\n[All changes since {stable}](https://github.com/{repo}/compare/{stable}...{tag})"
    return f"## {tag[1:]}\n\n{body}"


if __name__ == "__main__":
    if sys.argv[1:] == ["plan"]:
        plan()
    elif sys.argv[1:] == ["notes"]:
        print(notes(os.environ["RELEASE_TAG"], os.environ["STABLE_TAG"]))
    else:
        sys.exit("Usage: nightly.py plan|notes")
