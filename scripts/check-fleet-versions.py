#!/usr/bin/env python3
"""Compare deployed files with a private approved baseline. Never run a refresh."""
import argparse
import base64
import concurrent.futures
import datetime
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import subprocess
import sys
import tempfile


def digest(path):
    try:
        with open(path, "rb") as stream:
            value = hashlib.sha256()
            for block in iter(lambda: stream.read(1024 * 1024), b""):
                value.update(block)
            return value.hexdigest()
    except FileNotFoundError:
        return "missing"
    except OSError:
        return "unavailable"


def remote_command(shell, paths):
    if shell == "powershell":
        commands = ["$ErrorActionPreference='Stop'"]
        for path in paths:
            commands.append("$p='" + path.replace("'", "''") + "'")
            commands.append("if(Test-Path -LiteralPath $p -PathType Leaf){"
                            "(Get-FileHash -LiteralPath $p -Algorithm SHA256).Hash"
                            "}else{'missing'}")
        encoded = base64.b64encode(";".join(commands).encode("utf-16le")).decode()
        return "powershell.exe -NoLogo -NoProfile -NonInteractive -EncodedCommand " + encoded
    if shell != "posix":
        raise ValueError()
    files = " ".join(shlex.quote(p) for p in paths)
    return ('if command -v sha256sum >/dev/null; then h=sha256sum; '
            'else h="shasum -a 256"; fi; for p in ' + files +
            '; do if [ -f "$p" ]; then $h < "$p" || exit 1; else echo missing; fi; done')


def probe(transport, paths):
    if transport["kind"] == "local":
        return [digest(p) for p in paths]
    if transport["kind"] != "ssh":
        raise ValueError()
    command = remote_command(transport.get("shell", "posix"), paths)
    try:
        out = subprocess.run(
            ["ssh", "-T", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes",
             "-o", "ConnectTimeout=12", "--", transport["destination"], command],
            timeout=45, stdin=subprocess.DEVNULL, capture_output=True, check=True)
        lines = out.stdout.decode("ascii").splitlines()
        if len(lines) == len(paths):
            return [line.split()[0].lower() if line.split() else "unavailable" for line in lines]
    except (OSError, UnicodeError, subprocess.SubprocessError):
        pass
    return ["unavailable"] * len(paths)


def check_host(host, baseline, saved):
    name = host["host_id"]
    transport = host["transport"]
    expected = baseline["hosts"].get(name)
    state = saved.get("state")
    if state not in ("fresh", "stale", "configuration_changed", "never_collected"):
        state = "unavailable"
    row = {"host_id": name, "sync": state, "files": {}}
    if not expected:
        row["status"] = "untracked"
        return row
    files = {"collector": (transport["executable"], expected["collector"])}
    for key, spec in expected.get("extra", {}).items():
        if key == "collector" or not label(key):
            raise ValueError()
        files[key] = (spec["path"], spec["sha256"])
    actual = probe(transport, [path for path, _ in files.values()])
    for (key, (_, reference)), found in zip(files.items(), actual):
        if not re.fullmatch("[0-9a-f]{64}", reference):
            raise ValueError()
        if re.fullmatch("[0-9a-f]{64}", found):
            result = "match" if found == reference else "mismatch"
        else:
            result = "missing" if found == "missing" else "unavailable"
        row["files"][key] = result
    snapshot = saved.get("snapshot") or {}
    row["snapshot_version"] = "unavailable"
    if snapshot.get("parser_version") and snapshot.get("collector_version"):
        row["snapshot_version"] = "match" if all(
            snapshot[k] == baseline[k] for k in ("parser_version", "collector_version")
        ) else "mismatch"
    ok = (state == "fresh" and not saved.get("error") and row["snapshot_version"] == "match"
          and all(v == "match" for v in row["files"].values()))
    row["status"] = "ok" if ok else "attention"
    return row


def label(value):
    return re.fullmatch(r"[A-Za-z0-9_.-]{1,64}", value)


def audit(config, baseline, store):
    hosts = json.loads(config.read_bytes())["hosts"]
    configured = {host["host_id"] for host in hosts}
    ids = configured | set(baseline["hosts"])
    if not 1 <= len(hosts) <= 64 or len(configured) != len(hosts) or not all(label(name) for name in ids):
        raise ValueError()
    local, = [h for h in hosts if h["transport"]["kind"] == "local"]
    binary = local["transport"]["executable"]
    saved = {}
    # Only the pinned local coordinator may be executed. Remote checks hash files.
    if digest(binary) == baseline["hosts"].get(local["host_id"], {}).get("collector"):
        try:
            report = subprocess.run([binary, "fleet-report", "--config", config, "--store", store],
                                    capture_output=True, timeout=30, check=True)
            saved = {h["host_id"]: h for h in json.loads(report.stdout)["hosts"]}
        except (OSError, subprocess.SubprocessError, ValueError, KeyError, TypeError):
            pass
    with concurrent.futures.ThreadPoolExecutor(max_workers=4) as pool:
        rows = list(pool.map(lambda h: check_host(h, baseline, saved.get(h["host_id"], {})), hosts))
    for name in sorted(ids - configured):
        rows.append({"host_id": name, "status": "not_configured"})
    return {"ok": all(r["status"] == "ok" for r in rows), "hosts": rows}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("config", "baseline", "store"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    try:
        result = audit(args.config, json.loads(args.baseline.read_bytes()), args.store)
    except (OSError, ValueError, KeyError, TypeError, AttributeError):
        result = {"ok": False, "error": "audit_failed"}
    result["checked_at"] = datetime.datetime.now(datetime.timezone.utc).isoformat()
    if args.output:
        try:
            if args.output.resolve() in {p.resolve() for p in (args.config, args.store, args.baseline)}:
                raise ValueError()
            with tempfile.NamedTemporaryFile(dir=args.output.parent, delete=False) as tmp:
                tmp.write(json.dumps(result).encode())
            os.replace(tmp.name, args.output)
        except (OSError, ValueError):
            result.update(ok=False, error="write_failed")
    print(json.dumps(result))
    return 0 if result["ok"] else 1


if __name__ == "__main__":
    sys.exit(main())
