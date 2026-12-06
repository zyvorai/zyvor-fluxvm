# 05. Images, catalog and warm pools

**Goal:** refer to images by name, require signatures, and keep VMs booted in advance.

## Where images come from

`image` in a spec can be a file path or a catalog name. FluxVM also knows built-in names such as `debian-13` that it
downloads from the internet (see `fluxctl run --help`). **Downloading built-in images was not run while writing this.**
To import or build images see [Import images](../../IMPORT-IMAGES.md), `fluxctl build-image --help` and
[OCI disk images](../../oci-disk-images.md) (`fluxctl image push` and `pull-disk`; **not run while writing this**).

## The catalog

Point the config at a catalog file. TOML tables go after the top-level keys, so appending is fine:

```bash
cat >> $T/fluxvm.toml <<EOF

[catalog]
path = "$T/catalog.json"
EOF
```

Until the first entry is written, `fluxctl config check` warns that `catalog.path` does not exist (builds up to 0.4.26-rc.2
report it as an error).

```bash
fluxctl catalog list                                  # []
fluxctl catalog add noble --source $T/img/noble.img
fluxctl -o table list-images                          # NAME FORMAT SIGNED_BY READ_ONLY
```

`add` hashes the file and prints the entry (`name`, `source`, `sha256`, `format`, `read_only`). `--source` can also be an
`http(s)://` URL (**not run while writing this**). Now a spec can say `"image": "noble"`.

Lock, copy, export and remove:

```console
$ fluxctl catalog lock noble
$ fluxctl catalog remove noble
Error: catalog entry 'noble' is read-only; clear it first
$ fluxctl catalog clone noble noble-test      # the copy is read-only too
$ fluxctl catalog unlock noble-test
$ fluxctl catalog remove noble-test
{"removed":"noble-test"}
$ fluxctl catalog unlock noble
$ fluxctl catalog export noble /home/you/fluxvm-tutorial/noble-copy.img
{"exported":"/home/you/fluxvm-tutorial/noble-copy.img"}
$ fluxctl catalog clean
{"removed":[]}
```

`fluxctl image-status noble` shows one entry, including `signature_valid` and `signed_by`.

## Signed images

Generate a key pair:

```bash
fluxctl catalog keygen
```

It prints a private key (keep it secret) and a public key. Add the public key as a trusted signer:

```toml
[[catalog.trusted_signers]]
name = "tutorial"
public_key = "PASTE_THE_PUBLIC_KEY"
```

`keygen` prints this block ready to paste, with `name = "CHANGE_ME"`. From then on, unsigned entries are refused:

```console
Error: resolving image from catalog
Caused by:
    catalog entry 'noble' has no signature, but trusted_signers is configured
```

Sign the entry. `sign --catalog-file` appends to the file, so remove the unsigned entry of the same name first:

```bash
fluxctl catalog remove noble
SHA=$(sha256sum $T/img/noble.img | cut -d' ' -f1)
fluxctl catalog sign --key "$PRIVATE_KEY" --name noble --source $T/img/noble.img --sha256 "$SHA" \
  --distro ubuntu --version 24.04 --arch x86_64 --catalog-file $T/catalog.json
fluxctl -o table list-images           # SIGNED_BY shows tutorial
```

A VM with `"image": "noble"` then creates normally. A private key on a command line is visible to other users of the
machine and lands in shell history; sign on a machine you trust.

To turn signing off again, delete the `[[catalog.trusted_signers]]` block. More:
[image catalog and signing](../../operations.md#image-catalog--signing).

## Warm pools

A pool keeps a number of VMs created and **paused**, ready to be claimed.

```bash
cat > $T/pool.json <<EOF
{
  "name": "tut-pool",
  "size": 2,
  "template": {
    "name": "ignored",
    "backend": "qemu",
    "image": "$T/img/noble.img",
    "vcpus": 1,
    "memory_mib": 768,
    "network": {"mode": "user"}
  }
}
EOF
```

Run pools with the daemon (start it as in [chapter 10](10-daemon-api-studio.md)) so that claimed members are replaced.
Over REST:

```bash
U=http://127.0.0.1:47788
curl -s -H 'Content-Type: application/json' -d @$T/pool.json $U/v1/pools          # 201
sleep 10
curl -s -H 'Content-Type: application/json' -d '{"name":"claimed-rest","ttl_seconds":600}' \
  $U/v1/pools/tut-pool/claim
curl -s $U/v1/pools
fluxctl pool delete tut-pool                       # removes unclaimed members
fluxctl delete claimed-rest
```

(These requests assume no API tokens are configured yet.) The claim returns the VM, now `running`, with `expires_at` set.
The pool list shows `size`, `members`, `claimed_total`, `ready` and `pending`. Claiming immediately after creating the
pool answers:

```json
{"error":"pool 'tut-pool' has no ready members right now — try again shortly, or increase its size","code":"BAD_REQUEST"}
```

The CLI form:

```bash
fluxctl pool create --spec $T/pool.json
fluxctl pool list
fluxctl pool get tut-pool
fluxctl pool claim tut-pool --vm-name claimed-1 --ttl-seconds 600
fluxctl pool resize tut-pool --size 1
fluxctl pool delete tut-pool
```

(`--ttl-seconds` on the CLI claim was not used in the captured run.) A CLI `claim` prints the claimed VM and then stays
until its replacement is booted and paused; the REST claim returns at once and the daemon refills the pool.

**How warm is warm?** Without the guest agent in the template, FluxVM watches the serial console and pauses a member
after a login prompt and 10 s of quiet (45 s of quiet without a prompt, 180 s at most), so filling a pool takes at
least as long as a boot. With `"agent": {"enabled": true}` the pool waits for the agent before pausing (this needs the
setup in chapter 04 and was **not run while writing this**). See [warm pools](../../warm-pools.md).

## What can go wrong

| You see | Fix |
|---|---|
| `has no signature, but trusted_signers is configured` | sign the entry, or remove the signer |
| `no ready members right now` | wait for backfill, or increase `size` |
| the host runs out of memory | a pool of N paused VMs still holds their memory; size it accordingly |

Next: [disks](06-disks.md).
