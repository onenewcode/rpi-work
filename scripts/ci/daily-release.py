"""Prepare at most one new stable version per day on the default branch."""
import argparse
from datetime import datetime
import json
import os
from pathlib import Path
import re
import subprocess
import tomllib
from zoneinfo import ZoneInfo

DESKTOP = Path("apps/work-desktop")
MANIFEST = DESKTOP / "Cargo.toml"
LOCKFILE = DESKTOP / "Cargo.lock"
NOTES = DESKTOP / "RELEASE.md"
MOBILE = Path("apps/work-mobile/pubspec.yaml")
BUILD_WORKFLOW = "build.yml"
SHANGHAI = ZoneInfo("Asia/Shanghai")


def output(*command):
    return subprocess.check_output(command, text=True).strip()


def run(*command):
    subprocess.run(command, check=True)


def version_parts(version):
    match = re.fullmatch(r"(0|[1-9][0-9]{0,3})\.(0|[1-9][0-9]?)\.(0|[1-9][0-9]?)", version)
    if not match:
        raise SystemExit(f"Unsupported stable version: {version}")
    return tuple(map(int, match.groups()))


def next_version(parts):
    major, minor, patch = parts
    carry, patch = divmod(patch + 1, 100)
    carry, minor = divmod(minor + carry, 100)
    major += carry
    android_code = major * 1000000 + minor * 10000 + patch * 100 + 1
    # The Android release build adds 2000 for the ARM64 split.
    if android_code + 2000 > 2100000000:
        raise SystemExit("Next Android version code exceeds its supported range")
    return f"{major}.{minor}.{patch}", android_code


def version_edit(path, pattern, replacement):
    text = path.read_text(encoding="utf-8")
    changed, count = re.subn(pattern, replacement, text, flags=re.MULTILINE)
    if count != 1:
        raise SystemExit(f"Could not locate the current version in {path}")
    return changed


def tag_commit(tag):
    return output("git", "rev-parse", "--verify", f"refs/tags/{tag}^{{commit}}")


def require_ancestor(commit, descendant):
    if subprocess.run(["git", "merge-base", "--is-ancestor", commit, descendant]).returncode:
        raise SystemExit(f"{commit} is not in the history of {descendant}")


def dispatch(repo, tag, apply):
    if not apply:
        print(f"Preview only. Would build and publish {tag} using {BUILD_WORKFLOW}.")
        return
    print(f"Build and publish {tag} using {BUILD_WORKFLOW}", flush=True)
    # GITHUB_TOKEN-authenticated pushes do not trigger tag push workflows.
    run("gh", "workflow", "run", BUILD_WORKFLOW, "--repo", repo, "--ref", tag)


def build_started_or_succeeded(repo, tag, commit):
    runs = json.loads(output(
        "gh", "run", "list", "--repo", repo, "--workflow", BUILD_WORKFLOW,
        "--branch", tag, "--commit", commit, "--json", "status,conclusion",
    ))
    return any(build["status"] != "completed" or build["conclusion"] == "success" for build in runs)


def has_changes(commit):
    return bool(output("git", "diff", "--name-only", commit, "HEAD", "--"))


def release_notes(tag, published_commit, source_commit, compare):
    subjects = output("git", "log", "--no-merges", "--format=%s", f"{published_commit}..{source_commit}")
    bullets = []
    for subject in subjects.splitlines():
        if subject and not re.fullmatch(r"Release RPI Work v[0-9.]+", subject):
            escaped = re.sub(r"([\\`*_{}\[\]()#+!|<>])", r"\\\1", subject)
            bullets.append(f"- {escaped}")
    sections = [f"## RPI Work {tag}"]
    if bullets:
        sections.append("\n".join(bullets))
    sections.append(f"[查看完整变更]({compare})")
    return "\n\n".join(sections) + "\n"


def daily_release(repo, apply):
    released = json.loads(output(
        "gh", "release", "view", "--repo", repo, "--json",
        "tagName,isDraft,isPrerelease,publishedAt",
    ))
    previous_tag = released["tagName"]
    if released["isDraft"] or released["isPrerelease"] or not previous_tag.startswith("v"):
        raise SystemExit("Expected a published stable release")
    published_parts = version_parts(previous_tag[1:])
    published_commit = tag_commit(previous_tag)
    require_ancestor(published_commit, "HEAD")
    published_date = datetime.fromisoformat(released["publishedAt"]).astimezone(SHANGHAI).date()
    if published_date == datetime.now(SHANGHAI).date():
        print(f"{previous_tag} has already been published today")
        return
    current_version = tomllib.loads(MANIFEST.read_text(encoding="utf-8"))["package"]["version"]
    current_parts = version_parts(current_version)
    if current_parts < published_parts:
        raise SystemExit(f"Desktop version {current_version} is older than {previous_tag}")
    if not has_changes(published_commit):
        print(f"No changes since {previous_tag}")
        return
    if current_parts > published_parts:
        pending_tag = f"v{current_version}"
        pending_commit = tag_commit(pending_tag)
        require_ancestor(published_commit, pending_commit)
        require_ancestor(pending_commit, "HEAD")
        tagged_manifest = output("git", "show", f"{pending_commit}:{MANIFEST.as_posix()}")
        if tomllib.loads(tagged_manifest)["package"]["version"] != current_version:
            raise SystemExit(f"{pending_tag} does not match its desktop version")
        if build_started_or_succeeded(repo, pending_tag, pending_commit):
            print(f"A build for {pending_tag} is active or has succeeded")
            return
        if not has_changes(pending_commit):
            dispatch(repo, pending_tag, apply)
            return
        print(f"Main has new changes after the unpublished {pending_tag}")
    version, android_code = next_version(current_parts)
    tag = f"v{version}"
    if output("git", "tag", "--list", tag):
        raise SystemExit(f"{tag} already exists outside the expected release sequence")
    source_commit = output("git", "rev-parse", "HEAD")
    compare = f"https://github.com/{repo}/compare/{previous_tag}...{source_commit}"
    old_version = re.escape(current_version)
    desktop_pattern = rf'^name = "work-desktop"\nversion = "{old_version}"$'
    desktop_replacement = f'name = "work-desktop"\nversion = "{version}"'
    updates = {
        MANIFEST: version_edit(MANIFEST, desktop_pattern, desktop_replacement),
        LOCKFILE: version_edit(LOCKFILE, desktop_pattern, desktop_replacement),
        MOBILE: version_edit(MOBILE, rf"^version: {old_version}\+[0-9]+$", f"version: {version}+{android_code}"),
        NOTES: release_notes(tag, published_commit, source_commit, compare),
    }
    print(f"Prepare {tag} from {source_commit}. Changes: {compare}", flush=True)
    if not apply:
        print("Preview only. No changes pushed.")
        return
    for path, contents in updates.items():
        path.write_text(contents, encoding="utf-8")
    run("git", "config", "user.name", "github-actions[bot]")
    run("git", "config", "user.email", "41898282+github-actions[bot]@users.noreply.github.com")
    run("git", "add", "--", *(str(path) for path in updates))
    run("git", "commit", "-m", f"Release RPI Work {tag}")
    run("git", "tag", "-a", tag, "-m", f"RPI Work {tag}")
    run("git", "push", "--atomic", "origin", "HEAD:refs/heads/main", f"refs/tags/{tag}")
    dispatch(repo, tag, apply)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--apply", action="store_true", help="Commit, tag, push and dispatch the release build")
    args = parser.parse_args()
    daily_release(os.environ["GITHUB_REPOSITORY"], args.apply)
