import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


class NativeEditPreparation(unittest.TestCase):
    def test_ast_and_semantic_reports_feed_the_same_native_editor(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp, "calls.rs")
            original = "fn main() {\n    foo(1);\n    // foo(1);\n}\n"
            snapshot = hashlib.sha256(original.encode()).hexdigest()
            path.write_text(original.replace("    foo(1);", "        foo(1);"))
            native = {
                "files": [
                    {
                        "path": path.name,
                        "snapshot": snapshot,
                        "hunks": [
                            {"start": 2, "old": "    foo(1);\n", "new": "    bar(1);\n"}
                        ],
                    }
                ]
            }
            script = (
                Path(__file__).resolve().parents[1] / "src/node_runtime/prepare_edit.py"
            )
            second = Path(tmp, "other.rs")
            second.write_text(original)
            native["files"].append({**native["files"][0], "path": second.name})
            for body, options in [
                ({"native": native}, []),
                ({"report": {"native": native}}, []),
                ({"report": [{}, {"native": native}]}, ["--action", "2"]),
            ]:
                result = subprocess.check_output(
                    [sys.executable, "-I", str(script), "-", *options],
                    cwd=path.parent.parent,
                    input=json.dumps({"root": {"path": tmp}, **body}),
                    text=True,
                )
                report = json.loads(result)
                self.assertEqual(report["patch"].count("*** Begin Patch"), 1)
                self.assertEqual(report["patch"].count("*** Update File:"), 2)
                self.assertEqual(report["patch"].count("*** End Patch"), 1)
                prepared = report["files"][0]
                self.assertEqual(prepared["path"], str(path))
                self.assertEqual(
                    prepared["replacements"],
                    [
                        {
                            "old_string": "        foo(1);",
                            "new_string": "        bar(1);",
                        }
                    ],
                )

    def test_rebases_indentation_and_rejects_a_repeated_stale_target(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp, "src.py")
            old = "if ready:\n    run()\n"
            snapshot = hashlib.sha256(old.encode()).hexdigest()
            hunk = json.dumps(
                [
                    {
                        "start": 2,
                        "old": "    run()",
                        "new": "    if ready:\n        run()",
                    }
                ]
            )
            script = (
                Path(__file__).resolve().parents[1] / "src/node_runtime/prepare_edit.py"
            )
            command = [sys.executable, "-I", str(script), str(path), snapshot, hunk]
            path.write_text("if ready:\n        run()\n")
            prepared = json.loads(subprocess.check_output(command, text=True))
            self.assertEqual(
                prepared["replacements"][0],
                {
                    "old_string": "        run()",
                    "new_string": "        if ready:\n            run()",
                },
            )
            repeated = "if ready:\n        run()\n        run()\n"
            path.write_text(repeated)
            rejected = subprocess.run(command, text=True, capture_output=True)
            self.assertNotEqual(rejected.returncode, 0)
            self.assertIn("ambiguous", rejected.stderr)
            self.assertEqual(path.read_text(), repeated)
