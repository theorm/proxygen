# syntax=docker/dockerfile:1

# Cargo Lambda emits the bootstrap consumed by the AWS Lambda custom runtime.
FROM ghcr.io/cargo-lambda/cargo-lambda:1.9.1 AS cargo-lambda

# Build the dependency graph separately from the application. This means code
# changes retain the expensive downloaded/compiled dependency layer.
FROM lukemathwalker/cargo-chef:0.1.77-rust-1.97.1-bookworm AS chef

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

# OpenSSL headers are required by a few transitive build dependencies. Zig is
# Cargo Lambda's default compiler and links a Lambda-compatible executable;
# pin it because the Cargo Lambda image contains the CLI but not Zig itself.
# `lld` shortens the final release link, which is otherwise a substantial part
# of source-only rebuilds.
RUN apt-get update \
    && apt-get install --no-install-recommends -y pkg-config libssl-dev lld curl xz-utils \
    && curl --fail --location --silent --show-error \
        https://ziglang.org/download/0.13.0/zig-linux-x86_64-0.13.0.tar.xz \
        --output /tmp/zig.tar.xz \
    && tar --extract --xz --file /tmp/zig.tar.xz --directory /opt \
    && ln --symbolic /opt/zig-linux-x86_64-0.13.0/zig /usr/local/bin/zig \
    && rm /tmp/zig.tar.xz \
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
    --mount=type=cache,target=/build/target \
    cargo lambda build --locked --release --bin proxygen --features lambda \
    && install --directory /lambda \
    && install --mode=755 target/lambda/proxygen/bootstrap /lambda/bootstrap

FROM public.ecr.aws/lambda/provided:al2023

COPY --from=builder /lambda/bootstrap ${LAMBDA_RUNTIME_DIR}/bootstrap
COPY config.yaml ${LAMBDA_TASK_ROOT}/config.yaml

# The generated bootstrap drives the Lambda Runtime API; the handler name is
# retained for compatibility with the AWS Lambda base-image entry point.
CMD ["proxygen"]
