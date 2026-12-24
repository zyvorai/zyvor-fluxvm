// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! What differs between the two guest architectures QEMU runs here: the machine type, the UEFI firmware and a few
//! device models. KVM guests have the host's architecture; a `qemu_binary` named for one (`qemu-system-aarch64`) decides
//! it, and any other name (`qemu-kvm`) means the host's.

use fluxvm_core::{config::Config, model::CreateVmRequest};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuestArch {
    X86_64,
    Aarch64,
}

impl GuestArch {
    pub fn of(qemu_binary: &str) -> Self {
        let name = Path::new(qemu_binary)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("");
        if name.contains("aarch64") {
            Self::Aarch64
        } else if name.contains("x86_64") || cfg!(not(target_arch = "aarch64")) {
            Self::X86_64
        } else {
            Self::Aarch64
        }
    }

    /// The unversioned machine type alias.
    pub fn machine(self) -> &'static str {
        match self {
            Self::X86_64 => "q35",
            Self::Aarch64 => "virt",
        }
    }

    /// The `-machine` value. `smm` is what OVMF's variable service needs on x86; `virt` has no SMM, and needs the GIC
    /// version the host has (the default GICv2 does not exist on most arm64 hosts).
    pub fn machine_arg(self, machine_type: &str, firmware: bool) -> String {
        match self {
            Self::X86_64 if firmware => format!("{machine_type},accel=kvm,smm=on"),
            Self::X86_64 => format!("{machine_type},accel=kvm"),
            Self::Aarch64 => format!("{machine_type},accel=kvm,gic-version=max"),
        }
    }

    /// The display, and on `virt` (which has no PS/2 controller) the keyboard and pointer VNC input needs.
    pub fn display_args(self) -> Vec<String> {
        let devices: &[&str] = match self {
            // `std` is the most broadly compatible QEMU VGA model across guest OSes.
            Self::X86_64 => return vec!["-vga".into(), "std".into()],
            Self::Aarch64 => &[
                "virtio-gpu-pci",
                "qemu-xhci,id=usb0",
                "usb-kbd,bus=usb0.0",
                "usb-tablet,bus=usb0.0",
            ],
        };
        devices
            .iter()
            .flat_map(|d| ["-device".to_string(), d.to_string()])
            .collect()
    }

    pub fn tpm_device(self) -> &'static str {
        match self {
            Self::X86_64 => "tpm-crb",
            Self::Aarch64 => "tpm-tis-device",
        }
    }

    /// `pvpanic` alone is an ISA device.
    pub fn pvpanic_device(self) -> &'static str {
        match self {
            Self::X86_64 => "pvpanic",
            Self::Aarch64 => "pvpanic-pci",
        }
    }
}

/// Where distributions install AAVMF as `(code, vars template)`, both sized for `virt`'s 64 MiB pflash.
const AAVMF: [(&str, &str); 3] = [
    (
        "/usr/share/AAVMF/AAVMF_CODE.fd",
        "/usr/share/AAVMF/AAVMF_VARS.fd",
    ),
    (
        "/usr/share/edk2/aarch64/QEMU_EFI-pflash.raw",
        "/usr/share/edk2/aarch64/vars-template-pflash.raw",
    ),
    (
        "/usr/share/qemu/aavmf-aarch64-code.bin",
        "/usr/share/qemu/aavmf-aarch64-vars.bin",
    ),
];

fn installed_aavmf() -> Option<(PathBuf, PathBuf)> {
    AAVMF
        .iter()
        .map(|(c, v)| (PathBuf::from(c), PathBuf::from(v)))
        .find(|(c, v)| c.exists() && v.exists())
}

/// The UEFI code image a VM boots with: the request's, else the host's. arm64 has no BIOS, so a `virt` VM without a
/// direct kernel falls back to the distribution's AAVMF.
pub fn firmware_code(cfg: &Config, req: &CreateVmRequest) -> Option<PathBuf> {
    req.firmware
        .clone()
        .or_else(|| cfg.qemu_ovmf_code.clone())
        .or_else(|| match GuestArch::of(&cfg.qemu_binary) {
            GuestArch::Aarch64 if req.kernel.is_none() => installed_aavmf().map(|(c, _)| c),
            _ => None,
        })
}

/// The variable store a new VM's own copy is made from.
pub fn firmware_vars_template(cfg: &Config) -> Option<PathBuf> {
    cfg.qemu_ovmf_vars_template
        .clone()
        .or_else(|| match GuestArch::of(&cfg.qemu_binary) {
            GuestArch::Aarch64 => installed_aavmf().map(|(_, v)| v),
            GuestArch::X86_64 => None,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_binary_name_decides_the_architecture() {
        assert_eq!(
            GuestArch::of("/usr/bin/qemu-system-aarch64"),
            GuestArch::Aarch64
        );
        assert_eq!(GuestArch::of("qemu-system-x86_64"), GuestArch::X86_64);
    }

    #[test]
    fn only_x86_gets_smm_and_vga() {
        assert_eq!(
            GuestArch::X86_64.machine_arg("q35", true),
            "q35,accel=kvm,smm=on"
        );
        assert_eq!(
            GuestArch::Aarch64.machine_arg("virt", true),
            "virt,accel=kvm,gic-version=max"
        );
        assert!(
            !GuestArch::Aarch64
                .display_args()
                .contains(&"-vga".to_string())
        );
    }
}
