"""Measure MCP payloads on real local runs. Requires Node, Python 3 and tiktoken."""
import argparse
import json
import os
from pathlib import Path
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


def encode(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


def cost(name, args, text):
    request = encode({"name": name, "arguments": args})
    return len(ENC.encode_ordinary(request)) + len(ENC.encode_ordinary(text))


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
        for lines in (0, 120):
            key = "error" if lines else "short"
            args = ["node", "check.cjs"] + (["test", str(lines)] if lines else ["short"])
            launch = {"argv": args, "reason": "Check cart tests"}
            if legacy:
                run = call(key, "run", **launch)
                result = call(key, "wait_for", target=run["id"], exit=True, tail_lines=1)
                if lines:
                    output = call(key, "logs", target=run["id"], level="error", context=0)
                    assert ERROR in output["text"]
            else:
                result = call(key, "check", **launch)
                if lines:
                    assert ERROR in result["error"]
            assert result["exit_code"] == int(bool(lines))
            shell = subprocess.run(args, cwd=root, capture_output=True, text=True, timeout=10)
            assert shell.returncode == result["exit_code"]
            if lines:
                assert ERROR in shell.stdout
            totals["shell-" + key] = cost("exec_command", {"cmd": " ".join(args)},
                                          f"exit_code={shell.returncode}\n{shell.stdout}")
        launch = {"service": "checks", "reason": "Check cart tests"}
        if legacy:
            runs = call("group", "up", **launch)
            failure = call("group", "wait_any", ids=[r["id"] for r in runs])
        else:
            failure = call("group", "up", wait=10, **launch)
            again = call("watch", "wait_group", group="checks")
            assert again == failure
        assert failure["run"]["name"] == "job6" and "expected 3 items" in str(failure)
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
    parser.add_argument("--repeats", type=int, default=3)
    args = parser.parse_args()
    if args.repeats < 1:
        parser.error("--repeats must be positive")
    limits = {"short": 70, "error": 90, "group": 125, "watch": 120,
              "schemas": 2300, "instructions": 60}
    for executable, legacy in ((args.baseline, True), (args.binary, False)):
        if executable is None:
            continue
        rows = []
        for _ in range(args.repeats):
            with tempfile.TemporaryDirectory(prefix="runfader-budget-") as work:
                root = Path(work)
                (root / "check.cjs").write_text(FIXTURE, encoding="utf-8")
                services = {f"job{i}": {"argv": ["node", "check.cjs", "job", str(i)]}
                            for i in range(1, 10)}
                services["checks"] = {"depends_on": list(services)}
                (root / "runfader.json").write_text(encode({"services": services}), encoding="utf-8")
                rows.append(bench(executable.resolve(), root, legacy))
        medians = {k: statistics.median(row[k] for row in rows) for k in rows[0]}
        print("baseline" if legacy else "current", encode(medians))
        if not legacy:
            for key, budget in limits.items():
                if medians[key] > budget:
                    raise SystemExit(f"{key} exceeds budget of {budget} tokens")


if __name__ == "__main__":
    main()
