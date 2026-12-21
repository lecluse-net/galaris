ARG PYTHON_IMAGE=python:3.15-slim-trixie@sha256:614f36057c9e5cc2d5e0f537d9e6986170e27bc010d05aefe969ab3e11da9f5f
ARG DOCKER_CLI_IMAGE=docker:29-cli@sha256:cc8dfc3346c62e18fef4a763004e6a4a09edbe23c2796b5a531bc416fea27439
FROM ${DOCKER_CLI_IMAGE} AS docker-cli
FROM ${PYTHON_IMAGE} AS python

FROM python AS sandbox-files
RUN mkdir /runtime && rm -rf /usr/local/lib/python3.15/site-packages /usr/local/lib/python3.15/ensurepip \
    && find /usr/local/lib/python3.15/lib-dynload -name '*.so' -exec ldd {} \; > /runtime-libs \
    && ldd /usr/local/bin/python3.15 >> /runtime-libs \
    && awk '/=> \// {print $3} /^[[:space:]]*\// {print $1}' /runtime-libs | sort -u | xargs -r cp -L --parents -t /runtime

FROM scratch AS runtime
COPY --from=sandbox-files /runtime/ /
COPY --from=python /usr/local/bin/python3.15 /usr/local/bin/python3.15
COPY --from=python /usr/local/lib/libpython3.15.so.1.0 /usr/local/lib/libpython3.15.so.1.0
COPY --from=sandbox-files /usr/local/lib/python3.15 /usr/local/lib/python3.15
ENV LD_LIBRARY_PATH=/usr/local/lib
USER 65532:65532

FROM runtime AS sandbox
COPY sandbox.py /sandbox.py
ENTRYPOINT ["/usr/local/bin/python3.15", "-IBu", "/sandbox.py"]

FROM python AS calculation-packages
COPY requirements.txt /requirements.txt
RUN mkdir -p /root/.codex/tmp/assistant && TMPDIR=/root/.codex/tmp/assistant \
    pip install --no-cache-dir --disable-pip-version-check --require-hashes --only-binary=:all: \
    --target /packages -r /requirements.txt \
    && mkdir /runtime && find /packages -type f \( -name '*.so' -o -executable \) -exec ldd {} \; \
    | awk '/=> \// {print $3} /^[[:space:]]*\// {print $1}' | sort -u | xargs -r cp -L --parents -t /runtime

FROM runtime AS calculation
COPY --from=calculation-packages /runtime/ /
COPY --from=calculation-packages /packages /usr/local/lib/python3.15/site-packages
ENV MONTY_BIN=/usr/local/lib/python3.15/site-packages/bin/monty
COPY calculation.py /calculation.py
ENTRYPOINT ["/usr/local/bin/python3.15", "-IBu", "/calculation.py"]

FROM python AS supervisor-tests
COPY supervisor.py test_supervisor.py qualify.py /tests/
ENTRYPOINT ["/usr/local/bin/python3.15", "-Bu", "/tests/test_supervisor.py"]

FROM python AS qualification
COPY qualify.py /qualify.py
USER 65532:65532
ENTRYPOINT ["/usr/local/bin/python3.15", "-IBu", "/qualify.py"]

FROM python AS supervisor
COPY --from=docker-cli /usr/local/bin/docker /usr/local/bin/docker
COPY supervisor.py /supervisor.py
ENTRYPOINT ["/usr/local/bin/python3.15", "-IBu", "/supervisor.py"]
