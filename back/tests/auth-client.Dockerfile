FROM debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979
RUN apt-get update \
    && apt-get install -y --no-install-recommends python3-aiohttp python3-asyncpg \
        python3-bcrypt python3-cryptography python3-jwt python3-socketio \
    && rm -rf /var/lib/apt/lists/* \
    && python3 -c 'import aiohttp, asyncpg, bcrypt, jwt, socketio; assert hasattr(socketio.AsyncClient, "shutdown")'
USER 65534:65534
WORKDIR /client
COPY auth_fixture.py auth_legacy_access.py realtime.py ./
ENTRYPOINT ["python3", "-B"]
