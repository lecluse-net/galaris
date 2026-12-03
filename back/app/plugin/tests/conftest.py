from pathlib import Path

import pytest
import pytest_asyncio

from plugins.sample import __file__ as samples_package


@pytest.fixture
def preview_sample_source(tmp_path: Path) -> Path:
    source = tmp_path / "sample-preview"
    (source / "backend").mkdir(parents=True)
    sample = Path(samples_package).with_name("preview")
    (source / "manifest.json").write_bytes((sample / "manifest.json").read_bytes())
    module = Path("/opt/galaris/samples/preview-note.wasm")
    (source / "backend/sample.preview.wasm").write_bytes(module.read_bytes())
    return source


@pytest_asyncio.fixture
async def remote_catalogue_tls(tmp_path):
    from contextlib import AsyncExitStack
    from datetime import datetime, timedelta, timezone
    from ipaddress import ip_address
    import ssl

    from aiohttp.test_utils import TestServer
    from cryptography import x509
    from cryptography.hazmat.primitives import hashes, serialization
    from cryptography.hazmat.primitives.asymmetric import ec
    from cryptography.x509.oid import ExtendedKeyUsageOID, NameOID

    now = datetime.now(timezone.utc)
    issuer = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "Synthetic catalogue CA")])
    ca_key = ec.generate_private_key(ec.SECP256R1())
    server_key = ec.generate_private_key(ec.SECP256R1())

    def certificate(name, key):
        return (x509.CertificateBuilder().subject_name(name).issuer_name(issuer)
                .public_key(key.public_key()).serial_number(x509.random_serial_number())
                .not_valid_before(now - timedelta(days=1)).not_valid_after(now + timedelta(days=1)))

    ca = (certificate(issuer, ca_key).add_extension(x509.BasicConstraints(ca=True, path_length=0), critical=True)
          .sign(ca_key, hashes.SHA256()))
    host = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "Synthetic catalogue")])
    signed_host = (certificate(host, server_key)
                   .add_extension(x509.SubjectAlternativeName([x509.IPAddress(ip_address("127.0.0.1"))]), critical=False)
                   .add_extension(x509.ExtendedKeyUsage([ExtendedKeyUsageOID.SERVER_AUTH]), critical=False)
                   .sign(ca_key, hashes.SHA256()))
    ca_file = tmp_path / "ca.pem"
    host_file = tmp_path / "host.pem"
    key_file = tmp_path / "host.key"
    ca_file.write_bytes(ca.public_bytes(serialization.Encoding.PEM))
    host_file.write_bytes(signed_host.public_bytes(serialization.Encoding.PEM))
    key_file.write_bytes(server_key.private_bytes(
        serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8, serialization.NoEncryption(),
    ))
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(host_file, key_file)
    async with AsyncExitStack() as stack:
        async def serve(upstream):
            server = TestServer(upstream, scheme="https")
            stack.push_async_callback(server.close)
            await server.start_server(ssl=tls)
            return str(server.make_url("/plugins/"))

        yield serve, ca_file
