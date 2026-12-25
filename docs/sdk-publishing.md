# Publishing the SDKs

None of the SDKs has been published. This page says what is ready, what a release would do, and what to decide first.

| SDK | Package name | Directory | Registry state (checked 2026-12-25) |
|---|---|---|---|
| Python | `fluxvm` | `python/` | PyPI answered 404: the name was not taken. It is not reserved |
| TypeScript | `@zyvorai/fluxvm` | `typescript/` | npm answered 404. Publishing needs the `zyvorai` npm scope; who owns it was not checked |
| Go | `github.com/zyvorai/fluxvm/go` | `go/` | `go get ...@main` resolves. No `go/vX.Y.Z` tag exists |

## Decide before the first release

1. **Licence.** All three ship the [Zyvor Production Licence v2.0](https://github.com/zyvorai/zyvor-fluxvm/blob/main/LICENSE), which requires a paid Order before the
   first copy or installation. A public registry lets anyone download the package. Confirm that is intended.
   pkg.go.dev does not render documentation for licences it does not recognise as redistributable.
2. **Versions.** Python and TypeScript are `0.1.0`, independent of the FluxVM release number.
3. **Go module path.** It names the repository's former name and depends on GitHub's redirect, which would stop if a
   new `zyvorai/fluxvm` repository were created. Moving to `github.com/zyvorai/zyvor-fluxvm/go` breaks existing
   imports (including `terraform-provider-fluxvm`), so it is cheapest before the first tag.

## Check the packages

```bash
scripts/check-sdk-packages.sh     # needs python3 with venv, node/npm, go; publishes nothing
```

It builds the Python wheel and sdist, runs `twine check`, installs the wheel into a fresh environment and imports it;
packs the npm tarball, installs it into an empty project, imports and type-checks it; builds a small Go program against
`go/`; and checks that each package's `LICENSE` matches the repository's.

## Release steps (not done, and not automated)

There is no release workflow for the SDKs, and this repository's workflows use no PyPI or npm token for them. By hand,
from a clean checkout of `main`:

```bash
# Python: bump `version` in python/pyproject.toml and `__version__` in python/fluxvm/__init__.py
python -m build python && twine check python/dist/* && twine upload python/dist/*

# TypeScript: bump `version` in typescript/package.json and the lock file
cd typescript && npm ci && npm test && npm publish      # publishConfig sets public access

# Go: a tag is the release
git tag go/v0.1.0 && git push origin go/v0.1.0
```

A version cannot be replaced once uploaded to PyPI or npm, and the Go proxy caches a tag permanently.

## What is and is not proven

- **Checked:** the packages build and install from the built artifacts; unit tests run against mock servers in CI.
- **Partly checked:** the Python and Go SDKs have live tests; CI runs the process-sandbox ones against a real daemon.
- **Not checked:** the TypeScript SDK has never run against a real daemon. No package has been installed from a
  registry, because none is on one.
