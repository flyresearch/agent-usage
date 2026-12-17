import base64
import hashlib
import importlib.util
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

script = Path(__file__).parents[1] / "scripts/check-fleet-versions.py"
spec = importlib.util.spec_from_file_location("versions", script)
versions = importlib.util.module_from_spec(spec)
spec.loader.exec_module(versions)


class VersionTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.file = self.root / "space ' $(echo secret) ; sample"
        self.file.write_bytes(b"v1")
        self.host = {"host_id": "sample", "transport": {"kind": "local", "executable": str(self.file)}}
        self.expected = hashlib.sha256(b"v1").hexdigest()
        self.pin = {"collector": self.expected}
        self.baseline = {"hosts": {"sample": self.pin}, "collector_version": "1", "parser_version": "p1"}
        self.snapshot = {"state": "fresh", "snapshot": {"collector_version": "1", "parser_version": "p1"}}

    def check(self):
        return versions.check_host(self.host, self.baseline, self.snapshot)

    def test_same_parser_different_build(self):
        self.assertEqual(self.check()["status"], "ok")
        self.file.write_bytes(b"v2")
        self.assertEqual(self.check()["files"]["collector"], "mismatch")
        self.assertEqual(self.check()["status"], "attention")

    def test_missing_ui_stale_snapshot_and_unknown_version(self):
        self.pin["extra"] = {"ui": {"path": str(self.root / "absent"), "sha256": self.expected}}
        self.assertEqual(self.check()["files"]["ui"], "missing")
        del self.pin["extra"]
        self.snapshot["state"] = "stale"
        self.assertEqual(self.check()["status"], "attention")
        self.snapshot["state"] = "fresh"
        self.snapshot["snapshot"]["parser_version"] = "old"
        self.assertEqual(self.check()["snapshot_version"], "mismatch")
        self.snapshot.pop("snapshot")
        self.assertEqual(self.check()["snapshot_version"], "unavailable")

    @unittest.skipUnless(shutil.which("sh"), "POSIX shell")
    def test_posix_paths(self):
        command = versions.remote_command("posix", [str(self.file), str(self.root / "absent")])
        lines = subprocess.check_output(["sh", "-c", command], text=True).splitlines()
        self.assertEqual([s.split()[0] for s in lines], [self.expected, "missing"])

    def test_powershell_paths_and_ssh_failure(self):
        cmd = versions.remote_command("powershell", ["a'b"])
        self.assertIn("$p='a''b'", base64.b64decode(cmd.split()[-1]).decode("utf-16le"))
        self.host["transport"].update(kind="ssh", destination="example")
        with patch.object(subprocess, "run", side_effect=subprocess.TimeoutExpired("ssh", 1)):
            row = self.check()
        self.assertEqual(row["files"]["collector"], "unavailable")
        self.assertNotIn("secret", json.dumps(row))

    def test_cli_refuses_unpinned_coordinator_and_reports_inventory_drift(self):
        config, baseline, out = [self.root / name for name in ("config", "baseline", "out")]
        config.write_text(json.dumps({"hosts": [self.host]}))
        self.baseline["hosts"] = {"removed": self.pin}
        baseline.write_text(json.dumps(self.baseline))
        result = subprocess.run([sys.executable, str(script), "--config", config, "--store",
                                 self.root / "db", "--baseline", baseline, "--output", out],
                                capture_output=True, check=False)
        self.assertEqual(result.returncode, 1)
        self.assertEqual(json.loads(result.stdout), json.loads(out.read_bytes()))
        self.assertEqual([h["status"] for h in json.loads(result.stdout)["hosts"]],
                         ["untracked", "not_configured"])
        self.assertNotIn(b"secret", result.stdout)
