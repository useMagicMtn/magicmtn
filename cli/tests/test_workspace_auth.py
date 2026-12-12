"""Exercise a real HTTPS workspace, CLI and isolated OIDC issuer."""
import base64
import hashlib
import http.cookiejar
import http.server
import json
import os
from pathlib import Path
import secrets
import socket
import ssl
import subprocess
import tempfile
import threading
import time
import unittest
import urllib.error
import urllib.parse
import urllib.request
import uuid


def encode(value):
    if isinstance(value, dict):
        value = json.dumps(value).encode()
    return base64.urlsafe_b64encode(value).rstrip(b"=").decode()


def port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


class Issuer(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, value):
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(json.dumps(value).encode())))
        self.end_headers()
        self.wfile.write(json.dumps(value).encode())

    def do_GET(self):
        issuer = self.server.issuer
        if self.path == "/keys":
            return self.reply({"keys": [self.server.jwk]})
        if self.path.startswith("/authorize?"):
            query = urllib.parse.parse_qs(urllib.parse.urlsplit(self.path).query)
            self.server.nonce = query["nonce"][0]
            self.server.challenge = query["code_challenge"][0]
            self.send_response(302)
            self.send_header("Location", self.server.callback + "?" + urllib.parse.urlencode(
                {"code": self.server.code, "state": query["state"][0]}))
            self.end_headers()
            return
        self.reply({
            "issuer": issuer,
            "authorization_endpoint": issuer + "/authorize",
            "token_endpoint": issuer + "/token",
            "jwks_uri": issuer + "/keys",
            "response_types_supported": ["code"],
            "subject_types_supported": ["public"],
            "id_token_signing_alg_values_supported": ["RS256"],
        })

    def do_POST(self):
        body = urllib.parse.parse_qs(self.rfile.read(int(self.headers["Content-Length"])))
        verifier = body[b"code_verifier"][0]
        if (body[b"code"][0].decode() != self.server.code or
                encode(hashlib.sha256(verifier).digest()) != self.server.challenge):
            return self.send_error(400)
        now = int(time.time())
        header = encode({"alg": "RS256", "kid": "test"})
        claims = encode({
            "sub": "user", "iss": self.server.issuer, "aud": "workspace",
            "exp": now + 120, "iat": now, "nonce": self.server.nonce,
            "email": "operator@example.test", "email_verified": True,
            "groups": self.server.groups,
        })
        signed = header + "." + claims
        signature = subprocess.check_output(
            ["openssl", "dgst", "-sha256", "-sign", self.server.key], input=signed.encode())
        self.reply({"access_token": secrets.token_urlsafe(), "token_type": "Bearer",
                    "id_token": signed + "." + encode(signature)})


@unittest.skipUnless(os.getenv("DATABASE_URL") and os.getenv("MAGICMTN_TEST_MAGIC"),
                     "requires PostgreSQL and a compiled CLI")
