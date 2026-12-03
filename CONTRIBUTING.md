# Contributing to eebus-rs

Thank you for helping. Bug reports, interoperability results with other EEBUS
implementations and pull requests are all welcome. For anything larger than a fix, open an
issue first so we can agree on the approach.

## Building and testing

You need Rust 1.87 or later and the OpenSSL development files (`libssl-dev` and
`pkg-config` on Debian and Ubuntu).

```sh
cargo test --workspace
cargo clippy --workspace --all-targets --all-features -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
cargo fmt --all
```

CI runs these on every push and pull request, along with a build at the minimum Rust
version, `cargo deny check` (licenses, advisories and sources; see `deny.toml`) and
`cargo package` for every crate. A pull request needs all of them to pass.

The mDNS tests need multicast networking, so they are ignored by default:

```sh
cargo test -p eebus-ship-tokio -- --ignored
```

## Code guidelines

- **Sans-IO first.** Protocol logic belongs in `eebus-ship`, `eebus-spine` and
  `eebus-usecases`, as state machines without sockets, clocks or threads. The `*-tokio`
  crates only connect them to the network.
- **Every specification feature, as an option.** eebus-rs is a library for many kinds of
  devices. A feature that one application doesn't need is a setting that is off by
  default, not something to leave out.
- **Cite the specification.** Behaviour that follows a specification names the section
  (e.g. `SHIP TS 12.2.2`) in its documentation or comments.
- **Lints.** The workspace `Cargo.toml` enables clippy `pedantic` and `cargo`, a set of
  restriction lints and `missing_docs`. Fix what they find. Where a lint is wrong for a
  piece of code, use `#[expect(lint, reason = "...")]`, never `#[allow]`.
- **Tests** come with every change: unit tests next to the code, protocol scenarios in the
  crates' `tests/` directories.

## Commit messages

Commit messages follow [Conventional Commits](https://www.conventionalcommits.org/), with an
optional scope and gitmoji:

```text
feat(lpc): report the failsafe duration to the Energy Guard
fix(ship): resend the Hello prolongation request in time
ci: cache the cargo-deny advisory database
```

The type decides what a commit means for the next release and where it appears in the
[changelog](CHANGELOG.md):

| Type | Next version | Changelog section |
| ---- | ------------ | ----------------- |
| `feat` | minor (0.1.0 → 0.2.0) | Features |
| `fix`, `perf`, `refactor` | patch (0.1.0 → 0.1.1) | Bug fixes, Performance, Refactoring |
| `chore(deps)`, `ci(deps)` | patch | Dependencies |
| `docs`, `test`, `ci`, `build`, `style`, `chore` | no release on their own | Documentation, Tests, Build and CI, Style, Chores |

A breaking change (`feat!:` or a `BREAKING CHANGE:` footer) bumps the minor version while
eebus-rs is below 1.0.

## Branches and releases

Development happens on `dev`, and pull requests target `dev`. `main` only receives
releases, so it always matches the latest one. Dependabot proposes its weekly updates
against `dev` too.

A release is a pull request from `dev` to `main`:

1. **Open it.** The *Release PR* workflow (`.github/workflows/release-pr.yml`) looks at the
   commits since the last release. If they only touch CI, docs, tests or chores, it titles
   the pull request "Merge dev (no release)". Otherwise it works out the next version,
   commits the version and its changelog section to `dev` as `chore(release): vX.Y.Z`, and
   titles the pull request "Release vX.Y.Z". It does this again on every push to the pull
   request, so pull `dev` before pushing more commits.
2. **Merge it with a merge commit** once the checks pass. Squash and rebase merges would
   give `main` copies of the `dev` commits and make the next release conflict. The
   *Release* workflow (`.github/workflows/release.yml`) then tags the version on `main`,
   creates the GitHub release with the changelog section as notes, and publishes the crates
   to crates.io if the repository has a `CARGO_REGISTRY_TOKEN` secret.

`scripts/prepare-release.sh` is what the workflow runs. It also works locally, and takes a
version to set one by hand (e.g. `scripts/prepare-release.sh 1.0.0`). It needs
[git-cliff](https://git-cliff.org/) and `jq`.

## Regenerating the SPINE model

`crates/eebus-spine-model/src/generated.rs` and `generated/` are produced by
`tools/spine-codegen` from the SPINE XSDs; don't edit them by hand. The XSDs are © EEBus
Initiative e.V. and not part of the repository: download them from
[eebus.org](https://www.eebus.org/media-downloads/) into `doc/XSDs/`, which git ignores.
After changing the generator or the XSDs, run:

```sh
cargo run -p spine-codegen -- doc/XSDs crates/eebus-spine-model/src/generated
```

The generator rejects XSD constructs it doesn't support instead of guessing, and its output
is deterministic, so a regeneration with unchanged inputs produces no diff.

## The logo and banner

`assets/logo.svg`, `assets/banner.svg` and `assets/social-preview.svg` are the sources. The
README shows `assets/banner.webp`, and the repository's social preview (Settings → General)
is `assets/social-preview.png`. Both are rendered from the SVGs with Chrome, which needs
the Noto Sans and JetBrains Mono fonts:

```sh
google-chrome --headless=new --hide-scrollbars --default-background-color=00000000 \
  --force-device-scale-factor=2 --window-size=1280,400 \
  --screenshot=banner.png "file://$PWD/assets/banner.svg"
```

The PNG is then converted to WebP, for example with
`cwebp -q 92 banner.png -o assets/banner.webp`.
