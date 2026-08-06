# syntax=docker/dockerfile:1

# Cargo Lambda emits the bootstrap consumed by the AWS Lambda custom runtime.
FROM ghcr.io/cargo-lambda/cargo-lambda:latest AS cargo-lambda

# Build the dependency graph separately from the application. This means code
# changes retain the expensive downloaded/compiled dependency layer.
FROM lukemathwalker/cargo-chef:latest-rust-bookworm AS chef

FROM chef AS planner
WORKDIR /build
COPY . .
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS builder
WORKDIR /build
COPY --from=cargo-lambda /cargo-lambda/cargo-lambda /usr/local/cargo/bin/cargo-lambda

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
    cargo chef cook --release --features lambda --bin proxygen --recipe-path recipe.json

COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY static_ui ./static_ui
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    cargo lambda build --locked --release --bin proxygen --features lambda --compiler cargo

FROM public.ecr.aws/lambda/provided:al2023

COPY --from=builder /build/target/lambda/proxygen/bootstrap ${LAMBDA_RUNTIME_DIR}/bootstrap
COPY config.yaml ${LAMBDA_TASK_ROOT}/config.yaml

# The generated bootstrap drives the Lambda Runtime API; the handler name is
# retained for compatibility with the AWS Lambda base-image entry point.
CMD ["proxygen"]
