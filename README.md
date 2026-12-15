# Proxygen

Rust LLM proxy and configuration gateway. Run with `cargo run`; the public API listens on `8080` and the admin UI/API (which also exposes the public API routes for task testing and health checks) listens on `9090` by default.

To serve the admin UI and API from the public listener instead, run `cargo run -- --admin-on-main-port`. The admin UI is then available at `/admin/` and its API at `/admin/api/v1/...`; the separate admin listener is not started.

## AWS Lambda

Cargo Lambda and `lambda_http` run the Axum router as a native Lambda custom runtime. It accepts API Gateway HTTP API, Application Load Balancer, and Lambda Function URL events without a web adapter. The outbound `reqwest` client is initialized once during cold start and shared by all requests, retaining TCP/TLS connections. Egress is capped at 256 simultaneous provider calls per execution environment to leave file descriptors available for Lambda runtime traffic and inbound requests; excess requests wait asynchronously rather than opening more sockets. The response cache has a 32 MiB JSON-weighted limit. At 512 MB this is deliberately I/O-oriented and uses Tokio's single-thread runtime. Increase Lambda memory when TLS handshakes, transforms, or JSON processing become CPU-bound. The release profile enables Thin LTO, symbol stripping, and abort-on-panic to reduce deployment/cold-start overhead.

Build the ARM64 Lambda deployment archive locally with:

```sh
cargo lambda build --locked --release --bin proxygen --features lambda --arm64 --output-format zip --include config.yaml
```

For ordinary local HTTP development, use `cargo run -- --admin-on-main-port`; it serves the public API at `http://localhost:8080/` and the admin UI/API at `/admin/` and `/admin/api/v1/...`. Use `cargo lambda watch` to emulate the Lambda Runtime API locally.

### S3 configuration (optional)

By default Proxygen reads and writes the local `CONFIG_PATH` (which defaults to `./config.yaml`). To store the configuration object in S3 instead, set `CONFIG_S3_URI` to `s3://bucket/key`; this takes precedence over `CONFIG_PATH`. For example:

```sh
CONFIG_S3_URI=s3://my-config-bucket/proxygen/config.yaml \
AWS_REGION=eu-west-1 \
cargo run -- --admin-on-main-port
```

The S3 backend uses the standard AWS credential provider chain. Its role or credentials need `s3:GetObject` and `s3:PutObject` permission for the configured object. Admin mutations write the updated YAML back to that same object.

### AWS SSM API keys (optional)

To read the public and private API keys from independent AWS SSM Parameter Store parameters instead of the configuration file, set `PUBLIC_API_KEY_SSM_PARAMETER` and/or `PRIVATE_API_KEY_SSM_PARAMETER` to the corresponding parameter name (or ARN). Each environment variable is independent: a parameter takes precedence over `api_keys.public`/`api_keys.private` in the configuration and over `PUBLIC_API_KEY`/`PRIVATE_API_KEY`, while an unset variable keeps the existing config/environment fallback. Secrets are read as decryptable parameters (`WithDecryption=true`), so SecureString parameters are supported.

```sh
PUBLIC_API_KEY_SSM_PARAMETER=/proxygen/public-api-key \
PRIVATE_API_KEY_SSM_PARAMETER=/proxygen/private-api-key \
AWS_REGION=eu-west-1 \
cargo run -- --admin-on-main-port
```

The application's role needs `ssm:GetParameter` for both parameter names, plus `kms:Decrypt` when the parameters use a customer-managed KMS key. SSM parameters are read once at startup; changing a parameter requires restarting the app, and startup fails if a parameter cannot be read or its value is empty. Surrounding whitespace in the parameter-name variables is ignored. Startup logs report whether each API key came from AWS SSM (including the parameter name) or from the configuration file/environment without logging secret values. Values loaded from SSM are never written back to the configuration store; admin mutations keep whatever the store already holds for those keys.

### DynamoDB response cache (optional)

By default responses are cached in-process. Set `DYNAMODB_CACHE_TABLE` to add a shared DynamoDB second layer: Proxygen checks Moka memory first, then DynamoDB on a memory miss, and writes successful responses to both. Without this setting it uses memory only. The table must have a string partition key named `cache_key`; Proxygen writes a JSON string `value` and a numeric Unix `expires_at`. Enable DynamoDB TTL on `expires_at` to remove expired items automatically (the application also treats expired items as misses). Cache keys are prefixed with `proxygen:` by default; set `DYNAMODB_CACHE_KEY_PREFIX` to isolate deployments sharing a table.

