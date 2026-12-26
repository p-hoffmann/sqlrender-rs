"""Read a release tag and optionally stamp a disposable build checkout."""
import json
import os
from pathlib import Path
import re
import sys
import tomllib

NUMBER = r"(?:0|[1-9][0-9]*)"
TAG = re.compile(rf"v({NUMBER}\.{NUMBER}\.{NUMBER})(?:-(alpha|beta|rc)\.({NUMBER}))?")
R_CRATE = "bindings/r/src/rust"


def config(tag):
    match = TAG.fullmatch(tag)
    if not match:
        raise ValueError("Expected vX.Y.Z with optional -alpha.N, -beta.N or -rc.N")
    base, stage, number = match.groups()
    r_version = base
    if stage:
        # R DESCRIPTION versions only accept numeric components.
        rank = {"alpha": 1, "beta": 2, "rc": 3}[stage]
        r_version = f"{base}.{rank}.{number}"
    return dict(version=tag[1:], channel="next" if stage else "latest", r_version=r_version)


def replace(path, pattern, value):
    content, count = re.subn(pattern, lambda m: m[1] + value + m[2], path.read_text(encoding="utf-8"), flags=re.M)
    if count != 1:
        raise ValueError(f"Expected one version field in {path}, found {count}")
    path.write_text(content, encoding="utf-8")


def stamp(root, version, r_version):
    members = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["members"]
    for member in [*members, R_CRATE]:
        manifest = root / member / "Cargo.toml"
        name = tomllib.loads(manifest.read_text(encoding="utf-8"))["package"]["name"]
        replace(manifest, r'^(version = ")[^"]+("$)', version)
        locks = [root / ("Cargo.lock" if member != R_CRATE else f"{R_CRATE}/Cargo.lock")]
        if name == "sqlrender-core":
            locks.append(root / R_CRATE / "Cargo.lock")
        for lock in locks:
            replace(lock, rf'^(name = "{re.escape(name)}"\nversion = ")[^"]+("$)', version)

    replace(root / "bindings/java/pom.xml", r"^(  <version>)[^<]+(</version>$)", version)
    replace(root / "bindings/r/DESCRIPTION", r"^(Version: ).+($)", r_version)
    package = root / "bindings/wasm/package.json"
    data = json.loads(package.read_text(encoding="utf-8"))
    data["version"] = version
    package.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    release = config(os.environ["GITHUB_REF_NAME"])
    if sys.argv[1:] == ["--stamp"]:
        stamp(Path.cwd(), release["version"], release["r_version"])
    for key, value in release.items():
        print(f"{key}={value}")
