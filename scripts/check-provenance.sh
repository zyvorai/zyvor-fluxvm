#!/usr/bin/env bash
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#
# Reads an image's provenance (JSON) on stdin and fails if it is missing, holds the GitHub event payload, or holds
# anything that looks like an email address. A published image is public, and so is its provenance.
set -euo pipefail
p="$(cat)"
jq -e 'type == "object" and length > 0' >/dev/null <<<"$p" || { echo "check-provenance: no provenance" >&2; exit 1; }
if grep -q 'github_event_payload' <<<"$p"; then
  echo "check-provenance: the provenance holds the GitHub event payload" >&2; exit 1
fi
# The match itself is not printed: the log of a public repository is public too.
if grep -Eq '[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}' <<<"$p"; then
  echo "check-provenance: the provenance holds an email address" >&2; exit 1
fi
