# `fluxctl scan`: CVE scanning of OCI images

Scan a local OCI image for known vulnerabilities. The command never contacts a
registry or a vulnerability feed: it reads package databases out of the image
layers and matches them against an advisory file you provide.

Related: `fluxctl image scan` ([image-supply-chain.md](image-supply-chain.md))
does the same matching against FluxVM's cached advisory file after pulling an
image into the store. `fluxctl scan` is the standalone entry point: it can also
read an [OCI image layout](https://github.com/opencontainers/image-spec/blob/main/image-layout.md)
directory, and it takes the advisory file on the command line.

## Usage

```bash
fluxctl scan <image|layout> \
  [--advisories FILE] \
  [--format table|json|sarif] \
  [--severity LOW|MEDIUM|HIGH|CRITICAL] \
  [--fail-on SEV] \
  [--offline] \
  [--platform linux/amd64|linux/arm64]
```

- `layout` is a directory with `index.json` (and usually `oci-layout` and
  `blobs/sha256/...`).
- `image` is a reference, digest, or 12+ character digest prefix already present
  in the FluxVM image store (`fluxctl oci pull` / a previous `image scan`).
- `--advisories` is a JSON or YAML file. When it is omitted, the cached file at
  `<state_dir>/oci/advisories.json` is used (the same file `fluxctl image scan
  --update` writes). A sample is in [examples/scan/advisories.yaml](../examples/scan/advisories.yaml).
- `--severity` hides findings below that level. `--fail-on` still judges every
  finding, so a CI gate cannot be silenced by a display filter.
- `--offline` is accepted for flag compatibility with `fluxctl image scan`.
  This command never pulls.

## SARIF output

`--format sarif` prints a [SARIF 2.1.0](https://docs.oasis-open.org/sarif/sarif/v2.1.0/sarif-v2.1.0.html)
log for code-scanning dashboards:

```bash
fluxctl scan ./oci-layout --advisories examples/scan/advisories.yaml --format sarif > scan.sarif
```

- One rule per advisory id and one result per affected package. `CRITICAL` and `HIGH` are
  level `error`, `MEDIUM` is `warning`, `LOW` and unknown are `note`.
- The location of every result is the image reference or layout path as given (an image has no
  source line to point at); the package and version are in `logicalLocations`.
- With no advisory data, `invocations[0].executionSuccessful` is `false` and a notification says
  nothing was checked, so an empty result list is not read as a clean image.
- `--severity` and `--fail-on` behave as with the other formats. With `--fail-on` the exit code can
  be non-zero, so a CI step that uploads the file must run even when the scan step fails.

## Advisory file

Each record is one affected range of one package:

| Field | Meaning |
|---|---|
| `id` | CVE / advisory id |
| `package` | Binary package name as it appears in dpkg / apk |
| `ecosystem` | `deb`, `apk`, or `*` |
| `severity` | `LOW`, `MEDIUM`, `HIGH`, `CRITICAL` (any case) |
| `introduced` | First affected version (inclusive). Omit to mean “from the beginning”. |
| `fixed` | First fixed version (exclusive). Omit if there is no fix. |
| `ranges` | Optional list of `{introduced, fixed}` when one id covers several ranges. |
| `summary` | One-line description |

The file may be a fluxvm document (`{ "advisories": [ ... ] }`), a bare list of
those records, or OSV records (the same shapes `fluxctl image scan --update`
already accepts). YAML and JSON are both accepted.

Version comparison for `deb` and `apk` follows dpkg order (`epoch:upstream-revision`,
including `~` for pre-releases). Other ecosystems use a generic dotted-number
order.

## How a scan runs

1. **Resolve** the target: open the layout’s `index.json` (picking `--platform`
   or this host’s architecture, or the only image in the index) or look up the
   reference in the local store.
2. **Inventory** packages by walking the image layers in order, honouring
   whiteouts, and reading:
   - Debian/Ubuntu: `var/lib/dpkg/status` and `var/lib/dpkg/status.d/*`
   - Alpine: `lib/apk/db/installed`
   - Python and Node package metadata, when present
   - RPM databases are noted, not parsed
3. **Match** each package against the advisory list (name, ecosystem, version
   range).
4. **Report** in a table or as JSON. Notes (for example an unreadable RPM
   database) are included.

## Exit codes (for CI)

| Code | Meaning |
|---|---|
| 0 | Success, or no finding at `--fail-on` or worse (also when `--fail-on` is omitted) |
| 1 | At least one finding at `--fail-on` or worse; or the command itself failed |
| 2 | `--fail-on` was given but there is no advisory data to judge by |

```bash
fluxctl scan ./oci-layout --advisories examples/scan/advisories.yaml --fail-on HIGH
```

## Phases

| Phase | Status |
|---|---|
| Layout + local-store inventory (dpkg, apk) and local advisory matching | Done in this change |
| YAML/JSON advisories, table/JSON output, `--severity`, `--fail-on` | Done in this change |
| RPM package parsing | Not started (presence is reported) |
| Pluggable backends (Grype, Trivy, or an OSV database) and scheduled DB refresh | Not started |
| SARIF output (`--format sarif`) | Done; not yet uploaded to a real code-scanning service |
| Scanning a running VM’s rootfs | Not started |

Kiri-style parity for a local `fluxctl scan` is the first phase. A later phase
can add an optional exec backend (Grype/Trivy) or a cached OSV database without
changing the CLI.
