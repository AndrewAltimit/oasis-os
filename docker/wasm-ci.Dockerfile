# syntax=docker/dockerfile:1.4
# Browser build of oasis_os: wasm-pack to build it, Chromium and Node to
# test it (scripts/wasm-smoke.mjs). Used by CI and by the Pages deploy.

FROM node:22-slim AS node

# The same Rust as docker/rust-ci.Dockerfile
FROM rust:1.99-slim

RUN --mount=type=cache,target=/var/cache/apt,sharing=locked \
    --mount=type=cache,target=/var/lib/apt,sharing=locked \
    apt-get update && apt-get install -y --no-install-recommends \
    pkg-config \
    g++ \
    make \
    ca-certificates \
    chromium \
    && rm -rf /var/lib/apt/lists/*

# Debian's Node is too old for the smoke test (built-in WebSocket: 22+)
COPY --from=node /usr/local/bin/node /usr/local/bin/node

RUN rustup target add wasm32-unknown-unknown

RUN --mount=type=cache,target=/usr/local/cargo/registry \
    cargo install wasm-pack --version 0.13.1 --locked

# Any user (docker-compose USER_ID/GROUP_ID)
RUN mkdir -p /tmp/cargo && chmod 1777 /tmp/cargo

WORKDIR /workspace

# wasm-pack fetches the wasm-bindgen CLI matching Cargo.lock on first use and
# keeps it in the cargo cache volume.
ENV HOME=/tmp \
    CARGO_HOME=/tmp/cargo \
    WASM_PACK_CACHE=/tmp/cargo/wasm-pack \
    RUSTUP_HOME=/usr/local/rustup \
    CARGO_NET_RETRY=10 \
    RUST_BACKTRACE=short \
    CHROME=/usr/bin/chromium

CMD ["bash"]
