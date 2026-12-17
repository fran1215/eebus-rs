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

| Commit | Next version | Changelog section |
| ------ | ------------ | ----------------- |
| `feat` | patch below 1.0 (0.1.1 → 0.1.2), minor from 1.0 | Features |
| `fix`, `perf`, `refactor` | patch | Bug fixes, Performance, Refactoring |
| A breaking change (`feat!:`, `fix!:`, ...) | minor below 1.0 (0.1.1 → 0.2.0), major from 1.0 | Its type's, marked **breaking** |
| A changed version requirement in `Cargo.toml` (e.g. `chore(deps)`) | patch | Dependencies |
| `docs`, `test`, `ci`, `build`, `style`, `chore` | no release on their own | Documentation, Tests, Build and CI, Style, Chores |

Below 1.0 this follows how Cargo reads versions: `^0.1.1` accepts 0.1.2 but not 0.2.0, so
users get new features with `cargo update` and breaking changes only when they ask for
them. [cargo-semver-checks](https://github.com/obi1kenobi/cargo-semver-checks) compares the
public API with the last published version, so a breaking change the commits don't
announce still makes a breaking release.

The changelog lists the commits that change a crate; changes to CI, the root README or
this guide are left out, and so are commits that aren't conventional.

## Branches and releases

Work happens on short-lived branches with pull requests into `main`, which needs a pull
request and passing checks. Dependabot proposes its weekly updates the same way.

[release-plz](https://release-plz.dev) makes the releases (`release-plz.toml`,
`.github/workflows/release.yml`):

1. **On every push to `main`**, the *Release PR* job keeps a pull request open with the
   next version and its `CHANGELOG.md` section, when there is something to release. Its
   description lists the changes and the result of cargo-semver-checks.
2. **Merging it** releases: the *Release* job tags the version (`vX.Y.Z`), creates the
   GitHub release with the changelog section as notes, and publishes the crates to
   crates.io.

All crates share the workspace version and are released together. Don't name your own
branches `release-plz-...`: release-plz treats pull requests from them as releases. To see
what the next release would be, run [`release-plz update`](https://release-plz.dev/docs/usage/installation)
locally: it writes the version and the changelog into the working tree without committing.

The *Release PR* job opens the pull request with the `RELEASE_PLZ_TOKEN` secret: a
fine-grained personal access token of the repository owner, for this repository only,
with read and write access to *Contents* and *Pull requests*. Without it, the job uses the
workflow's own token, and then CI doesn't start on the release pull request (closing and
reopening the pull request starts it).

### Publishing to crates.io

The *Release* job publishes with crates.io's
[trusted publishing](https://crates.io/docs/trusted-publishing): crates.io accepts this
repository's `release.yml` without a stored token. Each crate's page on crates.io lists it
under *Settings → Trusted Publishing* (GitHub, owner `fran1215`, repository `eebus-rs`,
workflow `release.yml`, no environment).

Trusted publishing can't create crates, so the first release of a **new crate** needs a
token: create one on crates.io (*Account Settings → API Tokens*, scopes `publish-new` and
`publish-update`, expiring soon), add it as the Actions secret `CARGO_REGISTRY_TOKEN`, and
pass it to the release step in `release.yml` (`CARGO_REGISTRY_TOKEN:
${{ secrets.CARGO_REGISTRY_TOKEN }}` under `env`) for that release. Afterwards, add the
trusted publisher to the new crate, and remove the line, the secret and the token.
crates.io takes at most 5 new crates at once from an account, then 1 every 10 minutes.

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
