# Proxygen

Rust LLM proxy and configuration gateway. Run with `cargo run`; the public API listens on `8080` and the admin UI/API on `9090` by default.

To serve the admin UI and API from the public listener instead, run `cargo run -- --admin-on-main-port`. The admin UI is then available at `/admin/` and its API at `/admin/api/v1/...`; the separate admin listener is not started.

## AWS Lambda Web Adapter

The public listener honors `PORT`, then `AWS_LWA_PORT`, then `public_port`; configure LWA to forward to that same port, normally `8080`. The outbound `reqwest` client is initialized once during cold start and shared by all requests, retaining TCP/TLS connections. Egress is capped at 256 simultaneous provider calls per execution environment to leave file descriptors available for LWA and inbound traffic; excess requests wait asynchronously rather than opening more sockets. The response cache has a 32 MiB JSON-weighted limit. At 512 MB this is deliberately I/O-oriented and uses Tokio's single-thread runtime. Increase Lambda memory when TLS handshakes, transforms, or JSON processing become CPU-bound. The release profile enables Thin LTO, symbol stripping, and abort-on-panic to reduce deployment/cold-start overhead.

Requires a current stable Rust toolchain. The repository selects the stable toolchain and installs `rustfmt` and Clippy automatically. Verify with `cargo fmt --check && cargo clippy --all-targets -- -D warnings`.

## Formatting

Run `cargo fmt` before committing or making a code change. This is the required formatting command for both contributors and coding agents; use `cargo fmt --check` when only validation is needed.

## Tests

Run the in-memory HTTP harness with `cargo test`. It exercises the public health endpoint plus admin authentication and task configuration changes, without starting listeners or calling an LLM provider.

## VS Code

Install [Rust Analyzer](https://marketplace.visualstudio.com/items?itemName=rust-lang.rust-analyzer) when VS Code offers the workspace recommendation, then open this repository as the workspace folder. The supplied settings format Rust files on save. Rust Analyzer uses `rust-toolchain.toml`, so the required formatter and linter are selected automatically.

Use **Terminal → Run Task** (or **Tasks: Run Task** from the Command Palette) to run the workspace tasks:

- **Rust: format** — format the source before committing.
- **Rust: format check** — verify formatting without changing files.
- **Rust: check** — type-check all targets.
- **Rust: clippy** — run the required lints and fail on warnings.
- **Rust: test** — run the in-memory HTTP test suite.
- **Rust: run** — start the service locally.

The lint task is also configured as Rust Analyzer's check command, so diagnostics appear in the editor and Problems panel. To use the local provider configuration, copy `.env.example` to `.env`, set `GROQ_API_KEY`, and start **Rust: run**. Set `PUBLIC_API_KEY` and `PRIVATE_API_KEY` to protect the APIs.

Public API documentation is available while the service is running:

- Swagger UI: [http://localhost:8080/swagger-ui](http://localhost:8080/swagger-ui)
- OpenAPI document: [http://localhost:8080/api-doc/openapi.json](http://localhost:8080/api-doc/openapi.json)

Set `GROQ_API_KEY` for the supplied provider. `PUBLIC_API_KEY` can call public endpoints, while `PRIVATE_API_KEY` can call both public and admin endpoints. Send either key to public endpoints, or the private key to admin endpoints, in the `X-API-Key` header. When either key is configured, a missing private key disables admin access. The Swagger UI provides an **Authorize** control for entering either key. The admin UI asks for the private key on opening and stores it only in the current tab's JavaScript memory.

For local development, copy `.env.example` to `.env` and set the values there. The app loads `.env` at startup without overriding variables supplied by the shell or deployment environment.

```sh
curl http://localhost:8080/textgen/summarize -H 'content-type: application/json' -H 'X-API-Key: your-public-or-private-key' -d '["A long item to summarize"]'
```

Config mutations use an atomic in-memory configuration swap after persisting `config.yaml`. The current disk write is direct rather than temp-file rename; use a writable, durable configuration volume in production.
