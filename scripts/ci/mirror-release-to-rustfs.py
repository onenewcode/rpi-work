#!/usr/bin/env python3
"""Mirror a published RpiWork release and promote its verified CDN assets."""

import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
from urllib.parse import urlsplit


CREDENTIALS = ("RPI_RUSTFS_ENDPOINT", "RPI_RUSTFS_BUCKET", "RPI_RUSTFS_ACCESS_KEY", "RPI_RUSTFS_SECRET_KEY")
APK = "rpi-work-android-arm64.apk"
REQUIRED_ASSETS = {"gpui-update.json", "gpui-update.json.sig", APK, f"{APK}.sha256"}
PREFIX = "rpi-work/releases"
IMMUTABLE = "public,max-age=31536000,immutable"
LATEST = "public,max-age=60,s-maxage=60,must-revalidate"


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def validate_url(value, schemes, setting):
    url = urlsplit(value)
    if (url.scheme not in schemes or not url.hostname or url.username is not None
            or any(char.isspace() or char in "\\?#" for char in value)):
        raise ValueError(f"Invalid {setting} URL")
    return value.rstrip("/")


def run_json(*command):
    return json.loads(subprocess.check_output(command))


def release_metadata(repo, tag):
    release = run_json("gh", "api", f"repos/{repo}/releases/tags/{tag}")
    if release["tag_name"] != tag or release["draft"] or release["prerelease"]:
        raise ValueError(f"Expected a published stable GitHub Release for {tag}")
    assets = {}
    for asset in release["assets"]:
        name = asset["name"]
        if (not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]*", name) or name in assets
                or asset["state"] != "uploaded" or asset["size"] <= 0
                or not re.fullmatch(r"sha256:[a-f0-9]{64}", asset.get("digest") or "")):
            raise ValueError("Release has an invalid or unverified asset")
        assets[name] = {key: asset[key] for key in ("name", "size", "state", "digest")}
    if not REQUIRED_ASSETS <= assets.keys():
        raise ValueError("Release is missing the desktop update manifest or Android APK/checksum")
    metadata = {key: release[key] for key in ("tag_name", "draft", "prerelease", "body")}
    metadata["assets"] = list(assets.values())
    return metadata


def check_assets(metadata, directory):
    assets = {asset["name"]: asset for asset in metadata["assets"]}
    for name, asset in assets.items():
        path = directory / name
        if path.stat().st_size != asset["size"] or f"sha256:{sha256(path)}" != asset["digest"]:
            raise ValueError(f"GitHub Release asset does not match its published digest: {name}")
    manifest = json.loads((directory / "gpui-update.json").read_bytes())
    if manifest["schema"] != 1 or f"v{manifest['version']}" != metadata["tag_name"] or not manifest["artifacts"]:
        raise ValueError("Desktop update manifest does not describe this release")
    archives = [APK, *(name for name in assets if name.startswith(("WorkrPi-", "rpi-work-cli-"))
                       and name.endswith((".zip", ".tar.gz")))]
    if "WorkrPi.zip" in assets or "WorkrPi.zip.sha256" in assets:
        if "WorkrPi.zip" not in assets:
            raise ValueError("Release contains a checksum without WorkrPi.zip")
        archives.append("WorkrPi.zip")
    for artifact in manifest["artifacts"].values():
        name = artifact["name"]
        if (name not in assets or assets[name]["size"] != artifact["size"]
                or assets[name]["digest"] != f"sha256:{artifact['sha256']}"):
            raise ValueError(f"Desktop update artifact is missing or differs from the manifest: {name}")
        archives.append(name)
    for name in archives:
        digest = assets[name]["digest"].removeprefix("sha256:")
        checksum = f"{name}.sha256"
        if checksum not in assets or (directory / checksum).read_text(encoding="ascii").rstrip("\n") != f"{digest}  {name}":
            raise ValueError(f"Release checksum does not match the asset: {name}")


def content_type(name):
    if name.endswith(".json"):
        return "application/json"
    if name.endswith((".sha256", ".sig")):
        return "text/plain"
    if name.endswith(".apk"):
        return "application/vnd.android.package-archive"
    return "application/octet-stream"


