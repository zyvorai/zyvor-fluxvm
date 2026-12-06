// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
//
// Runtime control of the guest's network link: `VZNetworkDevice.attachment` can be replaced while the guest runs, so a
// machine can be cut off (every card), reconnected, or have its primary card moved to NAT or a bridge, with no reboot.
// While the link is off the vsock egress proxy refuses and drops its connections too: it is the other way out.
// The guest agent (vsock) keeps working.
import Foundation
import Virtualization

final class NetworkLinkState {
    private let lock = NSLock()
    private var off = false
    private var egress: Set<Int32> = []
    var mode = "default"
    /// Attachments as configured at launch, by card index; the target of `default`.
    var configured: [VZNetworkDeviceAttachment?] = []
    var isOff: Bool { lock.lock(); defer { lock.unlock() }; return off }

    func setOff(_ value: Bool) {
        lock.lock(); defer { lock.unlock() }
        off = value
        if value { for fd in egress { shutdown(fd, SHUT_RDWR) } }
    }

    /// False when the link is off: the caller must not serve the connection.
    func trackEgress(_ fd: Int32) -> Bool {
        lock.lock(); defer { lock.unlock() }
        if off { return false }
        egress.insert(fd)
        return true
    }

    func untrackEgress(_ fd: Int32) { lock.lock(); egress.remove(fd); lock.unlock() }
}

extension Runner {
    /// The attachment card `index` gets in `mode`; nil is an unplugged cable.
    private func linkAttachment(mode: String, interface: String?, index: Int) throws -> VZNetworkDeviceAttachment? {
        let original = index < link.configured.count ? link.configured[index] : nil
        switch mode {
        case "default": return original
        case "off": return nil
        // Moving applies to the primary card; private-network cards keep their switch.
        case "nat": return index == 0 ? VZNATNetworkDeviceAttachment() : original
        case "bridge":
            guard index == 0 else { return original }
            // Checked first: plugging in a bridge without the entitlement ends the runner, and the machine with it.
            guard fluxHasEntitlement("com.apple.vm.networking") else {
                throw modernError("bridged networking needs a runner signed with the com.apple.vm.networking entitlement (see docs/macos.md)")
            }
            guard let name = interface, !name.isEmpty else { throw modernError("bridge needs an interface name") }
            guard let iface = VZBridgedNetworkInterface.networkInterfaces.first(where: { $0.identifier == name }) else {
                throw modernError("bridge interface \(name) not found; available: " +
                    VZBridgedNetworkInterface.networkInterfaces.map { $0.identifier }.joined(separator: ", "))
            }
            return VZBridgedNetworkDeviceAttachment(interface: iface)
        default: throw modernError("network mode must be default, off, nat or bridge")
        }
    }

    /// Before the start: records the configured attachments and the stored mode, which gates the egress proxy at once.
    /// The cards themselves are left alone: a card that has no attachment, or a different kind, when the machine starts
    /// cannot be given its network later (macOS 27.3: no carrier, or "Internal Network Error").
    func prepareNetworkMode(_ machine: VZVirtualMachine) {
        link.configured = machine.networkDevices.map { $0.attachment }
        link.mode = cfg.network_mode ?? "default"
        link.setOff(link.mode == "off")
    }

    /// The moment the machine has started (before its OS has loaded a network driver), or while a restored one is still
    /// paused: puts the cards in the stored mode. A mode that cannot be applied leaves the machine unplugged.
    func applyNetworkMode(_ machine: VZVirtualMachine) {
        if link.mode == "default" { return }
        do {
            let next = try machine.networkDevices.indices.map { try linkAttachment(mode: link.mode, interface: cfg.network_interface, index: $0) }
            for (device, attachment) in zip(machine.networkDevices, next) { device.attachment = attachment }
            emit(["event": "network-set", "mode": link.mode])
        } catch {
            link.setOff(true)
            for device in machine.networkDevices { device.attachment = nil }
            emit(["event": "network-error", "mode": link.mode, "error": error.localizedDescription])
            link.mode = "off"
        }
    }

    /// `network-set` {mode, interface?} and `network-status`.
    func networkControl(_ o: [String: Any], set: Bool) -> [String: Any] {
        guard let machine = vm else { return ["ok": false, "error": "no VM yet (state: \(state))"] }
        if set {
            guard let mode = o["mode"] as? String else { return ["ok": false, "error": "network-set needs mode"] }
            let devices = machine.networkDevices
            // A machine with no card still has a link to cut and restore: its egress proxy.
            if devices.isEmpty && mode != "off" && mode != "default" { return ["ok": false, "error": "this VM has no network card"] }
            do {
                // Resolve every card first, so a bad interface name changes nothing.
                let next = try devices.indices.map { try linkAttachment(mode: mode, interface: o["interface"] as? String, index: $0) }
                link.setOff(mode == "off")
                for (device, attachment) in zip(devices, next) { device.attachment = attachment }
            } catch { return ["ok": false, "error": error.localizedDescription] }
            link.mode = mode
            emit(["event": "network-set", "mode": mode])
        }
        return ["ok": true, "mode": link.mode, "cards": machine.networkDevices.count,
                "attached": machine.networkDevices.filter { $0.attachment != nil }.count]
    }
}
