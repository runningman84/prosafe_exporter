# Contributing to prosafe_exporter

Thank you for your interest in contributing! This document outlines the development process, coding standards, and how to submit pull requests.

## Development Setup

### Prerequisites

- Rust 1.70+ (via `rustup`)
- `musl-tools` for Linux static builds: `sudo apt-get install musl-tools`
- `clang`/`mingw` for Windows cross-compilation (optional)

### Building

```bash
# Development build
cargo build

# Release build (static musl)
cargo build --release --target=x86_64-unknown-linux-musl

# Run tests
cargo test

# Check formatting
cargo fmt --all -- --check

# Run clippy
cargo clippy -- -D warnings
```

### Running locally

```bash
# With static target
./target/release/prosafe_exporter --target switch1:eth0 --web.listen-address=:9493

# With config file
./target/release/prosafe_exporter --config example/prosafe_exporter.toml
```

## Commit Message Format

This project uses [Conventional Commits](https://www.conventionalcommits.org/) for automated releases and changelog generation. **All commits must follow this format:**

```
<type>: <description>

[optional body]

[optional footer]
```

### Valid Types

| Type | Description | Version Bump |
|------|-------------|--------------|
| `feat` | A new feature | Minor |
| `fix` | A bug fix | Patch |
| `docs` | Documentation only changes | Patch |
| `style` | Code style changes (formatting, etc.) | None |
| `refactor` | Code refactoring without functionality changes | Patch |
| `perf` | Performance improvements | Patch |
| `test` | Adding or updating tests | None |
| `chore` | Changes to build process or auxiliary tools | None |
| `ci` | CI configuration changes | None |
| `build` | Changes to build system or dependencies | Patch |
| `revert` | Reverts a previous commit | Patch |

### Examples

```
feat: add VLAN topology visualization to web UI

fix: correct NET_RAW capability check for rootless containers

docs: update Docker section in README with setcap alternative

test: add integration test for config file parsing

chore(deps): update tokio to 1.38

feat!: change config file format to YAML

BREAKING CHANGE: TOML config files are no longer supported.
```

### Breaking Changes

For breaking changes, add `!` after the type or include `BREAKING CHANGE:` in the footer:

```
feat!: remove deprecated --probe.vlan flag

BREAKING CHANGE: VLAN probe is now always enabled. Use --probe.vlan=false to disable.
```

## Pull Request Process

1. **Fork** the repository and create your branch from `develop`
2. **Write tests** for any new functionality
3. **Ensure all checks pass**: `cargo test`, `cargo fmt --check`, `cargo clippy`
4. **Write conventional commit messages** - the PR will be validated by commitlint
5. **Submit PR** against the `develop` branch

### PR Requirements

- All commits follow Conventional Commits format
- No merge commits (use squash or rebase)
- Tests pass on Linux and macOS
- Code formatted with `cargo fmt`
- No clippy warnings (`cargo clippy -- -D warnings`)

## Release Process

Releases are fully automated via semantic-release:

1. **Development**: Create PRs against `develop` branch
2. **Merge to Main**: When ready to release, merge `develop` → `main`
3. **Automatic Release**: Semantic-release analyzes commits, determines version, updates CHANGELOG.md and Cargo.toml, creates git tag and GitHub release
4. **Build and Publish**: Multi-arch Docker images built (AMD64 + ARM64), SBOMs generated, vulnerability scans performed, artifacts attached to release

### Version Bump Rules

- `feat:` → Minor version (e.g., 0.3.0 → 0.4.0)
- `fix:`, `perf:`, `refactor:`, `docs:`, `build:` → Patch version (e.g., 0.3.0 → 0.3.1)
- `BREAKING CHANGE:` or `feat!: ` → Major version (e.g., 0.3.0 → 1.0.0)
- `chore:`, `style:`, `test:`, `ci:` → No release

## Code Style

- Follow standard Rust conventions (`rustfmt`)
- Run `cargo clippy -- -D warnings` before committing
- Use meaningful variable and function names
- Document public APIs with doc comments
- Keep functions focused and small

## Testing

```bash
# Run all tests
cargo test

# Run tests with output
cargo test -- --nocapture

# Run specific test
cargo test test_name
```

## Security

Please report security vulnerabilities via GitHub Security Advisories or email the maintainers directly. Do not open public issues for security vulnerabilities.

## License

By contributing, you agree that your contributions will be licensed under the MIT License.