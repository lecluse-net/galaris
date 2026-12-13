"""Disposable SMTP relay with real TLS, NTLM and Kerberos for Auth tests."""

import base64
import email
import email.policy
import hmac
import os
from pathlib import Path
import re
import socketserver
import ssl
import subprocess
import threading
import time

import gssapi
import spnego


PUBLIC = Path("/smtp-artifacts")
PRIVATE = Path("/smtp-private")
USER = b"synthetic-relay"
PASSWORD = b"synthetic:relay@password"
CHALLENGE = b"<synthetic-smtp-challenge@relay>"
REALM = "GALARIS.TEST"
SERVICE_HOST = "smtp.fixture.test"


def run(*args, **kwargs):
    return subprocess.run(args, check=True, stdout=subprocess.DEVNULL, **kwargs)


def setup_tls():
    ca, ca_key = PUBLIC / "relay.crt", PRIVATE / "ca.key"
    cert, key, request = (PRIVATE / "server.crt", PRIVATE / "relay.key", PRIVATE / "server.csr")
    run(
        "openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
        "-subj", "/CN=Synthetic SMTP root", "-out", str(ca), "-keyout", str(ca_key), stderr=subprocess.DEVNULL,
    )
    run(
        "openssl", "req", "-new", "-newkey", "rsa:2048", "-nodes",
        "-subj", "/CN=smtp", "-addext", f"subjectAltName=DNS:smtp,DNS:{SERVICE_HOST}",
        "-out", str(request), "-keyout", str(key), stderr=subprocess.DEVNULL,
    )
    run(
        "openssl", "x509", "-req", "-in", str(request), "-CA", str(ca), "-CAkey", str(ca_key),
        "-set_serial", "1", "-days", "1", "-copy_extensions", "copy", "-out", str(cert), stderr=subprocess.DEVNULL,
    )
    ca.chmod(0o644)
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(cert, key)
    return context


def setup_kerberos():
    config = PUBLIC / "krb5.conf"
    config.write_text(f"""[libdefaults]
 default_realm = {REALM}
 dns_lookup_kdc = false
 dns_canonicalize_hostname = false
 rdns = false
[realms]
 {REALM} = {{
  kdc = smtp:1088
 }}
[domain_realm]
 .fixture.test = {REALM}
""")
    config.chmod(0o644)
    kdc_config = PRIVATE / "kdc.conf"
    kdc_config.write_text(f"""[kdcdefaults]
 kdc_listen = 1088
 kdc_tcp_listen = 1088
[realms]
 {REALM} = {{
  database_name = {PRIVATE}/principal
  key_stash_file = {PRIVATE}/stash
 }}
""")
    os.environ["KRB5_CONFIG"] = str(config)
    os.environ["KRB5_KDC_PROFILE"] = str(kdc_config)
    os.environ["KRB5_KTNAME"] = f"FILE:{PRIVATE}/server.keytab"
    # Keep the acceptor's replay protection on even though its root is read-only.
    os.environ["KRB5RCACHEDIR"] = str(PRIVATE)
    run("kdb5_util", "create", "-s", "-P", "synthetic-test-realm-only", "-r", REALM)
    for who, name in (("client", "relay-client"), ("server", f"smtp/{SERVICE_HOST}")):
        principal = f"{name}@{REALM}"
        run("kadmin.local", "-r", REALM, "-q", f"addprinc -randkey {principal}")
        run("kadmin.local", "-r", REALM, "-q", f"ktadd -k {PRIVATE}/{who}.keytab {principal}")
    kdc = subprocess.Popen(["krb5kdc", "-n", "-r", REALM])
    cache = PUBLIC / "client.ccache"
    for _ in range(10):
        result = subprocess.run(
            ["kinit", "-c", f"FILE:{cache}", "-k", "-t", str(PRIVATE / "client.keytab"), f"relay-client@{REALM}"],
            capture_output=True, timeout=5,
        )
        if result.returncode == 0:
            run("kvno", "-c", f"FILE:{cache}", f"smtp/{SERVICE_HOST}@{REALM}")
            os.chown(cache, 65534, 65534)
            cache.chmod(0o600)
            return kdc
        time.sleep(0.1)
    kdc.terminate()
    raise RuntimeError("Synthetic Kerberos client could not obtain a ticket")


def read_token(line):
    return b"" if line in (b"", b"=") else base64.b64decode(line, validate=True)


