# Anulus development

Anulus is a Linux Rust workspace. Run formatting, Clippy, and tests in the Nix
development shell. Run the public-tree check after staging changes.

Keep engine credentials, personal configuration, machine-specific paths, and
captured sessions outside the repository. The bundled workflow is a generic
starter kit.

The workspace uses AGPL-3.0-only. Pin each direct registry dependency to an
exact version and review its license and the licenses of its dependencies.
Keep commits focused and use short, descriptive commit subjects.
