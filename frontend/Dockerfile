# syntax=docker/dockerfile:1

# ── Dependencies stage ─────────────────────────────────────────────────
# All Node stages run on the build host's native platform: their output
# (static files in dist/) is architecture-independent, and running esbuild
# under QEMU emulation (e.g. building linux/amd64 on Apple Silicon) crashes
# its Go runtime with "fatal error: lfstack.push".
FROM --platform=$BUILDPLATFORM node:20-alpine AS deps

WORKDIR /app

# Only the manifests, so this layer is reused until dependencies change.
COPY package.json package-lock.json ./

# - cache mount: the npm download cache survives between builds
# - --ignore-scripts: skips install scripts (sharp, esbuild's binary check,
#   fsevents) that the web build doesn't need; esbuild still resolves its
#   platform binary through its optional dependency package.
RUN --mount=type=cache,target=/root/.npm \
    npm ci --ignore-scripts --no-audit --no-fund --prefer-offline

# ── Build stage ────────────────────────────────────────────────────────
FROM --platform=$BUILDPLATFORM node:20-alpine AS builder

WORKDIR /app

COPY --from=deps /app/node_modules ./node_modules
COPY . .

# Vite env vars are baked into the static bundle at build time. Declared
# after the dependency install so changing them doesn't invalidate it.
# VITE_API_URL defaults to the same-origin "/api" path — nginx proxies it
# to the backend, so the backend address stays runtime-configurable
# through the BACKEND_URL env var instead of being baked into the JS.
ARG VITE_API_URL=/api
ARG VITE_BACKEND_URL
ARG VITE_APP_NAME
ARG VITE_APP_VERSION
ENV VITE_API_URL=$VITE_API_URL \
    VITE_BACKEND_URL=$VITE_BACKEND_URL \
    VITE_APP_NAME=$VITE_APP_NAME \
    VITE_APP_VERSION=$VITE_APP_VERSION

# Build, then pre-compress text assets so nginx serves the .gz files
# directly (gzip_static) instead of compressing on every request.
RUN npm run build \
 && find dist -type f \( -name '*.js' -o -name '*.css' -o -name '*.html' \
      -o -name '*.svg' -o -name '*.json' \) -size +1k \
      -exec gzip -9 -k -n {} +

# ── Production stage ───────────────────────────────────────────────────
FROM nginx:1.27-alpine

# Drop the stock default site; ours comes from the template below.
RUN rm -f /etc/nginx/conf.d/default.conf

COPY nginx.conf.template /etc/nginx/templates/default.conf.template
COPY --from=builder /app/dist /usr/share/nginx/html

# Backend upstream for the /api proxy. The nginx entrypoint runs envsubst
# on /etc/nginx/templates/*.template at container start, so this is
# overridable at runtime:  docker run -e BACKEND_URL=http://host:8088 ...
# Must be scheme://host[:port] with no trailing slash or path.
ENV BACKEND_URL=http://backend:8088

EXPOSE 80

HEALTHCHECK --interval=30s --timeout=3s --start-period=5s --retries=3 \
    CMD wget -q -O /dev/null http://127.0.0.1/healthz || exit 1

CMD ["nginx", "-g", "daemon off;"]