class Relay(socketserver.StreamRequestHandler):
    def reply(self, line):
        self.wfile.write(line + b"\r\n")

    def token(self):
        return read_token(self.rfile.readline().strip())

    def authenticate(self, mechanism, initial):
        send = self.reply
        if mechanism == b"PLAIN":
            if not initial:
                send(b"334 ")
            return (read_token(initial) if initial else self.token()) == b"\0" + USER + b"\0" + PASSWORD
        if mechanism == b"LOGIN":
            if not initial:
                send(b"334 VXNlcm5hbWU6")
            username = read_token(initial) if initial else self.token()
            send(b"334 UGFzc3dvcmQ6")
            return username == USER and self.token() == PASSWORD
        if mechanism == b"CRAM-MD5":
            send(b"334 " + base64.b64encode(CHALLENGE))
            return self.token() == USER + b" " + hmac.digest(PASSWORD, CHALLENGE, "md5").hex().encode()
        if mechanism == b"NTLM":
            context = spnego.server(protocol="ntlm")
            if not initial:
                send(b"334 ")
            initiator = read_token(initial) if initial else self.token()
            send(b"334 " + base64.b64encode(context.step(initiator)))
            context.step(self.token())
            return context.complete
        if mechanism == b"GSSAPI":
            context = gssapi.SecurityContext(usage="accept")
            if not initial:
                send(b"334 ")
            initiator = read_token(initial) if initial else self.token()
            mutual = context.step(initiator)
            if not context.complete or not mutual:
                print("GSSAPI fixture did not establish mutual authentication")
                return False
            send(b"334 " + base64.b64encode(mutual))
            if self.token() != b"":
                return False
            send(b"334 " + base64.b64encode(context.wrap(b"\x01\x00\x00\x00", encrypt=False).message))
            return context.unwrap(self.token()).message == b"\x01\x00\x00\x00"
        return False

    def handle(self):
        auth = None
        encrypted = self.server.implicit_tls
        recipient = b""
        try:
            # The health probe is allowed to close immediately after connecting.
            self.reply(b"220 fixture ESMTP")
        except OSError:
            return
        while raw := self.rfile.readline():
            parts = raw.strip().split()
            if not parts:
                continue
            command = parts[0].upper()
            if command == b"EHLO":
                extensions = []
                if self.server.starttls and not encrypted:
                    extensions.append(b"STARTTLS")
                if self.server.mechanisms and (not self.server.starttls or encrypted):
                    extensions.append(b"AUTH " + self.server.mechanisms)
                for line in [b"fixture", *extensions][:-1]:
                    self.reply(b"250-" + line)
                self.reply(b"250 " + ([b"fixture", *extensions][-1]))
            elif command == b"STARTTLS" and self.server.starttls and not encrypted:
                self.reply(b"220 Ready for TLS")
                self.rfile.close()
                self.wfile.close()
                self.request = self.server.context.wrap_socket(self.request, server_side=True)
                self.setup()
                encrypted = True
            elif command == b"AUTH" and len(parts) >= 2:
                mechanism = parts[1].upper()
                if mechanism not in self.server.mechanisms.split() or (self.server.starttls and not encrypted):
                    self.reply(b"504 Unsupported mechanism")
                    continue
                try:
                    accepted = self.authenticate(mechanism, parts[2] if len(parts) > 2 else b"")
                except (ValueError, gssapi.exceptions.GSSError, spnego.exceptions.SpnegoError) as error:
                    if mechanism == b"GSSAPI":
                        print(f"GSSAPI fixture refused a challenge: {type(error).__name__} {getattr(error, 'min_code', '')}")
                    accepted = False
                auth = mechanism if accepted else None
                self.reply(b"235 authenticated" if accepted else b"535 denied")
            elif command == b"RCPT":
                recipient = raw.partition(b":")[2].strip().strip(b"<>")
                if ((self.server.require_auth or b"check-auth@example.com" in raw) and auth is None
                    or self.server.starttls and not encrypted):
                    self.reply(b"530 authentication and transport security required")
                else:
                    self.reply(b"250 fixture")
            elif command in {b"HELO", b"MAIL"}:
                self.reply(b"250 fixture")
            elif command == b"DATA":
                self.reply(b"354 Send message")
                data = []
                for part in self.rfile:
                    if part == b".\r\n":
                        break
                    data.append(part)
                else:
                    return  # A disconnected client has not submitted a message.
                message = email.message_from_bytes(b"".join(data), policy=email.policy.default)
                body = message.get_content()
                print(f"RECEIVED {recipient.decode()} {(auth or b'none').decode()} {'tls' if encrypted else 'plain'}")
                match = re.search(r"https://app\.example\.com/user/invitation#([A-Za-z0-9_-]{43})", body)
                if match is not None:
                    print(f"INVITATION {match.group(1)}")
                    language = {
                        "Vous êtes invité à rejoindre Galaris": "fr",
                        "您受邀加入 Galaris": "zh",
                        "You’re invited to Galaris": "en",
                    }.get(str(message["Subject"]), "unknown")
                    print(f"INVITATION_LANGUAGE {recipient.decode()} {language}")
                self.reply(b"250 accepted")
            elif command == b"QUIT":
                self.reply(b"221 closing")
                return
            else:
                self.reply(b"500 unsupported")


class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True

    def __init__(self, port, context, mechanisms, starttls=False, implicit_tls=False, require_auth=False):
        self.context, self.mechanisms = context, mechanisms
        self.starttls, self.implicit_tls, self.require_auth = starttls, implicit_tls, require_auth
        super().__init__(("0.0.0.0", port), Relay)
        if implicit_tls:
            self.socket = context.wrap_socket(self.socket, server_side=True)


if __name__ == "__main__":
    tls = setup_tls()
    kdc = setup_kerberos()
    credentials = PRIVATE / "ntlm-users"
    credentials.write_text("SYNTHETIC:mail-user:sample-ntlm-credential\n")
    os.environ["NTLM_USER_FILE"] = str(credentials)
    servers = [
        Server(2525, tls, b"PLAIN"),
        Server(2526, tls, b""),  # Deliberately accepts unauthenticated messages.
        Server(2527, tls, b"CRAM-MD5", starttls=True, require_auth=True),
        Server(2528, tls, b"LOGIN", implicit_tls=True, require_auth=True),
        Server(2529, tls, b"NTLM", require_auth=True),
        Server(2530, tls, b"GSSAPI", require_auth=True),
        Server(2531, tls, b"GSSAPI", starttls=True, require_auth=True),
    ]
    try:
        for server in servers[1:]:
            threading.Thread(target=server.serve_forever, daemon=True).start()
        servers[0].serve_forever()
    finally:
        kdc.terminate()
