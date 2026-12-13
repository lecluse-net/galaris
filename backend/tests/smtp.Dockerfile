FROM debian:trixie-slim
ENV DEBIAN_FRONTEND=noninteractive TMPDIR=/fixture-build
RUN mkdir -p "$TMPDIR" \
    && apt-get update \
    && apt-get install -y --no-install-recommends krb5-kdc krb5-admin-server krb5-user openssl python3 python3-venv python3-cryptography python3-gssapi \
    && rm -rf /var/lib/apt/lists/* \
    && python3 -m venv --system-site-packages /fixture-venv \
    && printf '%s\n' 'pyspnego==0.12.4 --hash=sha256:a29a34de1abe9e9b30d9aa1d363f8e49fc159eb7355b1f2ee86ccb3a2ce3bba9' \
        | /fixture-venv/bin/pip install --no-cache-dir --no-deps --require-hashes -r /dev/stdin
