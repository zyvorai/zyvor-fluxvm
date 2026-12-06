# shellcheck shell=bash
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#
# For tests that boot the hypervisor on a private copy of a guest disk, without `fluxctl create`. The guest agent
# fails closed without a token, so provision one the way fluxvm does for its own VMs: a random secret in the
# disk at /etc/fluxvm-guest-agent.token (root:root, 0600) before first boot. Every request must then carry it.
#
#   provision_agent_token DISK TOKEN_FILE   # DISK: flat ext4 image; writes the new secret to TOKEN_FILE (0600)
#
# Needs debugfs (e2fsprogs).
provision_agent_token() {
  local disk="$1" token_file="$2" guest=/etc/fluxvm-guest-agent.token
  (umask 077; od -An -N32 -tx1 /dev/urandom | tr -d ' \n' >"$token_file") || return 1
  printf '%s\n' "rm $guest" "write $token_file $guest" "sif $guest mode 0100600" "sif $guest uid 0" "sif $guest gid 0" \
    | debugfs -w -f - "$disk" >/dev/null 2>&1
  # debugfs exits 0 even when a command fails, so read the file back.
  [ -s "$token_file" ] && [ "$(debugfs -R "cat $guest" "$disk" 2>/dev/null)" = "$(cat "$token_file")" ]
}
