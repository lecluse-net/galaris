"""Verify Rust Web Push ciphertext with the Python reference image offline."""

import base64
import json
import sys

import http_ece
from cryptography.hazmat.primitives.asymmetric import ec


def main() -> None:
    ciphertexts = sys.stdin.read().split()
    assert len(ciphertexts) == 2, "expected two opaque Rust envelopes"
    assert ciphertexts[0] != ciphertexts[1], "each dispatch needs a fresh envelope"
    receiver = ec.derive_private_key(int.from_bytes(bytes([7]) * 32, "big"), ec.SECP256R1())
    for encoded in ciphertexts:
        body = base64.urlsafe_b64decode(encoded + "=" * (-len(encoded) % 4))
        plaintext = http_ece.decrypt(body, private_key=receiver, auth_secret=bytes([0xA3]) * 16)
        assert json.loads(plaintext) == {"title": "Synthetic interoperability fixture"}
    print("Python http_ece opened both independently randomized Rust envelopes.")


if __name__ == "__main__":
    main()
