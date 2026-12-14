FROM mcr.microsoft.com/playwright:v1.66.0-noble@sha256:34fd38488e4367bb217f88795119f8f07eb2822ee8684d7f24d3430945319bbe

ENV NODE_ENV=production
WORKDIR /opt/galaris-browser

COPY package.json package-lock.json ./
# Only Chromium is used; GStreamer Bad codecs belong to unused WebKit support.
RUN apt-get update && apt-get upgrade -y \
    && apt-get purge -y gstreamer1.0-plugins-bad libgstreamer-plugins-bad1.0-0 \
    && apt-get install -y --no-install-recommends openssl && rm -rf /var/lib/apt/lists/* \
    && npm install --global npm@12.0.2 --no-audit --no-fund \
    && npm --prefix /usr/lib/node_modules/npm pkg delete devDependencies \
    && npm --prefix /usr/lib/node_modules/npm update --omit=dev --ignore-scripts --no-audit --no-fund \
    && npm ci --omit=dev --no-audit --no-fund \
    && npm cache clean --force

COPY *.mjs ./

USER pwuser
EXPOSE 3000

CMD ["node", "server.mjs"]
