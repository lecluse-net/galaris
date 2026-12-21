# Dev stage - used for development (code mounted as volume)
FROM node:26-alpine@sha256:5f34ae846dc28d3666d2929d94301a3cf79ca946c36f467525ee869dfb171e33 as dev-stage

# The node:alpine image already has a 'node' user with UID 1000
# which matches the typical host user UID. We use it directly.
WORKDIR /app
COPY package*.json ./
RUN npm ci

# Accept build args for Vite environment variables
ARG VITE_APP_ENV=prod
ARG VITE_APP_NAME
ARG GALARIS_BUILD_VERSION=unknown
ENV GALARIS_BUILD_VERSION=${GALARIS_BUILD_VERSION}
ENV VITE_APP_ENV=${VITE_APP_ENV}
ENV VITE_APP_NAME=${VITE_APP_NAME}

# Change ownership to node user (UID 1000)
RUN chown -R node:node /app

# Switch to node user
USER node

# Code is mounted as volume in docker-compose, don't COPY here
EXPOSE 8484
CMD ["npm", "run", "dev", "--", "--host", "0.0.0.0", "--port", "8484"]

# Build stage - used only for production build
FROM node:26-alpine@sha256:5f34ae846dc28d3666d2929d94301a3cf79ca946c36f467525ee869dfb171e33 as build-stage
WORKDIR /app
COPY package*.json ./
RUN npm ci
COPY . .
# Accept build args for Vite environment variables
ARG VITE_APP_ENV=prod
ARG VITE_APP_NAME
ARG GALARIS_BUILD_VERSION=unknown
ENV GALARIS_BUILD_VERSION=${GALARIS_BUILD_VERSION}
ENV VITE_APP_ENV=${VITE_APP_ENV}
ENV VITE_APP_NAME=${VITE_APP_NAME}
RUN npm run build

# Vite uses the same internal proxy as the production frontend.
FROM nginx:stable-alpine@sha256:83cc137be6094da4a311e2882a048eb15d463ff06250f4c05dd611d27468bdce as edge-stage
RUN apk upgrade --no-cache
COPY nginx.conf /etc/nginx/conf.d/default.conf

# Support running as non-root
RUN chown -R nginx:nginx /var/cache/nginx && \
    chown -R nginx:nginx /var/log/nginx && \
    chown -R nginx:nginx /etc/nginx/conf.d && \
    touch /var/run/nginx.pid && \
    chown -R nginx:nginx /var/run/nginx.pid

USER nginx
EXPOSE 8484
CMD ["nginx", "-g", "daemon off;"]

FROM edge-stage AS prod-stage
COPY --from=build-stage /app/dist /usr/share/nginx/html
