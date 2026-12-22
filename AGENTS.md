# Anulus development

Anulus is a cross-platform Rust workspace with a macOS Swift client. On Linux,
run formatting, Clippy, and tests in the Nix development shell. On macOS, use
the native Rust toolchain and SwiftPM in `apps/macos`: run
`./tools/build-macos-ffi.sh`, then `swift build` / `swift test --no-parallel`,
and check copy with `python3 -B tools/check-macos-copy.py`. Run the public-tree
check (`python3 -B tools/check-public-tree.py`) after staging changes.

Keep engine credentials, personal configuration, machine-specific paths, and
captured sessions outside the repository. The bundled workflow is a generic
starter kit.

The workspace uses AGPL-3.0-only. Pin each direct registry dependency to an
exact version and review its license and the licenses of its dependencies.
Keep commits focused and use short, descriptive commit subjects.
