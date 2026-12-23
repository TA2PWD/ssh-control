# Development

```sh
cargo test --locked
cargo clippy --all-targets --locked -- -D warnings
```

These are exactly what CI runs on every push. Note the source is *not*
rustfmt-formatted — it uses a deliberately compact hand style, so there is no
`cargo fmt` gate.

Releases are cut by pushing a version tag. The tag, `Cargo.toml` and
`packaging/arch/PKGBUILD` must all carry the same version or the release
workflow fails before building anything:

```sh
git tag v0.8.0 && git push origin v0.8.0
```

`examples/gen_totp_code.rs` prints the current code for a base32 secret, which
is handy for exercising the 2FA flows without an authenticator app:

```sh
cargo run --example gen_totp_code -- JBSWY3DPEHPK3PXP
```
