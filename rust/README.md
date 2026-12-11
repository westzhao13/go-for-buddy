# Rust Tests

Run the Rust checks from the repository root:

```sh
cd rust
cargo test --workspace
cargo fmt -- --check
cargo clippy --workspace --all-targets
```

The Rust workspace is tested from a full repository checkout, not from a
standalone copy of `rust/`. The session golden test reads its single source of
truth from `tests/contracts/session_fixtures.json` at the repository root, so
the checkout must include the root `tests/contracts/` directory. Do not copy
the fixture into `rust/`.

The repository-level Swift verification entry point remains
`scripts/test.sh`; run the Rust commands above separately.
