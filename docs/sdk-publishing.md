# Publishing the SDKs

The three SDKs are to be published. **None has been published yet.**

| SDK | Package name | Directory | Registry state (public APIs, checked 2026-12-25) |
|---|---|---|---|
| Python | `fluxvm` | `python/` | PyPI and TestPyPI answered 404: the name is not taken. It is not reserved |
| TypeScript | `@zyvorai/fluxvm` | `typescript/` | npm answered 404, and "Scope not found" for `zyvorai`: no user or organization of that name was visible. Only creating it proves it is free. (The `zyvor` scope belongs to someone else) |
| Go | `github.com/zyvorai/zyvor-fluxvm/go` | `go/` | No `go/vX.Y.Z` tag exists |

## Licence

All three ship the [Zyvor Production Licence v2.0](https://github.com/zyvorai/zyvor-fluxvm/blob/main/LICENSE), which
allows 60 days of evaluation and use on up to 3 nodes, production included, without an Order ([Free Use Addendum](https://github.com/zyvorai/zyvor-fluxvm/blob/main/FREE-USE-ADDENDUM.md)); beyond that a paid Order is required. A public registry lets anyone download a package; the
download grants no licence. The package descriptions and READMEs say so. npm metadata reads `SEE LICENSE IN LICENSE`,
Python `LicenseRef-Zyvor-Production-2.0`. pkg.go.dev does not render documentation for licences it does not recognise
as redistributable.

## Versions and the Go module path

Python and TypeScript are `0.1.0`, independent of the FluxVM release number. The Go module was
`github.com/zyvorai/fluxvm/go` before the repository was renamed; code that imports the old path must change.

## Check the packages

```bash
scripts/check-sdk-packages.sh     # needs python3 with venv, node/npm, go; publishes nothing
```

It builds the Python wheel and sdist, runs `twine check`, installs the wheel into a fresh environment and imports it;
packs the npm tarball, installs it into an empty project, imports and type-checks it; builds a small Go program against
`go/`; and checks that each package's `LICENSE` matches the repository's. With `SDK_DIST_DIR` set it keeps the tested
wheel, sdist and tarball.

## One-time setup (owner)

Do these before the first run with `dry_run` off.

**GitHub.** In `zyvorai/zyvor-fluxvm`, Settings, Environments, create `pypi`, `npm` and `go-release`. For each, add a
required reviewer and limit deployment branches to `main`. A workflow run creates a missing environment with no
protection, so create them first.

**PyPI**

1. Sign in at pypi.org with 2FA on. If Zyvor has a PyPI organization, decide now whether it should own the project.
2. Account sidebar, **Publishing**, add a pending GitHub publisher:
   - PyPI project name: `fluxvm`
   - Owner: `zyvorai`
   - Repository name: `zyvor-fluxvm`
   - Workflow name: `release-sdks.yml`
   - Environment name: `pypi`
3. Release soon after: a pending publisher does **not** reserve the name.

**npm.** A trusted publisher can only be added to a package that already exists, so the first version is published by
hand with 2FA. A hand publish carries no provenance, so publish a release candidate by hand and let the workflow publish
`0.1.0`.

1. Sign in at npmjs.com with 2FA on. **Add an Organization**, name `zyvorai`, free plan (public packages). If the name
   is refused, stop: the package name in the repository has to change.
2. From a clean checkout of `main`:

   ```bash
   cd typescript
   npm ci && npm test
   npm version 0.1.0-rc.0 --no-git-tag-version
   npm login
   npm publish --access public --tag next
   git checkout package.json package-lock.json
   ```

3. On the package page, Settings, **Trusted Publisher**, GitHub Actions:
   - Organization or user: `zyvorai`
   - Repository: `zyvor-fluxvm`
   - Workflow filename: `release-sdks.yml`
   - Environment name: `npm`
   - Allowed actions: enable `npm publish` (otherwise only `npm stage publish` is allowed)
4. npm expires a new trusted publisher that has not published successfully within 2 days: run the release in that time.
5. After the first successful workflow publish, Settings, **Publishing access**: "Require two-factor authentication and
   disallow tokens".

**Go** needs no registry account. The release is the tag the workflow pushes.

## Release

[`release-sdks.yml`](https://github.com/zyvorai/zyvor-fluxvm/blob/main/.github/workflows/release-sdks.yml) is started
by hand and `dry_run` is on by default: it tests and builds the packages and keeps them as the `sdk-packages` artifact.

```bash
gh workflow run release-sdks.yml --ref main                                          # dry run
gh workflow run release-sdks.yml --ref main -f dry_run=false -f go_version=0.1.0     # all three
```

`-f sdk=python|typescript|go` releases one. With `sdk=all` and no `go_version`, Go is skipped. Each publishing job
waits for approval in its environment.

For later releases, first merge the version bump: `version` in `python/pyproject.toml` and `__version__` in
`python/fluxvm/__init__.py`; `version` in `typescript/package.json` and its lock file. A version cannot be replaced
once uploaded to PyPI or npm, so a job fails if its version is already there; release the others one at a time. The Go
proxy caches a tag permanently.

## What is and is not proven

- **Checked:** the packages build and install from the built artifacts; unit tests run against mock servers in CI.
- **Partly checked:** the Python and Go SDKs have live tests; CI runs the process-sandbox ones against a real daemon.
- **Not checked:** `release-sdks.yml` has never been run. The TypeScript SDK has never run against a real daemon. No
  package has been installed from a registry, because none is on one.
