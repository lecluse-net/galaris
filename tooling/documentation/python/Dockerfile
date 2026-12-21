FROM python:3.15-slim-trixie@sha256:614f36057c9e5cc2d5e0f537d9e6986170e27bc010d05aefe969ab3e11da9f5f
COPY requirements.txt /tooling/requirements.txt
RUN pip install --no-cache-dir --require-hashes --only-binary=:all: -r /tooling/requirements.txt
WORKDIR /repo