def publish(path, key, expected, cache, storage, env, base, readback, bucket):
    destination = ["--bucket", bucket, "--key", key]
    exists = False
    if cache == IMMUTABLE:
        result = subprocess.run([*storage, "head-object", *destination], env=env, capture_output=True, text=True)
        if result.returncode == 0:
            existing = json.loads(result.stdout)
            if existing.get("ContentLength") != path.stat().st_size or existing.get("Metadata", {}).get("sha256") != expected:
                # Recover interrupted mirrors even when RustFS did not retain
                # the digest metadata. Verify the origin object before reusing it.
                subprocess.run([*storage, "get-object", *destination, str(readback)],
                               env=env, check=True, stdout=subprocess.DEVNULL)
                if readback.stat().st_size != path.stat().st_size or sha256(readback) != expected:
                    raise ValueError(f"Published CDN object differs from the release: {key}")
            exists = True
        elif not re.search(r"NoSuchKey|\(404\)|status code: 404", result.stderr, re.IGNORECASE):
            raise RuntimeError(f"Unable to inspect RustFS object: {key}")
    if not exists:
        subprocess.run([
            *storage, "put-object", *destination, "--body", str(path),
            "--content-type", content_type(path.name), "--cache-control", cache,
            "--metadata", f"sha256={expected}",
        ], env=env, check=True, stdout=subprocess.DEVNULL)
    url = f"{base}/{key}"
    if cache == LATEST:
        # A previous latest response may still be cached at the CDN edge.
        url += f"?sha256={expected}"
    subprocess.run([
        "curl", "--fail", "--silent", "--show-error", "--location", "--proto", "=https",
        "--proto-redir", "=https", "--retry", "2", "--retry-all-errors", "--connect-timeout", "10",
        "--max-time", "900", "--speed-limit", "1024", "--speed-time", "60",
        "--output", str(readback), url,
    ], check=True)
    if sha256(readback) != expected:
        raise ValueError(f"Public CDN checksum mismatch: {key}")
    print(f"Verified public CDN object: {key}", flush=True)


def mirror(repo, tag, base, require_config):
    if not re.fullmatch(r"v(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}", tag):
        raise ValueError("Expected a stable vMAJOR.MINOR.PATCH tag")
    settings = {key: os.environ.get(key, "").strip() for key in CREDENTIALS}
    if not any(settings.values()) and not require_config:
        print("RustFS credentials are unavailable. Skipping the optional CDN mirror.")
        return
    missing = [key for key, value in settings.items() if not value]
    if missing:
        raise ValueError("RustFS mirror is missing required settings: " + ", ".join(missing))
    base = validate_url(base, ("https",), "RPI_CDN_BASE_URL")
    endpoint = validate_url(settings["RPI_RUSTFS_ENDPOINT"], ("http", "https"), "RPI_RUSTFS_ENDPOINT")
    env = dict(os.environ, AWS_ACCESS_KEY_ID=settings["RPI_RUSTFS_ACCESS_KEY"],
               AWS_SECRET_ACCESS_KEY=settings["RPI_RUSTFS_SECRET_KEY"], AWS_EC2_METADATA_DISABLED="true",
               AWS_PAGER="")
    storage = ["aws", "--endpoint-url", endpoint, "--region", "us-east-1", "s3api"]
    bucket = settings["RPI_RUSTFS_BUCKET"]
    metadata = release_metadata(repo, tag)
    assets = metadata["assets"]
    with tempfile.TemporaryDirectory(prefix="rpi-work-cdn.") as tmp:
        root = Path(tmp)
        files = root / "assets"
        patterns = [arg for asset in assets for arg in ("--pattern", asset["name"])]
        subprocess.run(["gh", "release", "download", tag, "--repo", repo, "--dir", str(files), *patterns], check=True)
        check_assets(metadata, files)
        digests = {asset["name"]: asset["digest"].removeprefix("sha256:") for asset in assets}
        readback = root / "readback"
        readback.mkdir()

        def mirror_asset(item):
            name, expected = item
            local_copy = readback / name
            publish(files / name, f"{PREFIX}/download/{tag}/{name}", expected, IMMUTABLE,
                    storage, env, base, local_copy, bucket)
            local_copy.unlink()

        # Each asset has its own readback file. Advance the latest pointer only
        # when the CDN has returned matching bytes for every asset.
        with ThreadPoolExecutor(max_workers=6) as workers:
            for _ in workers.map(mirror_asset, digests.items()):
                pass
        readback = root / "latest-readback"
        if run_json("gh", "api", f"repos/{repo}/releases/latest")["tag_name"] != tag:
            print(f"Mirrored {tag}. Keeping the current CDN latest entry.")
            return
        publish(files / APK, f"{PREFIX}/latest/download/{APK}", digests[APK], LATEST,
                storage, env, base, readback, bucket)
        latest = root / "latest.json"
        latest.write_text(json.dumps(metadata, ensure_ascii=False) + "\n", encoding="utf-8")
        publish(latest, f"{PREFIX}/latest.json", sha256(latest), LATEST, storage, env, base, readback, bucket)
    if summary := os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(summary, "a", encoding="utf-8") as stream:
            stream.write(f"- [CDN update metadata]({base}/{PREFIX}/latest.json)\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", required=True)
    parser.add_argument("--tag", required=True)
    parser.add_argument("--cdn-base", required=True)
    parser.add_argument("--require-config", action="store_true")
    args = parser.parse_args()
    try:
        mirror(args.repo, args.tag, args.cdn_base, args.require_config)
    except (OSError, ValueError, KeyError, RuntimeError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"CDN mirror failed: {error}\n")


if __name__ == "__main__":
    main()
