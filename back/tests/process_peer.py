"""TLS peer for the isolated Rust integration test. Never evaluate submitted code here."""

from datetime import datetime, timedelta, timezone
import json
import os
from pathlib import Path
import ssl
from threading import Lock

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import rsa
from cryptography.x509.oid import NameOID

from supervisor import RunnerServer, encode

STATE = Path(os.environ["TMPDIR"])


def tls():
    now = datetime.now(timezone.utc)
    ca = rsa.generate_private_key(public_exponent=65537, key_size=2048)
    key = rsa.generate_private_key(public_exponent=65537, key_size=2048)
    issuer = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "Synthetic Process CA")])
    builder = (x509.CertificateBuilder().issuer_name(issuer)
               .not_valid_before(now - timedelta(minutes=5)).not_valid_after(now + timedelta(hours=1)))
    root = (builder.subject_name(issuer).serial_number(1).public_key(ca.public_key())
            .add_extension(x509.BasicConstraints(ca=True, path_length=0), critical=True)
            .sign(ca, hashes.SHA256()))
    leaf = (builder.subject_name(x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "python-peer")]))
            .serial_number(2).public_key(key.public_key())
            .add_extension(x509.SubjectAlternativeName([x509.DNSName("python-peer")]), critical=False)
            .sign(ca, hashes.SHA256()))
    pem = serialization.Encoding.PEM
    (STATE / "leaf.pem").write_bytes(leaf.public_bytes(pem))
    (STATE / "key.pem").write_bytes(key.private_bytes(
        pem, serialization.PrivateFormat.PKCS8, serialization.NoEncryption()))
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(STATE / "leaf.pem", STATE / "key.pem")
    Path("/runner-public/ca.pem").write_bytes(root.public_bytes(pem))
    return context


class Peer:
    """Replace only the remote Docker host. The test driver relays the real sandbox's stdin/stdout."""

    def __init__(self):
        self.lock = Lock()

    def submit(self, identity, payload):
        with self.lock:
            request = STATE / f"{identity}.request"
            assert payload["handles"] == {} and payload["phase"] in ("activity", "calculation")
            if not request.exists():
                temporary = STATE / f"{identity}.part"
                temporary.write_bytes(encode(payload))
                temporary.replace(request)
                if os.environ.get("PROCESS_BROWSER_FIXTURE") == "1":
                    return self.observe(identity)
                # Simulate an unavailable response after admission. The server
                # must retry with the exact same invocation and input.
                raise OverflowError()
            assert request.read_bytes() == encode(payload)
            (STATE / f"{identity}.retried").touch()
            return self.observe(identity)

    def observe(self, identity):
        if (STATE / f"{identity}.cancelled").exists():
            return {"status": "cancelled", "stopped": True}
        result = STATE / f"{identity}.result"
        if result.exists():
            return {"status": "success", "stopped": True, **json.loads(result.read_bytes())}
        return {"status": "running", "stopped": False, "capability_call": None}

    def cancel(self, identity):
        marker = STATE / f"{identity}.stopping"
        if not marker.exists():
            marker.touch()
            return {"status": "running", "stopped": False}
        (STATE / f"{identity}.cancelled").touch()
        return self.observe(identity)


with RunnerServer(Peer(), "synthetic-process-integration-credential", tls()) as server:
    server.serve_forever()
