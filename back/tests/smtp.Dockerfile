FROM debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979
ENV DEBIAN_FRONTEND=noninteractive TMPDIR=/fixture-build
RUN mkdir -p "$TMPDIR" \
    && apt-get update \
    && apt-get install -y --no-install-recommends krb5-kdc krb5-admin-server krb5-user openssl python3 python3-venv python3-cryptography python3-gssapi \
    && rm -rf /var/lib/apt/lists/* \
    && python3 -m venv --system-site-packages /fixture-venv \
    && printf '%s\n' 'pyspnego==0.13.0 --hash=sha256:4a07cc2ad81db26518ba9e0103afd2564a99be51e3bf1b546d3a8095506fc53b' \
        | /fixture-venv/bin/pip install --no-cache-dir --no-deps --require-hashes -r /dev/stdin
