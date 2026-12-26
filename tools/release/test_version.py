import json
from pathlib import Path
import shutil
import tempfile
import tomllib
import unittest
import xml.etree.ElementTree as ET

from version import config, stamp, R_CRATE

ROOT = Path(__file__).resolve().parents[2]


class ReleaseTest(unittest.TestCase):
    def test_tags(self):
        self.assertEqual(config("v1.2.0"), dict(version="1.2.0", channel="latest", r_version="1.2.0"))
        for rank, stage in enumerate(["alpha", "beta", "rc"], 1):
            version = f"0.2.10-{stage}.12"
            self.assertEqual(config("v" + version),
                             dict(version=version, channel="next", r_version=f"0.2.10.{rank}.12"))
        for tag in ["1.2.3", "v1", "v1.2", "v01.2.3", "v1.2.3-rc", "v1.2.3-beta.01",
                    "v1.2.3-dev.1", "v1.2.3+build", "v1.2.3\n"]:
            with self.subTest(tag=tag), self.assertRaises(ValueError):
                config(tag)

    def test_build_metadata(self):
        members = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["members"]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for path in ["Cargo.toml", "Cargo.lock", f"{R_CRATE}/Cargo.lock",
                         "bindings/java/pom.xml", "bindings/r/DESCRIPTION", "bindings/wasm/package.json",
                         *(f"{member}/Cargo.toml" for member in [*members, R_CRATE])]:
                (root / path).parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(ROOT / path, root / path)
            for tag in ["v2.1.0-rc.1", "v2.1.0"]:
                release = config(tag)
                version = release["version"]
                stamp(root, version, release["r_version"])
                for lock, crates in [("Cargo.lock", members), (f"{R_CRATE}/Cargo.lock", [R_CRATE, "crates/sqlrender-core"])]:
                    packages = tomllib.loads((root / lock).read_text())["package"]
                    for crate in crates:
                        pkg = tomllib.loads((root / crate / "Cargo.toml").read_text())["package"]
                        self.assertEqual(pkg["version"], version)
                        self.assertEqual([p["version"] for p in packages if p["name"] == pkg["name"]], [version])
                self.assertEqual(ET.parse(root / "bindings/java/pom.xml").findtext("{*}version"), version)
                self.assertEqual(json.loads((root / "bindings/wasm/package.json").read_text())["version"], version)
                self.assertIn("Version: " + release["r_version"], (root / "bindings/r/DESCRIPTION").read_text().splitlines())
