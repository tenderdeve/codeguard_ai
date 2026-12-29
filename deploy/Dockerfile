# syntax=docker/dockerfile:1
# Build with deploy/build.sh: the `app` context is the desk app checkout.

FROM rust:1.98-slim-bookworm AS rust
RUN apt-get update && apt-get install -y --no-install-recommends \
      pkg-config ca-certificates curl git g++ make cmake libssl-dev \
      libx11-dev libxi-dev libxtst-dev libxrandr-dev libxcb1-dev libxkbcommon-dev \
    && rm -rf /var/lib/apt/lists/*

FROM rust AS server
WORKDIR /build
COPY --from=app Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY --from=app vendor ./vendor
COPY --from=app companies ./companies
COPY --from=app crates/opencompany-core ./crates/opencompany-core
COPY --from=app crates/opencompany-app/src/acp ./crates/opencompany-app/src/acp
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/build/target \
    CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_DEBUG=0 \
    cargo build --release --locked -j 6 -p opencompany-core --bin opencompany --features acp,composio \
    && install -Ds target/release/opencompany /out/opencompany

FROM rust AS hive
WORKDIR /build
COPY hive-harness ./
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/build/target \
    cargo build --release --locked -j 4 -p hive-cli \
    && install -Ds target/release/hive /out/hive

FROM node:22-bookworm-slim AS console
WORKDIR /console
COPY --from=app frontend/package.json frontend/package-lock.json ./
RUN --mount=type=cache,target=/root/.npm npm ci --no-audit --no-fund
COPY --from=app --exclude=node_modules --exclude=dist frontend ./
RUN VITE_SENTRY_DSN=off npx vite build && npm run build:pages-sdk

FROM ghcr.io/foundry-rs/foundry:v1.5.1 AS foundry

FROM node:22-bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
      ca-certificates chromium curl git libssl3 python3 tini \
      libx11-6 libxi6 libxtst6 libxrandr2 libxcb1 libxkbcommon0 \
    && rm -rf /var/lib/apt/lists/*
RUN --mount=type=cache,target=/root/.npm npm install -g --no-audit --no-fund \
      @anthropic-ai/claude-code@2.1.358 @agentclientprotocol/claude-agent-acp@0.109.0
COPY --from=foundry /usr/local/bin/forge /usr/local/bin/forge
COPY --from=server /out/opencompany /usr/local/bin/codeguard-desk
COPY --from=hive /out/hive /usr/local/bin/hive

WORKDIR /app
COPY --from=app companies ./companies
COPY --from=app LICENSE NOTICE ./
COPY --from=console /console/dist ./console
COPY backend/mcp_bridge ./mcp_bridge
RUN python3 -m compileall -q mcp_bridge
COPY desk/hive ./hive
COPY landing/example ./example
COPY deploy/managed-settings.json /etc/claude-code/managed-settings.json
COPY deploy/start.sh /usr/local/bin/codeguard-start
COPY deploy/target.sh /usr/local/bin/codeguard-target

RUN useradd --uid 10001 --create-home desk && install -d -o desk -g desk /data
USER desk
ENV HOME=/data/home
RUN HOME=/home/desk forge build --root /app/example --out /tmp/out --cache-path /tmp/cache \
    && rm -rf /tmp/out /tmp/cache
VOLUME /data
EXPOSE 8080
HEALTHCHECK --interval=15s --timeout=3s --start-period=60s --retries=5 \
  CMD curl -fsS http://127.0.0.1:8080/healthz && curl -s -o /dev/null http://127.0.0.1:8900/ || exit 1
ENTRYPOINT ["tini", "-g", "--", "codeguard-start"]
