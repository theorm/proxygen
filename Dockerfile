# syntax=docker/dockerfile:1

# --- uncomment to enable lambda-adapter ---
# FROM public.ecr.aws/awsguru/aws-lambda-adapter:1.0.0 AS lambda-adapter

# Build the dependency graph separately from the application. This means code
# changes retain the expensive downloaded/compiled dependency layer.
FROM lukemathwalker/cargo-chef:latest-rust-bookworm AS chef

FROM chef AS planner
WORKDIR /build
COPY . .
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS builder
WORKDIR /build

# CI passes the checked-out revision explicitly because the build context does
# not include `.git`. Local Cargo builds obtain the same value from Git in
# build.rs.
ARG GIT_HASH=unknown
ENV GIT_HASH=${GIT_HASH}

# OpenSSL headers are required by a few transitive build dependencies. `lld`
# shortens the final release link, which is otherwise a substantial part of
# source-only rebuilds.
RUN apt-get update \
    && apt-get install --no-install-recommends -y pkg-config libssl-dev lld \
    && rm -rf /var/lib/apt/lists/*
ENV RUSTFLAGS="-C link-arg=-fuse-ld=lld"

# `recipe.json` only changes when Cargo dependency metadata changes. BuildKit
# can therefore reuse this layer through the GitHub Actions cache on source-only
# commits.
COPY --from=planner /build/recipe.json recipe.json
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    cargo chef cook --release --recipe-path recipe.json

COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY static_ui ./static_ui
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    cargo build --locked --release

FROM debian:bookworm-slim
WORKDIR /app

RUN apt-get update \
    && apt-get install --no-install-recommends -y ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home proxygen

# The adapter is inactive outside Lambda, so this image also runs as a regular
# HTTP server with `docker run` or on another container platform.
# --- uncomment to enable lambda-adapter ---
# COPY --from=lambda-adapter /lambda-adapter /opt/extensions/lambda-adapter
COPY --from=builder /build/target/release/proxygen /usr/local/bin/proxygen
COPY config.yaml ./config.yaml

USER proxygen
ENV PORT=8080 \
    CONFIG_PATH=/app/config.yaml \
    AWS_LWA_PORT=8080 \
    AWS_LWA_READINESS_CHECK_PATH=/health

EXPOSE 8080

# Lambda accepts only one listener; mounting the admin API under the public
# listener keeps the exact same image usable as an ordinary HTTP service.
CMD ["/usr/local/bin/proxygen", "--admin-on-main-port"]
