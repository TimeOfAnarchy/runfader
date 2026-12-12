"""Compare Runfader MCP and exec_command payloads on the same local workloads."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import statistics
import subprocess
import tempfile

import tiktoken

ENC = tiktoken.get_encoding("o200k_base")
ERROR = "ERROR cart.test.js:42 expected 3 items, got 2"
FIXTURE = r"""
const [mode, n] = process.argv.slice(2);
if (mode === "short") {
  console.log("1 test passed");
} else if (mode === "test") {
  for (let i=1;i<=Number(n);i++) {
    if(i===Math.ceil(n/2)) console.log("ERROR cart.test.js:42 expected 3 items, got 2");
    else console.log("PASS tests/checkout/cart-"+i+".test.js ("+(20+i%50)+" ms)");
  }
  process.exitCode = 1;
} else if (mode === "job") {
  for (let i=1;i<=15;i++) console.log("job"+n+" | PASS checkout step "+i+" completed in "+(22+i)+" ms");
  setTimeout(()=>{
    if(n==="6"){console.log("ERROR job6 cart.test.js:42 expected 3 items, got 2");process.exitCode=1;}
  },n==="6"?1700:7000);
}
"""

# The shell gets a preconfigured launcher, just as MCP gets a named service group.
GROUP = r"""
const { spawn } = require("node:child_process");
const { services } = require("./runfader.json");
for (const name of services.checks.depends_on) {
  const [bin, ...args] = services[name].argv;
  const worker = spawn(bin, args, { stdio: "inherit" });
  worker.on("exit", code => {
    if (code !== 0) process.exitCode = code || 1;
  });
}
"""
CHECKS = {"short": ["short"], "small": ["test", "8"], "error": ["test", "120"]}
SHELL = {key: "node check.cjs " + " ".join(args) for key, args in CHECKS.items()}
SHELL["group"] = "node group.cjs"
FILTER = " | Select-String '^ERROR' -Raw; exit $LASTEXITCODE"


def encode(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


def prepare(root):
    services = {f"job{i}": {"argv": ["node", "check.cjs", "job", str(i)]}
                for i in range(1, 10)}
    services["checks"] = {"depends_on": list(services)}
    (root / "runfader.json").write_text(encode({"services": services}), encoding="utf-8")
    (root / "check.cjs").write_text(FIXTURE, encoding="utf-8")
    (root / "group.cjs").write_text(GROUP, encoding="utf-8")


def cost(name, args, text):
    request = encode({"name": name, "arguments": args})
    return len(ENC.encode_ordinary(request)) + len(ENC.encode_ordinary(text))


def shell_cost(key, cmd, code, output, filtered):
    output = output.replace("\r\n", "\n")
    expected_lines = {"short": 1, "small": 8, "error": 120, "group": 136}
    expected_code = int(key != "short")
    assert code == expected_code, (key, code, output)
    assert len(output.splitlines()) == (expected_code if filtered else expected_lines[key]), key
    if expected_code:
        message = ERROR.replace("ERROR ", "ERROR job6 ") if key == "group" else ERROR
        assert message in output.splitlines(), (key, output)
    return cost("exec_command", {"cmd": cmd}, f"exit_code={code}\n{output}")


def shell_bench(root, powershell):
    totals = {}
    for key, command in SHELL.items():
        for filtered in ([False, True] if powershell else [False]):
            cmd = command + (FILTER if filtered else "")
            argv = (["pwsh", "-NoProfile", "-NonInteractive", "-Command", cmd]
                    if powershell else cmd.split())
            shell = subprocess.run(argv, cwd=root, capture_output=True, text=True, timeout=30)
            assert not shell.stderr, shell.stderr
            prefix = "filtered-" if filtered else "shell-"
            totals[prefix + key] = shell_cost(key, cmd, shell.returncode, shell.stdout, filtered)
    return totals


def bench(binary, root, legacy):
    env = dict(os.environ, RUNFADER_STATE_DIR=str(root / "state"))
    command = [binary, "--project", str(root)]
    proc = subprocess.Popen(command + ["mcp"], env=env, cwd=root, stdin=subprocess.PIPE,
                            stdout=subprocess.PIPE, text=True, encoding="utf-8")
    index = 0
    totals = {}

    def request(method, params):
        nonlocal index
        index += 1
        proc.stdin.write(encode(dict(jsonrpc="2.0", id=index, method=method, params=params)) + "\n")
        proc.stdin.flush()
        reply = json.loads(proc.stdout.readline())
        assert reply["id"] == index and "result" in reply, reply
        return reply["result"]

    def call(key, name, **args):
        reply = request("tools/call", {"name": name, "arguments": args})
        assert not reply["isError"], reply
        text = reply["content"][0]["text"]
        totals[key] = totals.get(key, 0) + cost(name, args, text)
        return json.loads(text)

    def cli(*args):
        output = subprocess.check_output(command + ["--json", *args], env=env, cwd=root, timeout=15)
        return json.loads(output)

    try:
        info = request("initialize", {"protocolVersion": "2025-11-25",
                                      "clientInfo": {"name": "Codex", "version": "test"},
                                      "capabilities": {}})
        proc.stdin.write('{"jsonrpc":"2.0","method":"notifications/initialized"}\n')
        specs = request("tools/list", {})
        totals["schemas"] = len(ENC.encode_ordinary(encode(specs)))
        totals["instructions"] = len(ENC.encode_ordinary(info["instructions"]))
        for key, args in CHECKS.items():
            failed = key != "short"
            launch = {"argv": ["node", "check.cjs", *args], "reason": "Check cart tests"}
            if legacy:
                run = call(key, "run", **launch)
                result = call(key, "wait_for", target=run["id"], exit=True, tail_lines=1)
                if failed:
                    output = call(key, "logs", target=run["id"], level="error", context=0)
                    assert ERROR in output["text"]
            else:
                result = call(key, "check", **launch)
                if failed:
                    assert ERROR in result["error"]
            assert result["exit_code"] == int(failed)
        launch = {"service": "checks", "reason": "Check cart tests"}
        if legacy:
            runs = call("group", "up", **launch)
            failure = call("group", "wait_any", ids=[r["id"] for r in runs])
        else:
            failure = call("group", "up", wait=10, **launch)
            again = call("watch", "wait_group", group="checks")
            assert again == failure
        assert failure["run"]["name"] == "job6" and failure["run"]["exit_code"] == 1
        assert "ERROR job6 cart.test.js:42 expected 3 items, got 2" in str(failure)
        return totals
    finally:
        proc.stdin.close()
        try:
            proc.wait(timeout=12)
        finally:
            for run in cli("ps", "--active-only"):
                cli("stop", run["id"], "--force")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--baseline", type=Path, help="Optional Runfader 0.13.0 binary")
    parser.add_argument("--repeats", type=int, default=5)
    parser.add_argument("--powershell", action="store_true",
                        help="Run shell commands in pwsh and also measure an exact error filter")
    parser.add_argument("--report", type=Path, help="Write samples and medians to a new JSON file")
    args = parser.parse_args()
    if not __debug__:
        parser.error("Python assertions must be enabled to validate the results")
    if args.repeats < 1:
        parser.error("--repeats must be positive")
    if args.powershell and not shutil.which("pwsh"):
        parser.error("--powershell requires PowerShell 7 (pwsh)")
    if args.report and args.report.exists():
        parser.error("--report requires a new file")
    limits = {"short": 70, "small": 90, "error": 90, "group": 125, "watch": 120,
              "schemas": 2300, "instructions": 60}
    for executable, legacy in ((args.baseline, True), (args.binary, False)):
        if executable is None:
            continue
        rows = []
        for _ in range(args.repeats):
            with tempfile.TemporaryDirectory(prefix="runfader-budget-") as work:
                root = Path(work)
                prepare(root)
                row = bench(executable.resolve(), root, legacy)
                if not legacy:
                    row.update(shell_bench(root, args.powershell))
                rows.append(row)
        medians = {k: statistics.median(row[k] for row in rows) for k in rows[0]}
        print("baseline" if legacy else "current", encode(medians))
        if not legacy:
            for key, budget in limits.items():
                if medians[key] > budget:
                    raise SystemExit(f"{key} exceeds budget of {budget} tokens")
    if args.report:
        report = {
            "runfader": subprocess.check_output([args.binary.resolve(), "--version"], text=True).strip(),
            "binary_sha256": hashlib.sha256(args.binary.read_bytes()).hexdigest(),
            "os": platform.system(),
            "node": subprocess.check_output(["node", "--version"], text=True).strip(),
            "powershell": subprocess.check_output(["pwsh", "--version"], text=True).strip()
            if args.powershell else None,
            "tiktoken": tiktoken.__version__,
            "encoding": ENC.name,
            "commands": SHELL,
            "filter": FILTER if args.powershell else None,
            "median": medians,
            "samples": rows,
        }
        with args.report.open("x", encoding="utf-8") as file:
            json.dump(report, file, indent=2)
            file.write("\n")


if __name__ == "__main__":
    main()
