# Source code for the GPL and other copyleft components

The Zyvor Production Licence covers Zyvor's own software. It does not restrict any right you have in the components
below under their own licences.

## FluxVM eBPF programs (GPL-2.0-only)

`fluxvm_*.bpf.o` are built from sources marked `SPDX-License-Identifier: GPL-2.0-only`. The corresponding source,
with the build script, is included next to this file in the package (`share/source/bpf/`) and in the container image
(`/usr/share/fluxvm/source/bpf/`). The GPL-2.0 text is in the image at `/usr/share/common-licenses/GPL-2`.

## Ubuntu packages in the container image

The image adds unmodified Ubuntu 24.04 packages to the FluxVM binaries, among them QEMU, bpftool (from
`linux-tools-generic`), iproute2, dnsmasq, nftables and util-linux, several of them under the GPL or LGPL.

- Each package's licence: `/usr/share/doc/<package>/copyright` in the image.
- Exact binary and source package versions: `/usr/share/fluxvm/licenses/UBUNTU-PACKAGES.tsv` in the image.
- Source: `apt-get source <source-package>=<source-version>` with Ubuntu's `deb-src` repositories, or
  `https://launchpad.net/ubuntu/+source/<source-package>/<source-version>`.

## Written offer

For at least three years from the date you received this image or package, Zyvor AI Labs Private Limited will give
any third party, for no more than the cost of physically performing the distribution, a complete machine-readable
copy of the corresponding source of any GPL or LGPL component distributed in it. Write to sales@zyvor.dev and name
the image digest or package version.
