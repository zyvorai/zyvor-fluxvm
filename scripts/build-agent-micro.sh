#!/usr/bin/env bash
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#
# Build the agent-micro image: Debian 13's arm64 cloud image with the static fluxvm-guest-agent installed and enabled.
# This is scripts/build-guest-image.sh pinned to DISTRO=debian-13 ARCH=arm64, writing OUT_DIR/agent-micro-arm64.raw
# (the name the Mac catalog entry and docs/agent-micro.md use). For other distros and architectures, run
# scripts/build-guest-image.sh directly. Same environment (AGENT_BIN, BASE, TRIM) and usage:
#
#   sudo scripts/build-agent-micro.sh [OUT_DIR]
set -euo pipefail
exec env DISTRO=debian-13 ARCH=arm64 OUT_NAME=agent-micro-arm64.raw \
  "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/build-guest-image.sh" "$@"
