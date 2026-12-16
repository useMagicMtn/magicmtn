"""Exercise private registry downloads with an isolated CA and provider store."""
import functools
import hashlib
import http.server
import io
import json
import os
from pathlib import Path
import platform
import shutil
import ssl
import subprocess
import sys
import tarfile
import tempfile
import threading
import unittest


def registry_files(root):
    system = "macos" if sys.platform == "darwin" else "linux"
    arch = "aarch64" if platform.machine() == "arm64" else platform.machine()
    target = f"{system}-{arch}"
    manifest = {"manifest_version": 1, "provider_version": "1.0.0", "capabilities": {
        "inference_tasks": [], "sandbox_operations": [], "editable_surfaces": [],
        "observe": False, "evaluate": False, "deploy": False}}
    response = json.dumps({"id": 1, "protocol_version": 1, "provider": "internal",
                           "outcome": {"ok": {"kind": "description", "value": manifest}}})
    executable = f"#!/bin/sh\nread -r frame\necho '{response}'\nread -r frame\n".encode()
    package = {"name": "internal", "version": "1.0.0", "protocol_version": 1,
               "os": system, "arch": arch, "sha256": hashlib.sha256(executable).hexdigest()}
    archive = root / "team/providers/internal/1.0.0" / f"{target}.tar.gz"
    archive.parent.mkdir(parents=True)
    with tarfile.open(archive, "w:gz") as tar:
        for name, data in [("package.json", json.dumps(package).encode()),
                           ("provider", executable), ("LICENSE", b"fixture")]:
            info = tarfile.TarInfo(name)
            info.size = len(data)
            info.mode = 0o755 if name == "provider" else 0o644
            tar.addfile(info, io.BytesIO(data))
    artifact = {"sha256": hashlib.sha256(archive.read_bytes()).hexdigest(),
                "executable_sha256": package["sha256"]}
    entry = {"name": "internal", "version": "1.0.0", "description": "Test",
             "platforms": {target: artifact}}
    (root / "team/index.json").write_text(json.dumps({"schema_version": 1, "providers": [entry]}))
    return archive


def tls_context(directory):
    (directory / "extensions").write_text("subjectAltName=IP:127.0.0.1\nbasicConstraints=CA:FALSE\n")
    for args in (
        ["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", "ca.key", "-out", "ca.pem",
         "-days", "1", "-subj", "/CN=Test CA", "-addext", "basicConstraints=critical,CA:TRUE"],
        ["req", "-newkey", "rsa:2048", "-nodes", "-keyout", "host.key", "-out", "host.csr",
         "-subj", "/CN=localhost"],
        ["x509", "-req", "-in", "host.csr", "-CA", "ca.pem", "-CAkey", "ca.key", "-CAcreateserial",
         "-out", "host.pem", "-days", "1", "-extfile", "extensions"],
    ):
        subprocess.run(["openssl", *args], cwd=directory, check=True, capture_output=True)
    context = ssl.create_default_context(ssl.Purpose.CLIENT_AUTH)
    context.minimum_version = ssl.TLSVersion.TLSv1_2
    context.load_cert_chain(directory / "host.pem", directory / "host.key")
    return context


@unittest.skipUnless(os.getenv("MAGICMTN_TEST_MAGIC") and shutil.which("openssl"),
                     "requires a built magic executable and openssl")
class ProviderRegistryTest(unittest.TestCase):
    def test_private_install_verifies_the_archive_and_records_its_origin(self):
        binary = Path(os.environ["MAGICMTN_TEST_MAGIC"]).resolve()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            archive = registry_files(root / "site")
            handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=root / "site")
            with http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler) as server:
                server.socket = tls_context(root).wrap_socket(server.socket, server_side=True)
                origin = f"https://127.0.0.1:{server.server_port}/team"
                env = dict(os.environ, HOME=directory, MAGIC_NO_INSTALL_ANALYTICS="1",
                           MAGICMTN_CONFIG_DIRECTORY=str(root / "config"),
                           MAGICMTN_PROVIDER_REGISTRY_URL=origin + "/",
                           MAGICMTN_PROVIDER_REGISTRY_CA_FILE=str(root / "ca.pem"),
                           NO_PROXY="127.0.0.1", no_proxy="127.0.0.1")
                command = [binary, "provider", "install", "internal"]
                receipt = root / "config/providers/internal/1.0.0/registry-origin.json"
                thread = threading.Thread(target=server.serve_forever, daemon=True)
                thread.start()
                try:
                    original = archive.read_bytes()
                    archive.write_bytes(original + b"unexpected bytes")
                    result = subprocess.run(command, env=env, text=True, capture_output=True, timeout=20)
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn("SHA-256", result.stderr)
                    self.assertFalse(receipt.exists())
                    archive.write_bytes(original)
                    result = subprocess.run(command, env=env, text=True, capture_output=True, timeout=20)
                    self.assertEqual(result.returncode, 0, result.stderr)
                    record = json.loads(receipt.read_text())
                    self.assertEqual(record["registry"], origin)
                    self.assertEqual(record["archive_sha256"], hashlib.sha256(original).hexdigest())
                finally:
                    server.shutdown()
                    thread.join()
