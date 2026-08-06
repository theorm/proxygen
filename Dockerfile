# syntax=docker/dockerfile:1

# Cargo Lambda emits the bootstrap consumed by the AWS Lambda custom runtime.
FROM ghcr.io/cargo-lambda/cargo-lambda:1.9.1 AS cargo-lambda

# Cargo Lambda's image provides the CLI; this image supplies the pinned Rust
# toolchain used for the actual compilation.
FROM lukemathwalker/cargo-chef:0.1.77-rust-1.97.1-bookworm AS builder
WORKDIR /build
COPY --from=cargo-lambda /cargo-lambda/cargo-lambda /usr/local/cargo/bin/cargo-lambda

# CI passes the checked-out revision explicitly because the build context does
# not include `.git`. Local Cargo builds obtain the same value from Git in
# build.rs.
ARG GIT_HASH=unknown
ENV GIT_HASH=${GIT_HASH}

# Avoid rust-toolchain.toml's development-only rustfmt and clippy components
# being installed during image builds. The base image already contains this
# exact compiler version.
ENV RUSTUP_TOOLCHAIN=1.97.1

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

COPY Cargo.toml Cargo.lock ./
COPY build.rs ./
COPY src ./src
COPY static_ui ./static_ui
# Cargo Lambda's Zig-based target and flags differ from cargo-chef's plain
# Cargo build, so a chef warm-up would not share compiled dependencies. These
# persistent mounts instead retain artifacts from the exact Lambda invocation.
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
