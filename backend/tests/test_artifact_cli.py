import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import unittest
import zipfile


class ArtifactReads(unittest.TestCase):
    def read(self, *args):
        cli = Path(__file__).resolve().parents[1] / "src/node_runtime/artifact_cli.py"
        command = (
            [os.environ["SULION_TEST_BINARY"], "artifact"]
            if "SULION_TEST_BINARY" in os.environ
            else [sys.executable, "-I", str(cli)]
        )
        return json.loads(subprocess.check_output([*command, *args], text=True))

    def test_archive_member_and_next_selection(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp, "run.zip")
            with zipfile.ZipFile(path, "w") as archive:
                archive.writestr(
                    "logs/report.json", json.dumps({"tests": ["a", "b", "c"]})
                )
            self.assertEqual(self.read(path)["items"], ["logs/report.json"])
            args = [
                path,
                "--member",
                "logs/report.json",
                "--pointer",
                "/tests",
                "--limit",
                "2",
            ]
            page = self.read(*args)
            self.assertEqual(page["items"], ["a", "b"])
            last = self.read(*args, "--offset", str(page["next_offset"]))
            self.assertEqual(last["items"], ["c"])
            self.assertFalse(last["truncated"])

    def test_schema_and_filtered_rows(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp, "sample.sqlite")
            db = sqlite3.connect(path)
            db.executescript(
                "CREATE TABLE runs(id INTEGER, state TEXT); INSERT INTO runs VALUES(1,'ready'),(2,'done')"
            )
            db.commit()
            db.close()
            self.assertEqual(self.read(path)["items"], ["runs"])
            self.assertEqual(
                [
                    c["name"]
                    for c in self.read(path, "--table", "runs", "--schema")["columns"]
                ],
                ["id", "state"],
            )
            self.assertEqual(
                self.read(path, "--table", "runs", "--where", "state=done")["items"],
                [{"id": 2, "state": "done"}],
            )

    def test_paginates_json_objects_by_offset_and_limit(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp, "pkg.json")
            path.write_text(
                json.dumps({"dependencies": {f"pkg-{i}": f"^{i}.0.0" for i in range(6)}})
            )
            first = self.read(path, "--pointer", "/dependencies", "--limit", "2")
            self.assertEqual(list(first["value"].keys()), ["pkg-0", "pkg-1"])
            self.assertTrue(first["truncated"])
            self.assertEqual(first["next_offset"], 2)
            second = self.read(
                path,
                "--pointer",
                "/dependencies",
                "--offset",
                "4",
                "--limit",
                "5",
            )
            self.assertEqual(list(second["value"].keys()), ["pkg-4", "pkg-5"])
            self.assertFalse(second["truncated"])
            self.assertIsNone(second["next_offset"])
