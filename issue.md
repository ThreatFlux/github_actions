# Vendored yara-x can go: 1.25.0 has what we need

`vendor/yara-x` is a vendored copy of `yara-x` 1.25.0. It exists because: The published release used a Wasmtime without the latest security fixes.

[yara-x 1.25.0](https://crates.io/crates/yara-x/1.25.0) meets every condition in `.github/vendored-crates.toml`:

- ✅ yara-x 1.25.0 needs wasmtime ^48.0.10, which allows 48.0.12

To switch, depend on the published crate, run the full tests, and remove the copy, its patch files and its entry in `.github/vendored-crates.toml`. If something is still missing upstream, add it to `drop-when` instead.

This issue is kept up to date by the vendored crate check. Close it to hear about the next release instead.

<!-- vendored-crate: yara-x@1.25.0 -->

