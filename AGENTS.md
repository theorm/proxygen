# Agent Guidelines

## Build, Format, and Test

- Format before committing: `cargo fmt` (verify with `cargo fmt --check`).
- Lint: `cargo clippy --all-targets -- -D warnings`.
- Rust unit & HTTP harness tests: `cargo test`.
- `static_ui/` is embedded into the binary via `rust-embed` with the `debug-embed`
  feature enabled, so rebuild (`cargo build`) after modifying `static_ui/` before running
  the binary.

## Admin UI Verification

When changing `static_ui/` or `src/api_admin/`, verify browser behavior against a
throwaway local server using Playwright (or equivalent browser automation) following the
scenarios and fixture in [`tests/ADMIN_UI_TESTING.md`](tests/ADMIN_UI_TESTING.md).

Never test against the workspace's real `config.yaml` or `.env`; use a temporary config
file and non-default ports as described in `tests/ADMIN_UI_TESTING.md`.
