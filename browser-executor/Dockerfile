FROM mcr.microsoft.com/playwright:v1.66.1-noble@sha256:6e51ecafc37cbc4a35e851b5610767561f89e7f0de7d2e91032b74a24f854199 AS dependencies

ENV NODE_ENV=production
WORKDIR /opt/galaris-browser

# Keep the runtime readable by pwuser even from a private source checkout.
COPY --chmod=0644 package.json package-lock.json ./
# Only Chromium is used; GStreamer Bad codecs belong to unused WebKit support.
RUN apt-get update && apt-get upgrade -y \
    && apt-get purge -y gstreamer1.0-plugins-bad libgstreamer-plugins-bad1.0-0 \
    && apt-get install -y --no-install-recommends openssl && rm -rf /var/lib/apt/lists/* \
    && npm install --global npm@12.2.3 --no-audit --no-fund \
    && npm ci --omit=dev --no-audit --no-fund \
    && npm cache clean --force

# Keep npm and its private archive parser out of the running service.
FROM dependencies AS runtime
# The service launches Chromium and uses OpenSSL for its local proxy.
RUN apt-get purge -y --auto-remove git openssh-client gstreamer1.0-libav gstreamer1.0-plugins-good \
    && rm -rf /ms-playwright/firefox-* /ms-playwright/webkit-* \
        /usr/local/lib/node_modules/npm /usr/local/bin/npm /usr/local/bin/npx

COPY --chmod=0644 *.mjs ./

USER pwuser
EXPOSE 3000

CMD ["node", "server.mjs"]
