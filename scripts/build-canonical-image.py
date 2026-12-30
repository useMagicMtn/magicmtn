#!/usr/bin/env python3
"""Build, smoke-test and export the canonical sandbox with Podman."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import tarfile
import uuid


VARIANTS = {
    "canonical": (),
    "canonical-claude": ("claude",),
    "canonical-codex-claude": ("claude", "codex"),
}
TITLES = {
    "canonical": "MagicMtn Canonical",
    "canonical-claude": "MagicMtn Canonical + Claude",
    "canonical-codex-claude": "MagicMtn Canonical + Codex + Claude",
}


def build_sources(root, variant):
    context = root / "images/canonical"
    files = ["Containerfile", ".containerignore"]
    for agent in ("", *VARIANTS[variant]):
        files.extend(str(Path(agent) / name) for name in ("package.json", "package-lock.json"))
    return {name: hashlib.sha256((context / name).read_bytes()).hexdigest() for name in files}


def run(*args, **kwargs):
    return subprocess.run(list(args), check=True, **kwargs)


def runtime_sources(root):
    # The Canonical build context explicitly lists each packaged runtime file.
    rules = (root / "images/canonical/.containerignore").read_text().splitlines()
    files = [line[1:] for line in rules if line.startswith("!runtime/") and line != "!runtime/harnesses"]
    return {name: hashlib.sha256((root / name).read_bytes()).hexdigest() for name in files}


def main():
    root = Path(__file__).resolve().parent.parent
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--variant", choices=VARIANTS, default="canonical")
    parser.add_argument("--tag", help="Local image tag (defaults to localhost/magicmtn/VARIANT:0.1.0)")
    parser.add_argument("--platform", help="For example linux/arm64 or linux/amd64; defaults to native")
    parser.add_argument("--emulated", action="store_true", help="Skip architecture-sensitive smoke checks under QEMU and require native verification before rollout")
    parser.add_argument("--skip-build", action="store_true", help="Smoke-test and export an existing local image")
    parser.add_argument("--output", type=Path, default=root / "dist/images")
    args = parser.parse_args()
    agents = VARIANTS[args.variant]
    args.tag = args.tag or f"localhost/magicmtn/{args.variant}:0.1.0"
    context = root / "images/canonical"
    command = ["podman", "build", "--layers", "--target", args.variant, "--format", "oci", "--tag", args.tag, "--file", str(context / "Containerfile"),
               "--ignorefile", str(context / ".containerignore")]
    if args.platform:
        command += ["--platform", args.platform]
    if not args.skip_build:
        run(*command, str(root))
    platform_options = ["--platform", args.platform] if args.platform else []
    # Compare files inside the image, including when reusing a local build.
    sources = {str(Path(path).relative_to("runtime")): checksum for path, checksum in runtime_sources(root).items()}
    verify = "import hashlib,json,pathlib;root=pathlib.Path('/opt/magicmtn/runtime');"
    verify += f"expected={sources!r};"
    verify += "assert all(hashlib.sha256((root/path).read_bytes()).hexdigest()==checksum for path,checksum in expected.items()), 'image runtime sources differ';"
    license_sha256 = hashlib.sha256((root / "LICENSE").read_bytes()).hexdigest()
    verify += f"assert hashlib.sha256(pathlib.Path('/usr/share/licenses/magicmtn/LICENSE').read_bytes()).hexdigest()=={license_sha256!r}"
    run("podman", "run", *platform_options, "--rm", "--network", "none", args.tag, "python3", "-c", verify)
    dependencies = json.loads((context / "package.json").read_text())["dependencies"]
    expected_pi = dependencies["@earendil-works/pi-coding-agent"]
    installed_pi = subprocess.check_output(["podman", "run", *platform_options, "--rm", "--network", "none",
                                            args.tag, "pi", "--version"], text=True).strip()
    assert installed_pi == expected_pi, f"Pi version mismatch: expected {expected_pi}, got {installed_pi}"
    for agent, package in (("codex", "@openai/codex"), ("claude", "@anthropic-ai/claude-code")):
        if agent not in agents:
            check = f"""
                if command -v {agent} >/dev/null; then exit 1; fi
                test ! -L /usr/local/bin/{agent}
                test ! -e /opt/{agent}
                test ! -e /opt/pi/node_modules/{package}
                test ! -e "$HOME/.{agent}"
            """
            run("podman", "run", *platform_options, "--rm", "--network", "none", args.tag, "sh", "-ec", check)
            continue
        run("podman", "run", *platform_options, "--rm", "--network", "none",
            args.tag, "sh", "-ec", f"test -x /usr/local/bin/{agent}")
        if args.emulated and agent == "claude":
            continue
        version = json.loads((context / agent / "package.json").read_text())["dependencies"][package]
        expected = f"codex-cli {version}" if agent == "codex" else f"{version} (Claude Code)"
        installed = subprocess.check_output(["podman", "run", *platform_options, "--rm", "--network", "none",
                                             args.tag, agent, "--version"], text=True).strip()
        assert installed == expected, f"{agent} version mismatch: expected {expected}, got {installed}"
    # No provider credentials or network access are needed for these checks.
    smoke = r'''
test "$(id -u)" = 10001
test "$PWD" = /computer
test "$(pwd -P)" = /computer
test ! -e /workspace
test ! -L /workspace
test -w "$HOME"
python -c 'import ssl, sqlite3, venv; print("Python", __import__("sys").version.split()[0])'
python -m pip --version
curl --version
printf '{"tools":["curl","jq"]}\n' | jq -e '.tools | index("jq") != null'
(
    postgres_tmp=$(mktemp -d)
    trap 'pg_ctl -D "$postgres_tmp/data" -m fast -w stop > /dev/null 2>&1 || true; rm -rf "$postgres_tmp"' EXIT
    initdb -D "$postgres_tmp/data" --no-locale --encoding=UTF8 --auth-local=trust --auth-host=reject
    pg_ctl -D "$postgres_tmp/data" -l "$postgres_tmp/server.log" -o "-h '' -k $postgres_tmp" -w start
    pg_isready -h "$postgres_tmp" -U sandbox
    createdb -h "$postgres_tmp" -U sandbox canonical_smoke
    psql -X -v ON_ERROR_STOP=1 -h "$postgres_tmp" -U sandbox -d canonical_smoke -c 'CREATE TABLE smoke (value integer); INSERT INTO smoke VALUES (42)'
    pg_dump -h "$postgres_tmp" -U sandbox -Fc -f "$postgres_tmp/backup.dump" canonical_smoke
    createdb -h "$postgres_tmp" -U sandbox canonical_restore
    pg_restore --exit-on-error -h "$postgres_tmp" -U sandbox -d canonical_restore "$postgres_tmp/backup.dump"
    test "$(psql -X -v ON_ERROR_STOP=1 -h "$postgres_tmp" -U sandbox -d canonical_restore -Atc 'SELECT value FROM smoke')" = 42
)
python - <<'PY'
import httpx
from bs4 import BeautifulSoup

transport = httpx.MockTransport(lambda request: httpx.Response(200, text='<a href="/tools">Tools</a>'))
with httpx.Client(transport=transport) as client:
    response = client.get('https://example.test')
    response.raise_for_status()
    link = BeautifulSoup(response.text, 'html.parser').find('a')
    assert link['href'] == '/tools'
    assert link.get_text() == 'Tools'
PY
node --version
ldd "$(command -v node)" > /tmp/node-libraries.txt
grep -q 'libcrypto\.so\.3 =>' /tmp/node-libraries.txt
grep -q 'libssl\.so\.3 =>' /tmp/node-libraries.txt
npm --version
npx --version
test "$(npm config get min-release-age)" = 7
npm ls --global --all > /dev/null
node -e '
  const assert = require("node:assert/strict");
  const npm = require("node:module").createRequire(process.argv[1] + "/npm/package.json");
  const pins = require("/opt/pi/package.json").dependencies;
  for (const name of ["glob", "minimatch"]) {
    assert.equal(npm(`${name}/package.json`).version, pins[name]);
  }
' "$(npm root --global)"
node --check /opt/magicmtn/runtime/errors.js
node --check /opt/magicmtn/runtime/error-worker.js
pi --version
test ! -e /opt/pi/node_modules/@opencode
test ! -L /usr/local/bin/opencode
test ! -e /usr/local/bin/opencode
test ! -e /opt/magicmtn/runtime/harnesses/opencode.py
test ! -e /opt/magicmtn/runtime/opencode.js
test ! -e /opt/magicmtn/runtime/opencode-tui.js
gh --version
fd --version
gh help > /tmp/gh-help.txt
test -x /usr/local/bin/magicmtn-sandbox-agent
test -x /usr/local/bin/magicmtn-shell
test -x /usr/local/bin/magicmtn-git-credential
/opt/magicmtn/venv/bin/python3 -c 'import websockets.sync.client; import sys; sys.path.insert(0, "/opt/magicmtn/runtime"); import agent; from harnesses.pi import PiHarness'
pi --help > /tmp/pi-help.txt
grep -q -- '--mode' /tmp/pi-help.txt
git init --quiet smoke-repo
printf 'sandbox smoke test\n' > smoke-repo/test.txt
rg 'sandbox smoke test' smoke-repo
test -f /computer/smoke-repo/test.txt
python -m venv project-venv
project-venv/bin/python -c 'print("Project virtualenv works")'
'''
    if args.emulated:
        smoke = smoke.replace("fd --version\n", "").replace("rg 'sandbox smoke test' smoke-repo\n", "")
    if "codex" in agents:
        smoke += r'''
codex login --help > /tmp/codex-login-help.txt
grep -q -- '--device-auth' /tmp/codex-login-help.txt
codex mcp --help > /tmp/codex-mcp-help.txt
codex mcp list --json
test "$(stat -c %a "$HOME/.codex")" = 700
'''
    if "claude" in agents and not args.emulated:
        smoke += r'''
claude auth login --help > /tmp/claude-login-help.txt
grep -q -- '--claudeai' /tmp/claude-login-help.txt
cat > /tmp/claude-mcp-smoke.py <<'PY'
import json
import sys

for line in sys.stdin:
    request = json.loads(line)
    if request.get("method") == "initialize":
        result = {"protocolVersion": request["params"]["protocolVersion"],
                  "capabilities": {"tools": {}}, "serverInfo": {"name": "smoke", "version": "1"}}
        print(json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": result}), flush=True)
PY
claude mcp add --transport stdio smoke -- python3 /tmp/claude-mcp-smoke.py
claude mcp list > /tmp/claude-mcp-smoke.txt
grep -q 'smoke:.*Connected' /tmp/claude-mcp-smoke.txt
'''
    run("podman", "run", *platform_options, "--rm", "--network", "none", "--cap-drop", "all",
        "--security-opt", "no-new-privileges", args.tag, "bash", "-euc", smoke)
    fixture = {"session_id": str(uuid.uuid4()), "origin": "http://127.0.0.1:8080",
               "integrations_origin": "http://127.0.0.1:8080", "token": "image-smoke-scoped-token",
               "workspace_info": {"id": str(uuid.uuid4())},
               "workspace_extension": (root / "interfaces/pi/workspace.js").read_text(),
               "model": {"id": "smoke-model", "name": "Smoke Model", "reasoning": False,
                         "input": ["text"], "contextWindow": 32768, "maxTokens": 4096,
                         "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0}}}
    setup = "import os,sys;sys.path.insert(0,'/opt/magicmtn/runtime');from agent import Supervisor;"
    setup += f"supervisor=Supervisor({fixture!r});assert (supervisor.harness.directory/'extensions/magicmtn-errors/index.js').is_file();assert (supervisor.harness.directory/'extensions/magicmtn-errors/error-worker.js').is_file();supervisor.lock_file.close();"
    setup += "os.execvp('pi',['pi','--mode','rpc','--no-session','--offline'])"
    rpc = run("podman", "run", *platform_options, "--interactive", "--rm", "--network", "none", args.tag,
              "python3", "-c", setup, input='{"id":"smoke-state","type":"get_state"}\n',
              text=True, stdout=subprocess.PIPE, timeout=30)
    responses = [json.loads(line) for line in rpc.stdout.splitlines() if line.startswith("{")]
    assert any(r.get("id") == "smoke-state" and r.get("success") is True for r in responses), "Pi RPC initialization failed"
    state = next(r["data"] for r in responses if r.get("id") == "smoke-state")
    assert state["model"]["provider"] == "magicmtn" and state["model"]["id"] == "smoke-model", "Shell Pi lost the sandbox inference configuration"
    name = "magicmtn-image-smoke-" + uuid.uuid4().hex[:12]
    try:
        run("podman", "run", *platform_options, "--detach", "--name", name, "--network", "none", args.tag,
            stdout=subprocess.DEVNULL)
        run("podman", "exec", name, "pi", "--version")
        run("podman", "exec", name, "sh", "-ec", 'test "$(pwd -P)" = /computer && test -w .')
        run("podman", "stop", "--time", "3", name, stdout=subprocess.DEVNULL)
        stopped = json.loads(subprocess.check_output(["podman", "inspect", name]))[0]
        assert stopped["State"]["ExitCode"] != 137, "sandbox needed SIGKILL to stop"
    finally:
        run("podman", "rm", "--force", name, stdout=subprocess.DEVNULL)
    info = json.loads(subprocess.check_output(["podman", "image", "inspect", args.tag]))[0]
    assert info["Labels"]["org.opencontainers.image.title"] == TITLES[args.variant], "wrong Canonical variant"
    args.output.mkdir(parents=True, exist_ok=True)
    archive = args.output / (args.variant + "-" + info["Architecture"] + ".oci.tar")
    run("podman", "save", "--format", "oci-archive", "--output", str(archive), args.tag)
    # An image ID identifies its configuration, not the runnable OCI manifest.
    # Take the exact manifest digest from the exported OCI index instead.
    with tarfile.open(archive) as layout:
        index = json.load(layout.extractfile("index.json"))
        assert len(index["manifests"]) == 1, "expected one root image descriptor"
        digest = index["manifests"][0]["digest"]
        for member in layout.getmembers():
            if member.isfile() and member.name.startswith("blobs/sha256/"):
                checksum = hashlib.sha256()
                stream = layout.extractfile(member)
                for chunk in iter(lambda: stream.read(1024 * 1024), b""):
                    checksum.update(chunk)
                assert checksum.hexdigest() == member.name.rsplit("/", 1)[-1], "OCI blob digest mismatch"
    skips = ["fd", "rg"] if args.emulated else []
    if args.emulated and "claude" in agents:
        skips.append("claude")
    metadata = {
        "runtime_sources": runtime_sources(root),
        "tag": args.tag, "platform": info["Os"] + "/" + info["Architecture"],
        "digest": digest, "archive": str(archive), "image_size_bytes": info["Size"], "image_id": info["Id"],
        "variant": args.variant, "build_sources": build_sources(root, args.variant),
        "emulated_smoke_skips": skips,
    }
    archive.with_suffix(".json").write_text(json.dumps(metadata, indent=2) + "\n")
    print(json.dumps(metadata, indent=2))


if __name__ == "__main__":
    main()
