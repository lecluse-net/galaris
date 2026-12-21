FROM node:26-bookworm-slim@sha256:91800df00693b328158b9ed5ed77eb28d63afdba500fed37789eed57dc17e214
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates libnss3 libatk-bridge2.0-0 libgtk-3-0 libasound2 libgbm1 \
    libxss1 xvfb xauth libfuse2 xz-utils binutils \
    gcc libc6-dev pkg-config libglib2.0-dev libgdk-pixbuf-2.0-dev libpipewire-0.3-dev libvncserver-dev \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /workspace/desktop
ENV ELECTRON_CACHE=/tmp/electron-cache ELECTRON_BUILDER_CACHE=/tmp/electron-builder-cache
COPY package*.json ./
RUN npm ci && chown -R node:node /workspace
USER node
CMD ["npm", "test"]
