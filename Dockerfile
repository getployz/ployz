# syntax=docker/dockerfile:1
FROM node:24.18.1-bookworm-slim AS node

FROM rust:1.97.1-bookworm AS chef
# Build tools sit below every source layer, so no commit reinstalls them.
# ponytail: pins wasm-bindgen-cli here too; a drift only costs build-config-wasm.sh a reinstall.
# ring's C, which the browser client's QUIC needs, compiles for wasm32 only with clang.
RUN apt-get update && apt-get install -y --no-install-recommends clang && rm -rf /var/lib/apt/lists/* \
    && cargo install cargo-chef --version 0.1.78 --locked \
    && cargo install wasm-bindgen-cli --version 0.2.127 --locked \
    && rustup target add wasm32-unknown-unknown \
    && rm -rf /usr/local/cargo/registry /usr/local/cargo/git
WORKDIR /app/core

FROM chef AS planner
COPY core/ ./
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS sdk
COPY --from=node /usr/local/bin/node /usr/local/bin/node
# No cache mounts: Railway builds web and worker from this file, and its cache IDs must carry one
# service's literal ID. Compiled dependencies live in a layer instead, which every builder caches,
# and the recipe ignores workspace versions, so a release bump keeps this layer.
COPY --from=planner /app/core/recipe.json recipe.json
# The recipe leaves out this dependency's source, since it is no workspace member.
COPY core/vendor/ vendor/
RUN cargo chef cook --release --locked --recipe-path recipe.json -p ployz-sdk \
    && cargo chef cook --profile config-wasm --locked --recipe-path recipe.json -p ployz-config-wasm -p ployz-connect-wasm --target wasm32-unknown-unknown \
       --target-dir target/config-wasm
# Dashboard edits must not invalidate this layer.
COPY core/ ./
# ployz-agent-tools' build script embeds the user docs for the agent's docs tool.
COPY docs/user/ /app/docs/user/
RUN bash scripts/build-cloud-sdk.sh

FROM node AS dashboard
RUN npm install --global pnpm@11.7.0
WORKDIR /app/dashboard
COPY dashboard/package.json dashboard/pnpm-lock.yaml dashboard/pnpm-workspace.yaml ./
COPY dashboard/patches/ patches/
COPY --from=sdk /app/core/crates/ployz-sdk /app/core/crates/ployz-sdk
RUN pnpm install --frozen-lockfile
COPY dashboard/ ./
# The SDK was built above; do not run package.json's combined Rust + Vite build.
RUN pnpm build:app && pnpm prune --prod

FROM node AS runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates git openssh-client \
    && rm -rf /var/lib/apt/lists/*
ENV NODE_ENV=production
# The default detectors include the cloud ones, which probe a metadata address such as 169.254.169.254 on every boot.
ENV OTEL_NODE_RESOURCE_DETECTORS=env,host,os,process,serviceinstance,container
WORKDIR /app
# pnpm's store can leave package files owner-only, and the app runs as node.
COPY --from=dashboard --chmod=a+rX /app/dashboard/.output .output
COPY --from=dashboard --chmod=a+rX /app/dashboard/node_modules node_modules
# The app's packaged SDK is the runtime copy; replace pnpm's source-tree link.
RUN ln -sfn /app/.output/server/node_modules/@ployz/sdk node_modules/@ployz/sdk \
    && touch .env \
    && node -p 'require("@ployz/sdk").ployzVersion()' > .ployz-version
COPY dashboard/package.json dashboard/drizzle.config.ts ./
COPY dashboard/drizzle/ drizzle/
COPY dashboard/scripts/check-schema.ts dashboard/scripts/telemetry.ts scripts/
COPY dashboard/src/server/schema-compatibility.ts src/server/schema-compatibility.ts
USER node
# telemetry.ts starts the OpenTelemetry SDK before the app, only when an OTEL_* variable configures it.
CMD ["node", "--import", "./scripts/telemetry.ts", "--import", "./scripts/check-schema.ts", ".output/server/index.mjs"]
