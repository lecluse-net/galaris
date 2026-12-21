FROM python:3.15-slim-trixie@sha256:614f36057c9e5cc2d5e0f537d9e6986170e27bc010d05aefe969ab3e11da9f5f
COPY audit.py /tooling/audit.py
COPY test_audit.py /tooling/test_audit.py
WORKDIR /tooling
ENTRYPOINT ["python", "/tooling/audit.py"]
