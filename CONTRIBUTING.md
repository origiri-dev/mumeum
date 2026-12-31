$macro.generated\_by(self::path)

# Contributing to Mumeum

## Documentation Policy

- All Markdown files (`README.md`, `AGENTS.md`, `CONTRIBUTING.md`, etc.) are generated build artifacts.
Never edit `.md` files directly.
- Always edit the source `.tmt` files under `tmtroot/`.
- Run `just docs` (or `tomet export .`) to regenerate Markdown files, and verify with `just docs-check`.

## Commit Convention

All commits must follow the Conventional Commits format: `type(scope): description`.

## Verification

Before committing or submitting changes, ensure all checks pass:

- `cargo check --workspace`
- `cargo test --workspace`
- `just docs-check`

