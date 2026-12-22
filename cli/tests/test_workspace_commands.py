"""Check workspace command payloads and persisted defaults against a loopback API."""
import hashlib
import http.server
import json
import os
import platform
import pty
import select
import sys
from pathlib import Path
import subprocess
import tempfile
import threading
import time
import unittest
import uuid


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_args):
        pass

    def do_GET(self):
        self.reply(None)

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or b"null")
        self.reply(body)

    do_PUT = do_POST

    def reply(self, body):
        if self.path.startswith("/v2/"):
            if self.headers.get("Authorization") is not None:
                self.send_error(403)
                return
        elif self.headers.get("Authorization") != "Bearer fixture-session":
            self.send_error(401)
            return
        self.server.calls.append((self.command, self.path, body))
        if self.path in self.server.responses:
            result = self.server.responses[self.path]
        elif self.path.endswith("/catalog"):
            result = self.server.catalog
        elif self.path == "/v1/gateway-inference-connections":
            result = {"connections": self.server.connections}
        else:
            result = {"ok": True, "body": body}
        self.send_response(self.server.status.get(self.path, 200))
        if self.server.revision:
            self.send_header("magic-catalog-revision", self.server.revision)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(json.dumps(result).encode())


@unittest.skipUnless(os.environ.get("MAGICMTN_TEST_MAGIC"), "set MAGICMTN_TEST_MAGIC to a development-server build")
class WorkspaceCommandsTest(unittest.TestCase):
    def setUp(self):
        self.root = tempfile.TemporaryDirectory()
        self.addCleanup(self.root.cleanup)
        self.home = Path(self.root.name)
        self.model, self.other, self.connection, self.workspace = [str(uuid.uuid4()) for _ in range(4)]
        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.origin = f"http://127.0.0.1:{self.server.server_port}/"
        self.server.calls = []
        self.server.responses = {}
        self.server.status = {}
        self.server.revision = None
        self.server.catalog = {"models": [{"id": self.model}, {"id": self.other}],
                               "defaults": {"model_id": self.model, "connection_id": None},
                               "scope": {"user_id": str(uuid.uuid4()), "organization_id": str(uuid.uuid4())}}
        self.server.connections = [{"id": self.connection, "revoked": False}]
        directory = self.home / ".config/magicmtn/cli"
        directory.mkdir(parents=True)
        (directory / (hashlib.sha256(self.origin.encode()).hexdigest() + ".json")).write_text(
            json.dumps({"server": self.origin, "token": "fixture-session"}))
        self.env = {**os.environ, "HOME": str(self.home), "XDG_CONFIG_HOME": str(self.home / ".config"),
                    "MAGIC_NO_INSTALL_ANALYTICS": "1"}
        self.binary = str(Path(os.environ["MAGICMTN_TEST_MAGIC"]).resolve())

    def command(self, *args, input=None, success=True, local=False):
        target = ["--local"] if local else ["--server-url", self.origin]
        result = subprocess.run([self.binary, *target, *args], env=self.env,
                                input=input, capture_output=True, text=True, timeout=15)
        self.assertEqual(result.returncode == 0, success, result.stderr)
        return result.stdout if success else result.stderr

    def call(self, *args, **kwargs):
        output = self.command(*args, **kwargs)
        return json.loads(output) if kwargs.get("success", True) else output

    def local_connection(self):
        directory = self.home / ".config/magicmtn/local"
        directory.mkdir()
        self.env["MAGICMTN_CONFIG_DIRECTORY"] = str(directory.parent)
        self.env.pop("MAGICMTN_LOCAL_DIRECTORY", None)
        connection = directory / "connection.json"
        connection.write_text(json.dumps({"url": self.origin, "token": "fixture-session"}))
        connection.chmod(0o600)
        return connection

    def test_workspace_actions_and_inference_payloads(self):
        for client in ("pi", "opencode"):
            path = f"/v1/{client}/workspaces"
            self.call(client, "list")
            self.assertEqual(self.server.calls[-1], ("GET", path, None))
            self.call(client, "status", self.workspace)
            self.assertEqual(self.server.calls[-1], ("GET", f"{path}/{self.workspace}/session", None))
            for action in ("stop", "restart", "terminate"):
                self.call(client, action, self.workspace)
                self.assertEqual(self.server.calls[-1], ("POST", f"{path}/{self.workspace}/{action}", {}))
            self.call(client, "inference", "--model", self.model)
            self.assertEqual(self.server.calls[-1], ("POST", f"/v1/{client}/inference", {"model_id": self.model}))
            self.call(client, "connections")
            self.assertEqual(self.server.calls[-1][1], "/v1/gateway-inference-connections")
            self.call(client, "disconnect", self.connection)
            self.assertEqual(self.server.calls[-1], ("POST", f"/v1/gateway-inference-connections/{self.connection}/revoke", {}))

    def test_creation_preserves_explicit_identity_and_selection(self):
        for client, flag in (("pi", "--pi-connection"), ("opencode", "--connection")):
            for selection in (("--model", self.model), (flag, self.connection)):
                key = str(uuid.uuid4())
                response = self.call(client, "create", *selection, "--idempotency-key", key)
                body = response["body"]
                self.assertEqual(body["idempotency_key"], key)
                self.assertEqual(body["model_id"], self.model if selection[0] == "--model" else None)
                field = "pi_connection_id" if client == "pi" else "connection_id"
                self.assertEqual(body[field], self.connection if selection[0] == flag else None)
        self.call("pi", "create", "--model", self.model, "--canonical-revision", "42",
                  "--sandbox-connection-id", self.connection)
        self.assertEqual(self.server.calls[-1][2]["canonical_revision"], 42)
        self.assertEqual(self.server.calls[-1][2]["sandbox_connection_id"], self.connection)

    def test_opencode_defaults_select_models_connections_and_account_scope(self):
        self.call("opencode", "defaults", "--model", self.other)
        self.assertEqual(self.call("opencode", "catalog")["defaults"]["model_id"], self.other)
        self.assertEqual(self.call("opencode", "create")["body"]["model_id"], self.other)
        self.call("opencode", "defaults", "--model", str(uuid.uuid4()), success=False)
        self.server.catalog["models"] = [{"id": self.model}]
        self.assertEqual(self.call("opencode", "catalog")["defaults"]["model_id"], self.model)
        self.call("opencode", "defaults", "--connection", self.connection)
        self.assertEqual(self.call("opencode", "create")["body"]["connection_id"], self.connection)
        self.server.connections[0]["revoked"] = True
        self.call("opencode", "defaults", "--connection", self.connection, success=False)
        self.server.catalog["scope"]["user_id"] = str(uuid.uuid4())
        self.assertIsNone(self.call("opencode", "catalog")["defaults"]["connection_id"])

    def test_connect_input_validation_and_extension_installation(self):
        self.call("opencode", "connect", input=json.dumps({"model": "fixture", "api_key": "fixture-key"}))
        self.assertEqual(self.server.calls[-1], ("POST", "/v1/gateway-inference-connections", {"model": "fixture", "api_key": "fixture-key"}))
        for value in ("not json", "x" * 32769):
            before = len(self.server.calls)
            self.call("opencode", "connect", input=value, success=False)
            self.assertEqual(len(self.server.calls), before)
        result = subprocess.run([self.binary, "--server-url", self.origin, "agents", "install", "opencode"],
                                env=self.env, capture_output=True, text=True, timeout=15)
        self.assertEqual(result.returncode, 0, result.stderr)
        directory = self.home / ".config/opencode/plugins/magicmtn"
        for name in ("index.js", "tui.js", "magic.js", "config.js", "package.json"):
            self.assertTrue((directory / name).is_file(), name)
        self.assertIn(self.binary, (directory / "config.js").read_text())

    def test_canonical_pi_installation_and_legacy_alias(self):
        self.env["PI_CODING_AGENT_DIR"] = str(self.home / "pi")
        for args in (("agents", "install", "pi"), ("pi", "install")):
            result = subprocess.run([self.binary, "--server-url", self.origin, *args],
                                    env=self.env, capture_output=True, text=True, timeout=15)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(self.server.calls[-1], ("POST", "/v1/agents/install", {"canonical": "pi"}))
        directory = self.home / "pi/extensions/magicmtn"
        for name in ("index.js", "workspace.js", "picker.js", "inference.js", "local.js", "package.json"):
            self.assertTrue((directory / name).is_file(), name)
        self.assertIn(self.binary, (directory / "index.js").read_text())

    def test_agent_install_requires_consent_and_pins_the_replaced_id(self):
        # Provide the SDK's installation_payload interface in the project interpreter.
        project = self.home / "project"
        sdk = project / "magicmtn"
        sdk.mkdir(parents=True)
        (sdk / "__init__.py").write_text("")
        (sdk / "agents.py").write_text(
            "def installation_payload(path):\n    return {'name': 'Reviewer', 'version': '1'}\n")
        python = project / ".venv/bin/python"
        python.parent.mkdir(parents=True)
        python.symlink_to(sys.executable)
        args = ("agents", "install", str(project))
        self.server.responses["/v1/code-agents"] = {"agents": []}
        self.server.responses["/v1/agents/install"] = {"id": self.workspace, "version": "1"}
        self.assertIn("cancelled", self.command(*args, input="\n"))
        self.assertEqual([method for method, _, _ in self.server.calls], ["GET"])
        self.assertIn("version 1", self.command(*args, input="yes\n"))
        self.assertEqual(self.server.calls[-1][2], {
            "definition": {"name": "Reviewer", "version": "1"}, "expected_agent_id": None, "create_only": True})
        existing = {"id": self.workspace, "name": "reviewer", "sdk": "python"}
        self.server.responses["/v1/code-agents"]["agents"].append(existing)
        self.assertIn("overwrite", self.command(*args, input="y\n"))
        self.assertEqual(self.server.calls[-1][2]["expected_agent_id"], self.workspace)
        self.assertFalse(self.server.calls[-1][2]["create_only"])
        existing["sdk"] = "pi"
        self.assertIn("canonical agent", self.command(*args, input="y\n", success=False))
        self.assertEqual(self.server.calls[-1][0], "GET")
        (sdk / "agents.py").write_text("raise RuntimeError('invalid project')\n")
        self.assertIn("invalid project", self.command(*args, success=False))

    def interactive(self, *args, answer=None):
        master, slave = pty.openpty()
        try:
            if answer:
                os.write(master, answer)
            result = subprocess.run([self.binary, "--server-url", self.origin, *args],
                                    env=self.env, stdin=slave, stdout=slave, stderr=slave, timeout=10)
            output = bytearray()
            while select.select([master], [], [], 0)[0]:
                output.extend(os.read(master, 8192))
            self.assertEqual(result.returncode, 0, output)
            return output.decode()
        finally:
            os.close(master)
            os.close(slave)

    def test_computer_list_compacts_only_terminal_output(self):
        running = {"id": "1a2b3c4d-1111-4111-8111-111111111111", "status": "running",
                   "notes": "my-dev", "template": "image:registry.example.test/team/canonical@sha256:abc",
                   "create_time_ms": int(time.time() * 1000) - 150_000, "created_at": "2026-12-01T01:02:03Z"}
        records = self.server.responses["/v1/sandboxes"] = [running]
        self.assertEqual(self.interactive("computer", "list").splitlines(), [
            "ID        STATE    NOTES   IMAGE      AGE",
            "1a2b3c4d  running  my-dev  canonical  2m",
        ])
        piped = self.command("computer", "list")
        self.assertEqual(self.command("computer", "list", "--format", "human"), piped)
        self.assertIn(running["id"], piped)
        self.assertIn("2026-12-01T01:02:03", piped)

        # Even a hidden computer can make an eight-character prefix ambiguous.
        records.append({"id": "1a2b3c4d-2222-4222-8222-222222222222", "status": "ended"})
        active = self.interactive("computer", "list")
        self.assertIn("1a2b3c4d-1  running", active)
        self.assertNotIn("ended", active)
        self.assertIn("1a2b3c4d-2  ended", self.interactive("computer", "list", "--all"))

    def test_computer_list_json_preserves_full_values_and_filters_by_status(self):
        running = {"id": self.workspace, "status": "running", "notes": "a note longer than the table cell",
                   "template": "image:registry.example.test/team/canonical@sha256:abc",
                   "created_at": "2026-12-01T01:02:03.123Z", "metadata": {"project": "example"}}
        ended = {"id": self.other, "status": "ended", "shutdown_reason": "expired"}
        self.server.responses["/v1/sandboxes"] = [ended, running]
        args = ("computer", "list", "--format", "json")
        self.assertEqual(self.call(*args), [running])
        self.assertEqual(json.loads(self.interactive(*args)), [running])
        self.assertEqual(self.call(*args, "--all"), [ended, running])
        self.server.responses["/v1/sandboxes"] = [ended]
        self.assertEqual(self.call(*args), [])

    def test_computer_show_terminal_details(self):
        prefix = self.workspace[:8]
        record = {"id": self.workspace, "status": "running", "notes": "my-dev",
                  "template": "image:registry.example.test/team/canonical:dev@sha256:abc",
                  "create_time_ms": int(time.time() * 1000) - 150_000,
                  "provider_id": "fixture-engine-123", "runtime_state": "ready",
                  "metadata": {"_magicmtn_connection": {"pin": {"name": "fixture-engine"}}}}
        self.server.responses[f"/v1/sandboxes/{prefix}"] = record
        args = ("computer", "show", prefix)
        self.assertEqual(self.interactive(*args).splitlines(), [
            f"ID      {self.workspace}",
            "Status  running",
            "Notes   my-dev",
            "Image   canonical:dev",
            "Age     2m",
        ])
        record.update(status="ended", notes="", template=None, create_time_ms=None,
                      runtime_error="disk full", shutdown_reason="runtime_missing")
        self.assertEqual(self.interactive(*args, "--format", "human").splitlines(), [
            f"ID         {self.workspace}",
            "Status     ended",
            "Error      disk full",
            "Shut down  runtime_missing",
        ])
        record.update(runtime_error=None, shutdown_reason="sandbox_ttl_expired")
        self.assertIn("Shut down  computer lifetime expired", self.interactive(*args))
        self.assertEqual(self.call(*args, "--format", "json")["shutdown_reason"], "sandbox_ttl_expired")
        record.update(status="failed", runtime_error=None, shutdown_reason=None,
                      failure_reason="image unavailable")
        self.assertIn("Error   image unavailable", self.interactive(*args))

    def test_computer_outputs_omit_provider_details(self):
        path = "/v1/sandboxes"
        record = {"id": self.workspace, "status": "running", "provider_id": "fixture-engine-123",
                  "runtime_error": "Fixture-Engine failed to start",
                  "metadata": {"project": "example", "provider": "fixture-engine",
                               "_magicmtn_provider": {"name": "fixture-engine"},
                               "_magicmtn_connection": {"pin": {"name": "fixture-engine"},
                                                        "connection_ref": "connection:self-fixture-engine"}}}
        self.server.responses[path] = [record]
        self.server.responses[f"{path}/{self.workspace}"] = record
        expected = {"id": self.workspace, "status": "running", "metadata": {"project": "example"},
                    "runtime_error": "[provider] failed to start"}
        show = ("computer", "show", self.workspace)
        for output in (self.command, self.interactive):
            self.assertEqual(json.loads(output(*show, "--format", "json")), expected)
            self.assertEqual(json.loads(output("computer", "list", "--format", "json")), [expected])
            details = output(*show)
            self.assertNotIn("fixture-engine", details.lower())
            self.assertNotIn("provider_id", details)
            self.assertIn("failed to start", details)

    def test_terminal_confirmation_precedes_termination(self):
        path = "/v1/sandboxes"
        route = f"{path}/{self.workspace}/terminate"
        self.server.responses[path] = {"id": self.workspace}
        self.server.responses[route] = {"id": self.workspace, "status": "ended"}
        self.assertIn(f"Computer {self.workspace} created", self.interactive("computer", "new", "--image", "example:1"))
        terminate = ("computer", "terminate", self.workspace)
        self.assertIn("Termination cancelled", self.interactive(*terminate, answer=b"\n"))
        self.assertNotIn(route, [call[1] for call in self.server.calls])
        self.assertIn(f"Terminated computer {self.workspace}", self.interactive(*terminate, answer=b"yes\n"))
        self.assertEqual(self.server.calls[-1][:2], ("POST", route))

    def test_local_dashboard_rejects_untrusted_links_and_server_addresses(self):
        self.assertIn("Usage", self.command())
        self.assertIn("password recovery requires", self.command("login", "--recover", "dev@example.test", success=False))
        self.assertIn("secret bindings require", self.command("computer", "new", "--model", self.model,
                                                             "--secret-binding", "demo", success=False))
        connection = self.local_connection()
        self.server.responses["/dashboard/login"] = {"url": "http://example.test/login"}
        self.assertIn("invalid local dashboard link", self.command("login", local=True, success=False))
        self.server.responses["/dashboard/login"] = {"url": self.origin + "login"}
        self.assertEqual(self.command("login", local=True).strip(), self.origin + "login")
        connection.write_text(json.dumps({"url": "https://example.test", "token": "fixture-session"}))
        self.assertIn("loopback", self.command("computer", "list", local=True, success=False))

    def test_computer_launch_filters_and_termination(self):
        path = "/v1/sandboxes"
        machine = {"id": self.workspace, "status": "running", "template": "image:example:1",
                   "notes": "a long note that should be truncated", "runtime_state": "ready",
                   "created_at": "2026-12-01T01:02:03.123Z"}
        self.server.responses[path] = self.server.responses[path + "/managed"] = machine
        launch = ("computer", "new")
        for invalid in [("--ram", "0"), ("--disk", "10..5"), ("--notes", "note")]:
            self.command(*launch, *invalid, success=False)
        self.assertEqual(self.server.calls, [])
        self.assertEqual(self.command(*launch, "--image", "example:1", "--provider", "fixture",
                                     "--secret-binding", "alpha", "--restricted", "--packages", "npm,pypi",
                                     "--vcpu", "2..4", "--ram", "any").strip(), self.workspace)
        body = self.server.calls[-1][2]
        self.assertEqual(body["secret_binding"], "alpha")
        self.assertEqual(body["network"], {"internet": "restricted", "packages": ["npm", "pypi"]})
        self.assertEqual(body["filters"], {"vcpu": [2, 4], "ram": "any", "disk": 10, "os": "linux"})
        for flag, field, value in [("--model", "model_id", self.model),
                                   ("--pi-connection", "pi_connection_id", self.connection)]:
            self.command(*launch, flag, value, "--unrestricted")
            _, route, body = self.server.calls[-1]
            self.assertEqual(route, path + "/managed")
            self.assertEqual(body[field], value)
            self.assertEqual(body["network"], {"internet": "unrestricted"})
        self.server.responses[path] = [machine, {"id": self.other, "status": "ended"}]
        listing = self.command("computer", "list")
        self.assertIn(self.workspace, listing)
        self.assertIn("...", listing)
        self.assertNotIn(self.other, listing)
        self.assertIn(self.other, self.command("computer", "list", "--all"))
        route = f"{path}/{self.workspace}"
        self.server.responses[route] = machine
        self.assertEqual(self.call("computer", "show", self.workspace, "--format", "json"), machine)
        self.assertIn("ready", self.command("computer", "show", self.workspace))
        self.assertIn("expected a computer ID", self.command("computer", "show", "bad/id", success=False))
        self.server.responses[route + "/exec"] = {"exit_code": 0, "timed_out": True}
        self.assertIn("timed out", self.command("computer", "exec", self.workspace, "pwd", success=False))
        self.server.responses[route + "/terminate"] = machine
        self.assertIn("--yes", self.command("computer", "terminate", self.workspace, input="", success=False))
        self.assertEqual(self.command("computer", "terminate", self.workspace, "--yes").strip(), self.workspace)

    def test_mcp_validates_frames_and_redacts_connection_snapshots(self):
        record = {"id": self.workspace, "status": "running", "metadata": {"internal": "fixture-private"}}
        path = "/v1/sandboxes"
        self.server.responses.update({path: [record], path + "/managed": record,
                                      path + "/abc": record, path + "/abc/terminate": record,
                                      path + "/abc/exec": {"exit_code": 0, "timed_out": True}})
        tools = self.call("mcp", "tools")
        self.assertIn("sandbox_create", [tool["name"] for tool in tools])
        for tool in tools:
            self.assertIn("computer", tool["description"].lower())
            self.assertNotIn("sandbox", tool["description"].lower())
        for name, arguments in [("sandbox_list", {}), ("sandbox_show", {"id": "abc"}),
                                ("sandbox_terminate", {"id": "abc"}),
                                ("sandbox_create", {"network": {"internet": "restricted"}})]:
            result = self.call("mcp", "call", name, input=json.dumps(arguments))
            self.assertFalse(result["isError"], result)
            self.assertNotIn("fixture-private", str(result))
            self.assertIn(self.workspace, result["content"][0]["text"])
        self.assertEqual(self.server.calls[-1][2]["network"], {"internet": "restricted"})
        frames = ["bad json", "{}", '{"jsonrpc":"2.0","method":"notifications/initialized"}']
        for identifier, (method, params) in enumerate([
            ("initialize", {}), ("ping", {}), ("unknown", {}), ("tools/call", {}),
            ("tools/call", {"name": "sandbox_show"}),
            ("tools/call", {"name": "sandbox_create", "arguments": {"network": {}}}),
            ("tools/call", {"name": "sandbox_exec", "arguments": {"id": "abc", "command": "pwd"}}),
        ]):
            frames.append(json.dumps({"jsonrpc": "2.0", "method": method, "params": params, "id": identifier}))
        replies = [json.loads(line) for line in self.command("mcp", "serve", input="\n".join(frames)).splitlines()]
        self.assertEqual([r["id"] for r in replies], [None, None, *range(7)])
        self.assertEqual([replies[i]["error"]["code"] for i in (0, 1, 4, 5)], [-32700, -32600, -32601, -32602])
        self.assertEqual(replies[2]["result"]["protocolVersion"], "2025-11-25")
        self.assertEqual(replies[3]["result"], {})
        self.assertTrue(all(reply["result"]["isError"] for reply in replies[-3:]))
        for args in [("serve",), ("call", "sandbox_list")]:
            self.assertIn("too large" if args[0] == "call" else "exceeds",
                          self.command("mcp", *args, input=" " * (2**20 + 1), success=False))

    def test_local_pi_and_mcp_use_the_private_connection(self):
        connection = self.local_connection()
        self.call("pi", "catalog", "--refresh", local=True)
        self.assertEqual(self.server.calls[-1][:2], ("POST", "/v1/pi/catalog/refresh"))
        self.call("pi", "defaults", "--model", self.model, local=True)
        self.assertEqual(self.server.calls[-1][2], {"model_id": self.model})
        self.call("pi", "local-create", "--provider", "fixture", "--model", self.model,
                  "--idempotency-key", self.workspace, local=True)
        self.assertEqual(self.server.calls[-1][2], {"provider": "fixture", "model_id": self.model,
                                                   "idempotency_key": self.workspace})
        self.call("pi", "list", local=True)
        self.assertEqual(self.server.calls[-1][1], "/v1/pi/workspaces")
        for action in ("stop", "restart", "terminate", "status"):
            self.call("pi", action, self.workspace, local=True)
            suffix = "session" if action == "status" else action
            self.assertEqual(self.server.calls[-1][1], f"/v1/pi/workspaces/{self.workspace}/{suffix}")
        self.command("pi", "connections", local=True, success=False)
        self.command("pi", "local-create", "--provider", "fixture", success=False)
        self.command("opencode", "list", local=True, success=False)
        self.command("computer", "new", "--model", self.model, local=True, success=False)
        self.call("mcp", "call", "sandbox_create", input='{"image":"example:1"}', local=True)
        self.assertEqual(self.server.calls[-1][2]["template"], "image:example:1")
        self.call("mcp", "call", "sandbox_exec", input='{"id":"abc","command":"pwd"}', local=True)
        self.assertEqual(self.server.calls[-1][1], "/v1/sandboxes/abc/exec")
        connection.chmod(0o644)
        self.assertIn("private", self.command("pi", "list", local=True, success=False))

    def test_catalog_revision_follows_authenticated_account(self):
        self.server.responses["/auth/me"] = {"display_name": "Test", "email": "test@example.test"}
        self.server.revision = "a" * 64
        for client in ("opencode", "pi"):
            self.assertEqual(self.call(client, "account")["catalog_revision"], self.server.revision)
        self.assertEqual(self.call("pi", "catalog")["catalog_revision"], self.server.revision)
        self.server.revision = None
        self.server.catalog["models_revision"] = "b" * 64
        self.assertIn("checksum", self.command("pi", "catalog", success=False))
        self.server.responses["/auth/me"] = {}
        self.assertIn("missing", self.command("pi", "account", success=False))
        self.server.status["/auth/me"] = 503
        self.assertIn("503", self.command("pi", "account", success=False))
        self.assertEqual(self.call("pi", "report-error", "--operation", "attach"), {"reported": True})
        self.command("opencode", "attach", self.workspace, input="", success=False)

    def test_uninstall_checks_live_connections_before_removing_release(self):
        root = self.home / ".config/magicmtn"
        release = self.provider_release(root, ["TOKEN"])
        self.assertIn("fixture 1.0.0", self.command("provider", "list"))
        self.assertEqual(self.call("provider", "list", "--format", "json")[0]["package"]["name"], "fixture")
        (root / "local-connections.json").write_text(json.dumps({self.origin: self.connection}))
        machine = {"status": "running", "metadata": {"_magicmtn_connection": {
            "connection_id": self.connection, "pin": {"name": "fixture"}}}}
        self.server.responses["/v1/sandboxes"] = [machine]
        args = ("provider", "uninstall", "fixture")
        self.assertIn("still required by a local computer", self.command(*args, success=False))
        self.assertTrue(release.exists())
        machine["status"] = "ended"
        self.assertIn("Uninstalled fixture", self.command(*args))
        self.assertFalse(release.exists())
        self.assertIn("not installed", self.command(*args))
        self.command("provider", "uninstall", "../fixture", success=False)

    def provider_release(self, root, fields):
        release = root / "providers/fixture/1.0.0"
        release.mkdir(parents=True, exist_ok=True)
        (release.parent / "active").write_text("1.0.0")
        (release / "provider").write_bytes(b"fixture")
        pin = {"name": "fixture", "version": "1.0.0", "sha256": hashlib.sha256(b"fixture").hexdigest()}
        package = {**pin, "protocol_version": 2, "os": "macos" if sys.platform == "darwin" else "linux",
                   "arch": "aarch64" if platform.machine() == "arm64" else platform.machine()}
        (release / "package.json").write_text(json.dumps(package))
        (release / "registry-origin.json").write_text(json.dumps(
            {"pin": pin, "registry": "fixture", "archive_sha256": "a" * 64}))
        manifest = {"manifest_version": 1, "provider_version": "1.0.0", "credential": {"fields": fields},
                    "capabilities": {"inference_tasks": [], "sandbox_operations": [], "editable_surfaces": [],
                                     "observe": False, "evaluate": False, "deploy": False}}
        (release / "manifest.json").write_text(json.dumps(manifest))
        return release

    def test_provider_options_and_credentials_are_checked_before_submission(self):
        root = self.local_connection().parent.parent
        args = ("provider", "configure", "fixture")
        self.provider_release(root, ["TOKEN"])
        self.command(*args, success=False)
        self.command("provider", "verify", "fixture", success=False)
        self.command("provider", "verify", "Invalid", local=True, success=False)
        secret = ("--secret-string", '{"TOKEN":"fixture"}')
        for extra, expected in [((), "provide a JSON"), (("--secret-string", "{"), "invalid provider"),
                                (("--secret-string", "x" * 65537), "size limit"),
                                ((*secret, "--option", "key"), "KEY=VALUE"),
                                ((*secret, "--option", "k=v", "--option", "k=w"), "duplicate"),
                                ((*secret, "--option", "k=v"), "no setup options")]:
            self.assertIn(expected, self.command(*args, *extra, local=True, success=False))
        self.assertEqual(self.server.calls, [])
        self.command(*args, *secret, local=True)
        path = "/v1/providers/fixture/configure"
        self.assertEqual(self.server.calls[-1], ("PUT", path, {"credential": {"TOKEN": "fixture"}, "options": {}}))
        self.server.status[path] = 400
        self.assertIn("configuration failed", self.command(*args, *secret, local=True, success=False))
        self.server.status.clear()
        self.provider_release(root, [])
        self.command(*args, local=True)
        self.assertEqual(self.server.calls[-1][2]["credential"], {})

    def test_image_inventory_and_local_oci_registration(self):
        self.server.responses["/v1/images"] = {"images": [{"status": "disabled"}, {"status": "enabled"}]}
        self.assertEqual(self.call("images", "list", "--format", "json")["images"], [{"status": "enabled"}])
        self.local_connection()
        registry = f"127.0.0.1:{self.server.server_port}"
        def publish(architecture):
            config = {"os": "linux", "architecture": architecture}
            digest = "sha256:" + hashlib.sha256(json.dumps(config).encode()).hexdigest()
            self.server.responses[f"/v2/test/blobs/{digest}"] = config
            self.server.responses["/v2/test/manifests/latest"] = {"config": {"digest": digest}}

        args = ("images", "add", "fixture", "--from", f"{registry}/test:latest")
        publish("unsupported")
        self.assertIn("no supported", self.command(*args, local=True, success=False))
        publish("amd64")
        self.assertIn("Registered fixture", self.command(*args, local=True))
        self.assertIn("fixture", self.command("images", "list", local=True))
        self.command("images", "add", "fixture", "--from", "unversioned", local=True, success=False)
        self.assertIn("Mode: Local", self.command("whoami", local=True))
        self.assertIn("stopped", self.command("server", "stop", local=True, success=False))
