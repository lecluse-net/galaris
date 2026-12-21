FROM node:26-alpine@sha256:5f34ae846dc28d3666d2929d94301a3cf79ca946c36f467525ee869dfb171e33
WORKDIR /tooling
COPY package.json package-lock.json ./
RUN npm ci --ignore-scripts --no-audit --no-fund && ln -s /tooling/node_modules /node_modules
WORKDIR /repo/front