class Workspace(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = root = Path(tmp.name)
        self.magic = os.environ["MAGICMTN_TEST_MAGIC"]
        database = "workspace_" + uuid.uuid4().hex
        url = os.environ["DATABASE_URL"]
        subprocess.run(["createdb", "--maintenance-db", url, database], check=True)
        self.addCleanup(subprocess.run, ["dropdb", "--maintenance-db", url, database], check=True)
        (root / "db").write_text(urllib.parse.urlsplit(url)._replace(path="/" + database).geturl())
        self.key = root / "key.pem"
        self.cert = root / "cert.pem"
        subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes",
                        "-subj", "/CN=127.0.0.1", "-addext", "basicConstraints=critical,CA:FALSE",
                        "-addext", "subjectAltName=IP:127.0.0.1", "-days", "1",
                        "-keyout", self.key, "-out", self.cert],
                       check=True, stderr=subprocess.DEVNULL)
        # Keep the dashboard port reserved while Caddy and the issuer bind.
        self.dashboard = socket.socket()
        self.addCleanup(self.dashboard.close)
        self.dashboard.bind(("127.0.0.1", 0))
        self.ui = self.dashboard.getsockname()[1]
        self.origin = f"https://127.0.0.1:{port()}"
        self.config = root / "auth.toml"
        self.config.write_text(f'origin="{self.origin}"\ndatabase_url_file="{root}/db"\n')
        for command in ("open", "xdg-open"):
            stub = root / command
            stub.write_text("#!/bin/sh\nexit 0\n")
            stub.chmod(0o700)
        self.env = dict(HOME=str(root), PATH=str(root) + os.pathsep + os.environ["PATH"],
                        MAGIC_NO_INSTALL_ANALYTICS="1", MAGICMTN_CA_CERT=str(self.cert))
        self.env.update({k: v for k, v in os.environ.items() if k.startswith("LLVM_PROFILE")})
        self.remote = dict(self.env, HOME=str(root / "client"))
        caddy = root / "Caddyfile"
        caddy.write_text("{\n admin off\n auto_https off\n}\n" + self.origin +
                         f" {{\n bind 127.0.0.1\n tls {self.cert} {self.key}\n"
                         f" reverse_proxy 127.0.0.1:{self.ui}\n}}\n")
        self.spawn(["caddy", "run", "--config", caddy], self.env)
        self.browser = urllib.request.build_opener(
            urllib.request.ProxyHandler({}), urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()),
            urllib.request.HTTPSHandler(context=ssl.create_default_context(cafile=str(self.cert))))

    def spawn(self, args, env):
        process = subprocess.Popen(args, env=env, stdout=subprocess.PIPE, text=True)
        def stop():
            if process.poll() is None:
                process.terminate()
                process.wait(timeout=10)
            process.stdout.close()
        self.addCleanup(stop)
        return process

    def start(self):
        self.dashboard.close()
        self.server = self.spawn([self.magic, "server", "start", "--bind", "127.0.0.1:0",
                                  "--ui-bind", f"127.0.0.1:{self.ui}", "--auth-config", self.config], self.env)
        for _ in range(200):
            self.assertIsNone(self.server.poll())
            try:
                return json.loads(self.request("/auth/config"))
            except urllib.error.HTTPError as error:
                error.close()
                time.sleep(.05)
            except OSError:
                time.sleep(.05)
        self.fail("server startup timed out")

    def request(self, path, data=None):
        request = urllib.request.Request(self.origin + path, json.dumps(data).encode() if data else None,
                                         headers={"Content-Type": "application/json"})
        if data:
            request.add_header("Origin", self.origin)
        with self.browser.open(request, timeout=10) as response:
            return response.read()

    def cli(self, *args, remote=False):
        prefix = [self.magic, "--server-url", self.origin] if remote else [self.magic]
        return subprocess.check_output([*prefix, *args], env=self.remote if remote else self.env,
                                       text=True, timeout=15).strip()

    def test_local_accounts(self):
        self.assertFalse(self.start()["oidc"])
        setup = self.cli("login")
        self.assertTrue(setup.startswith(self.origin + "/auth/enroll#"))
        self.request("/auth/enroll", {"token": setup.split("#")[1], "email": "owner@example.test",
                                      "password": secrets.token_urlsafe()})
        self.assertIn(b"Account", self.request("/"))
        self.assertIn(b"Manage access", self.request("/auth/account"))
        login = self.spawn([self.magic, "--server-url", self.origin, "login"], self.remote)
        login.stdout.readline()
        url = login.stdout.readline().strip()
        self.assertTrue(url.startswith(self.origin + "/auth/desktop?"))
        self.assertIn(b"Approve CLI", self.request(url[len(self.origin):]))
        request_id = urllib.parse.parse_qs(urllib.parse.urlsplit(url).query)["request"][0]
        self.request("/auth/desktop/approve", {"id": request_id})
        self.assertEqual(login.wait(timeout=10), 0)
        self.assertIn("owner@example.test", self.cli("whoami", remote=True))
        self.cli("computer", "list", remote=True)
        self.cli("images", "list", remote=True)
        self.cli("logout", remote=True)
        self.assertTrue(self.cli("--local", "login", "--recover", "owner@example.test")
                        .startswith(self.origin + "/auth/enroll#"))
        self.cli("logout")
        self.cli("server", "stop")
        self.server.wait(timeout=10)
        result = subprocess.run([self.magic, "server", "start"], env=self.env,
                                capture_output=True, timeout=10, text=True)
        self.assertIn("requires --auth-config", result.stderr)

    def test_oidc(self):
        issuer = http.server.HTTPServer(("127.0.0.1", 0), Issuer)
        issuer.issuer = f"https://127.0.0.1:{issuer.server_port}"
        issuer.callback = self.origin + "/auth/callback"
        issuer.code = secrets.token_urlsafe()
        issuer.key = self.key
        issuer.groups = ["ops"]
        modulus = subprocess.check_output(["openssl", "rsa", "-in", self.key, "-noout", "-modulus"])
        issuer.jwk = {"kty": "RSA", "kid": "test", "alg": "RS256", "use": "sig",
                      "e": "AQAB", "n": encode(bytes.fromhex(modulus.decode().split("=")[1]))}
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.load_cert_chain(self.cert, self.key)
        issuer.socket = tls.wrap_socket(issuer.socket, server_side=True)
        threading.Thread(target=issuer.serve_forever, daemon=True).start()
        self.addCleanup(issuer.server_close)
        self.addCleanup(issuer.shutdown)
        secret = self.root / "secret"
        secret.write_text(secrets.token_urlsafe())
        with self.config.open("a") as file:
            file.write(f'[oidc]\nissuer="{issuer.issuer}"\nclient_id="workspace"\n'
                       f'client_secret_file="{secret}"\nca_certificate_file="{self.cert}"\n'
                       '[oidc.groups]\nops="admin"\n')
        self.assertTrue(self.start()["oidc"])
        challenge = json.loads(self.request("/auth/desktop/start", {"client": "cli"}))
        self.assertIn(b"Approve CLI", self.request("/auth/desktop?request=" + challenge["id"]))
        self.assertIn(b"Computers", self.request("/"))
        self.assertEqual(json.loads(self.request("/auth/me"))["role"], "admin")
        issuer.groups = ["unmapped"]
        with self.assertRaises(urllib.error.HTTPError) as denied:
            self.request("/auth/login")
        denied.exception.close()
        self.assertEqual(denied.exception.code, 403)
        with self.assertRaises(urllib.error.HTTPError) as revoked:
            self.request("/auth/me")
        revoked.exception.close()
        self.assertEqual(revoked.exception.code, 401)
        self.cli("server", "stop")
        self.server.wait(timeout=10)
