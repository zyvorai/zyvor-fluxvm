#!/usr/bin/env bash
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
# Privileged smoke for the sandbox namespace bridge MAC (crates/fluxvm-network/src/netns.rs).
#
# A Linux bridge drops any frame whose source address equals the bridge's own address
# ("br0: received packet on <port> with own address as source address"). Pinning the namespace
# bridge to the guest's MAC (PR #1124) therefore silenced every sandbox; #1125 derives a separate
# locally administered "02:..." bridge MAC. Unit tests cannot see that, so this reproduces the topology:
#
#   ns fxbs-host  fxbs-h  <--veth-->  fxbs-hp --+
#   ns fxbs-sbx                                  +-- br0 (10.77.0.1/24)
#   ns fxbs-guest fxbs-g  <--veth-->  fxbs-tap -+     (fxbs-g = guest NIC, MAC 52:54:00:aa:bb:01)
#
# Cases:
#   1 default bridge MAC          guest->bridge and host->guest ping succeed
#   2 derived 02:... bridge MAC   guest->bridge and host->guest ping succeed
#   3 bridge MAC == guest MAC     ping must FAIL (negative control: proves the test detects the bug)
#
# Only throwaway namespaces/links named fxbs-* are created; nothing in the host namespace is touched.
set -euo pipefail

if [[ "${EUID}" -ne 0 ]]; then
  echo "run as root (sudo -E $0)" >&2
  exit 2
fi
for cmd in ip ping; do
  command -v "$cmd" >/dev/null || { echo "missing $cmd" >&2; exit 2; }
done

SBX=fxbs-sbx
HOSTNS=fxbs-host
GUESTNS=fxbs-guest
GUEST_MAC=52:54:00:aa:bb:01
DERIVED_MAC=02:aa:bb:cc:dd:ee
FAILS=0

cleanup() {
  for ns in "$SBX" "$HOSTNS" "$GUESTNS"; do
    ip netns del "$ns" 2>/dev/null || true
  done
}
trap cleanup EXIT INT TERM
cleanup

build() {
  local bridge_mac="$1"
  cleanup
  for ns in "$SBX" "$HOSTNS" "$GUESTNS"; do ip netns add "$ns"; done

  ip -n "$SBX" link add br0 type bridge stp_state 0
  [[ -n "$bridge_mac" ]] && ip -n "$SBX" link set dev br0 address "$bridge_mac"

  # uplink: veth whose far end stays on the "host"
  ip link add fxbs-hp netns "$SBX" type veth peer name fxbs-h netns "$HOSTNS"
  # tap stand-in: ns end joins the bridge, far end is the guest NIC with the guest MAC
  ip link add fxbs-tap netns "$SBX" type veth peer name fxbs-g netns "$GUESTNS"
  ip -n "$GUESTNS" link set dev fxbs-g address "$GUEST_MAC"

  ip -n "$SBX" link set fxbs-hp master br0
  ip -n "$SBX" link set fxbs-tap master br0
  ip -n "$SBX" addr add 10.77.0.1/24 dev br0
  ip -n "$HOSTNS" addr add 10.77.0.100/24 dev fxbs-h
  ip -n "$GUESTNS" addr add 10.77.0.2/24 dev fxbs-g

  for l in lo br0 fxbs-hp fxbs-tap; do ip -n "$SBX" link set "$l" up; done
  ip -n "$HOSTNS" link set lo up; ip -n "$HOSTNS" link set fxbs-h up
  ip -n "$GUESTNS" link set lo up; ip -n "$GUESTNS" link set fxbs-g up
  sleep 1
}

pings_ok() {
  ip netns exec "$GUESTNS" ping -c 2 -W 2 -q 10.77.0.1 >/dev/null 2>&1 || return 1
  ip netns exec "$HOSTNS" ping -c 2 -W 2 -q 10.77.0.2 >/dev/null 2>&1 || return 1
}

expect_pass() {
  local name="$1" mac="$2"
  build "$mac"
  if pings_ok; then echo "PASS: $name"; else echo "FAIL: $name (guest<->bridge/host traffic broken)"; FAILS=$((FAILS + 1)); fi
}

expect_pass "default bridge MAC" ""
expect_pass "derived locally administered bridge MAC ($DERIVED_MAC)" "$DERIVED_MAC"

build "$GUEST_MAC"
if pings_ok; then
  echo "FAIL: bridge MAC pinned to guest MAC still passed traffic (negative control did not detect the regression)"
  FAILS=$((FAILS + 1))
else
  echo "PASS: bridge MAC pinned to guest MAC ($GUEST_MAC) is rejected (negative control)"
fi

if [[ "$FAILS" -ne 0 ]]; then
  echo "FAIL: $FAILS case(s) failed"
  exit 1
fi
echo "PASS: netns bridge MAC smoke"
