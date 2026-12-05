# Homebrew package (withdrawn)

**The Homebrew formula and the prebuilt macOS tarballs were withdrawn after 0.4.21.** `brew install zyvorai/tap/fluxvm` does
not work for new installs, and a version tag no longer builds or attaches a macOS package. On a Mac,
[build from source](../../README.md#quickstart-on-a-mac).

The packaging code is kept:

| File | What it does |
|---|---|
| `fluxvm.rb` | The formula (`fluxctl`, the signed `fluxvm-vz-runner`, helpers and a `brew services` entry) |
| `scripts/package-macos.sh` | Builds `target/package/fluxvm-<version>-macos-arm64.tar.gz` (`--profile debug` for a quick build). Needs a `guestkit` checkout next to the repository |
| `.github/workflows/release-macos.yml` | Manual runs only; with a tag input it attaches the package to that release (a draft if new) |
| `scripts/update-homebrew-formula.sh <version> <tarball>` | Fills the formula's version and checksum |

If packages are published again: publish the release before updating the formula (a draft's assets cannot be downloaded, and
`releases/latest` skips drafts). Developer ID signing and notarization happen only when credentials exist
([macos-signing.md](../../docs/macos-signing.md), `scripts/check-macos-release-secrets.sh`). Do not strip or re-sign the
runner: its signature carries the `com.apple.security.virtualization` entitlement. Linux packages are described in
[linux-package.md](../../docs/linux-package.md).
