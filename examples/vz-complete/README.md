# `vz` example specs

VM specs that exercise the Mac (`vz`) options. Apple silicon with a [source build](../../README.md#quickstart-on-a-mac).

| File | Shows |
|------|-------|
| `macos-install-provisioned.json` | macOS install from an IPSW with `provision_*` and a first-boot account fallback |
| `linux-asif-overlay.json` | ASIF overlay disk, custom Virtio, Rosetta, USB controller |
| `linux-vmnet-udp.json` | Named shared vmnet and TCP/UDP port forwards |
| `linux-nested-usb.json` | Nested virtualization, several USB controllers, clipboard and audio |

Edit the image path in the spec, then:

```bash
fluxctl vm-spec check --offline examples/vz-complete/linux-asif-overlay.json   # lint, no daemon
fluxctl create --spec examples/vz-complete/linux-asif-overlay.json     # from the repository root
```

ASIF overlays and custom Virtio need macOS 27. Shared vmnet and physical USB passthrough also need entitlements that an ad hoc
signed build does not have. What has been run on hardware: [docs/macos.md](../../docs/macos.md#what-is-verified).
