import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


class MacSample(unittest.TestCase):
    def test_self_samples_are_subtracted_from_parents(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp, "app.sample.txt")
            path.write_text(
                "Analysis of sampling app (pid 12) every 1 millisecond\nCall graph:\n"
                "    10 Thread_1\n    + 10 main\n    + ! 8 draw (in app) (draw.c:16)\n"
                "    + ! 2 refresh\nBinary Images:\n"
            )
            cli = (
                Path(__file__).resolve().parents[1] / "src/node_runtime/profile_read.py"
            )
            result = json.loads(
                subprocess.check_output(
                    [sys.executable, "-I", str(cli), str(path)], text=True
                )
            )
            self.assertEqual(result["unit"], "samples")
            self.assertEqual(result["total"], 10)
            self.assertEqual(
                result["stacks"][0],
                {
                    "weight": 8,
                    "stack": ["Thread_1", "main", "draw (in app) (draw.c:16)"],
                },
            )
