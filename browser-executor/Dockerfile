FROM mcr.microsoft.com/playwright:v1.66.1-noble@sha256:6e51ecafc37cbc4a35e851b5610767561f89e7f0de7d2e91032b74a24f854199

ENV NODE_ENV=production
WORKDIR /opt/galaris-browser

# Keep the runtime readable by pwuser even from a private source checkout.
COPY --chmod=0644 package.json package-lock.json ./
# Only Chromium is used; GStreamer Bad codecs belong to unused WebKit support.
RUN apt-get update && apt-get upgrade -y \
    && apt-get purge -y gstreamer1.0-plugins-bad libgstreamer-plugins-bad1.0-0 \
    && apt-get install -y --no-install-recommends openssl && rm -rf /var/lib/apt/lists/* \
    && npm install --global npm@12.2.3 --no-audit --no-fund \
    && npm --prefix "$(npm root -g)/npm" pkg delete devDependencies \
    && npm --prefix "$(npm root -g)/npm" update --omit=dev --ignore-scripts --no-audit --no-fund \
    && npm ci --omit=dev --no-audit --no-fund \
    && npm cache clean --force

COPY --chmod=0644 *.mjs ./

USER pwuser
EXPOSE 3000

CMD ["node", "server.mjs"]