```sh
DYNAMODB_CACHE_TABLE=proxygen-cache \
DYNAMODB_CACHE_KEY_PREFIX=production: \
AWS_REGION=eu-west-1 \
cargo run -- --admin-on-main-port
```

The application's role needs `dynamodb:GetItem` and `dynamodb:PutItem` for the table.

Configuration hot reload is enabled by default: Proxygen checks a local configuration file every five seconds and an S3 object every minute, atomically applying a valid changed configuration. A failed fetch or invalid YAML is logged and the last known-good configuration remains active. Private admin API mutations update the active configuration immediately after the backend write succeeds; they do not wait for polling. The authenticated reload endpoint remains available for an immediate external-store check. Listener ports are chosen at startup, so changing `public_port` or `admin_port` still requires a restart.

For Lambda, create a ZIP-package function using the `provided.al2023` runtime and ARM64 architecture, then upload the `proxygen-lambda-arm64.zip` asset from the rolling `latest` GitHub Release directly. It contains the required `bootstrap` executable at the ZIP root and `config.yaml`. Set `GROQ_API_KEY` (and any API keys) in the function configuration. Use the Lambda function URL, API Gateway HTTP API, or an Application Load Balancer as the HTTP event source. Lambda's filesystem is read-only except `/tmp`, so use `CONFIG_S3_URI` with an execution role that can read and write the object when admin mutations must survive across execution environments.

Each commit pushed to `main` triggers [the binary workflow](.github/workflows/build-binaries.yml), which can also be run manually. It refreshes the persistent pre-release named `latest`, then builds in parallel and replaces its `proxygen-linux-x86_64.zip` (the standard executable without Lambda support) and `proxygen-lambda-arm64.zip` (ready for ARM64 Lambda) assets. Version-tag workflows can publish their own releases independently. Release assets do not use the expiring GitHub Actions artifact store.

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

The lint task is also configured as Rust Analyzer's check command, so diagnostics appear in the editor and Problems panel. To use the local provider configuration, copy `.env.example` to `.env`, set `GROQ_API_KEY`, and start **Rust: run**. Set `PUBLIC_API_KEY` and `PRIVATE_API_KEY` to protect the APIs. An LLM's `api_key` takes precedence over its `api_key_env`; the public and private entries under `api_keys` take precedence over their corresponding environment variables. Setting `PUBLIC_API_KEY_SSM_PARAMETER` or `PRIVATE_API_KEY_SSM_PARAMETER` takes precedence over both for that key.

Public API documentation is available while the service is running:

- Swagger UI: [http://localhost:8080/swagger-ui](http://localhost:8080/swagger-ui)
- OpenAPI document: [http://localhost:8080/api-doc/openapi.json](http://localhost:8080/api-doc/openapi.json)

Set an LLM's `api_key` for the supplied provider, or keep `api_key_env: GROQ_API_KEY` to read the key from the environment. `api_keys.public` can call public endpoints, while `api_keys.private` can call both public and admin endpoints; absent values fall back to `PUBLIC_API_KEY` and `PRIVATE_API_KEY`. Setting `PUBLIC_API_KEY_SSM_PARAMETER` or `PRIVATE_API_KEY_SSM_PARAMETER` overrides the configuration value and the environment variable for that key. Send either key to public endpoints, or the private key to admin endpoints, in the `X-API-Key` header. When either key is configured, a missing private key disables admin access. The Swagger UI provides an **Authorize** control for entering either key. The admin UI prompts for the private key when authentication is required and stores it in `sessionStorage` so it survives page reloads within the same tab and is purged automatically when the tab closes.

For local development, copy `.env.example` to `.env` and set the values there. The app loads `.env` at startup without overriding variables supplied by the shell or deployment environment.

```sh
curl http://localhost:8080/textgen/summarize -H 'content-type: application/json' -H 'X-API-Key: your-public-or-private-key' -d '["A long item to summarize"]'

# GET accepts the same JSON array in the `inputs` query parameter.
curl --get 'http://localhost:8080/textgen/summarize' --data-urlencode 'inputs=["A long item to summarize"]' -H 'X-API-Key: your-public-or-private-key'
```

Config mutations update memory only after the configured backend successfully accepts the YAML. The local file write is direct rather than temp-file rename; use a writable, durable configuration volume in production.
