// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Which cloud, if any, is this host, and can it run KVM guests?
//!
//! Detection reads DMI/SMBIOS strings under `/sys/class/dmi/id`. It never calls a metadata service: those are
//! reachable only from the VM, answer only to the right headers, and are exactly what a guest must not reach. The
//! optional instance-type probe lives in `fluxctl` behind `--probe-metadata`.
//!
//! Everything here takes a `root` directory (`/` in production) so tests build a fake `/sys`, `/proc` and `/dev`
//! under a temp directory instead of reading the real host. **Proof level: unit-tested against fixtures written from
//! the vendors' documented DMI strings; never run on a real AWS, GCP or Azure VM.**

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::path::Path;

/// The chassis asset tag Azure sets on every VM (documented by Microsoft for Azure Linux agent detection).
pub const AZURE_CHASSIS_ASSET_TAG: &str = "7783-7084-3265-9085-8269-3286-77";

/// The addresses a guest must never reach through the host: the link-local instance-metadata service of AWS, GCP
/// and Azure (and the Azure and AWS IPv6 forms), and Azure's wire server.
pub const METADATA_V4: [&str; 2] = ["169.254.169.254", "168.63.129.16"];
pub const METADATA_V6: [&str; 1] = ["fd00:ec2::254"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CloudProvider {
    Aws,
    Gcp,
    Azure,
    /// No cloud recognised: bare metal, another cloud, or a hypervisor that does not fill DMI.
    Unknown,
}

impl CloudProvider {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Aws => "aws",
            Self::Gcp => "gcp",
            Self::Azure => "azure",
            Self::Unknown => "unknown",
        }
    }
    /// Human name for reports.
    pub fn display(self) -> &'static str {
        match self {
            Self::Aws => "AWS (EC2)",
            Self::Gcp => "Google Cloud (Compute Engine)",
            Self::Azure => "Microsoft Azure",
            Self::Unknown => "unknown or bare metal",
        }
    }
    pub fn is_cloud(self) -> bool {
        self != Self::Unknown
    }
}

/// The DMI strings we look at. Missing or unreadable files are `None`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct DmiFacts {
    pub sys_vendor: Option<String>,
    pub product_name: Option<String>,
    pub chassis_asset_tag: Option<String>,
    pub board_vendor: Option<String>,
    pub product_version: Option<String>,
    pub bios_vendor: Option<String>,
}

fn read_trim(p: &Path) -> Option<String> {
    let t = std::fs::read_to_string(p).ok()?;
    let t = t.trim();
    (!t.is_empty()).then(|| t.to_owned())
}

/// Read `<root>/sys/class/dmi/id/*`.
pub fn read_dmi(root: &Path) -> DmiFacts {
    let d = root.join("sys/class/dmi/id");
    DmiFacts {
        sys_vendor: read_trim(&d.join("sys_vendor")),
        product_name: read_trim(&d.join("product_name")),
        chassis_asset_tag: read_trim(&d.join("chassis_asset_tag")),
        board_vendor: read_trim(&d.join("board_vendor")),
        product_version: read_trim(&d.join("product_version")),
        bios_vendor: read_trim(&d.join("bios_vendor")),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Detection {
    pub provider: CloudProvider,
    /// The DMI fields that decided it, for the report ("sys_vendor=Amazon EC2").
    pub evidence: Vec<String>,
    /// AWS `.metal` products announce themselves in `product_name`; there KVM is native, not nested.
    pub bare_metal_instance: bool,
}

fn eq_ci(a: &Option<String>, b: &str) -> bool {
    a.as_deref().is_some_and(|v| v.eq_ignore_ascii_case(b))
}
fn contains_ci(a: &Option<String>, b: &str) -> bool {
    a.as_deref()
        .is_some_and(|v| v.to_ascii_lowercase().contains(&b.to_ascii_lowercase()))
}

/// Decide the provider from DMI strings alone.
pub fn detect(d: &DmiFacts) -> Detection {
    let mut evidence = Vec::new();
    let mut hit = |name: &str, v: &Option<String>| {
        if let Some(v) = v {
            evidence.push(format!("{name}={v}"));
        }
    };
    // AWS Nitro: "Amazon EC2" as vendor (and BIOS/board vendor). Older Xen-based instances report
    // product_version "...amazon" with bios_vendor "Xen".
    if eq_ci(&d.sys_vendor, "Amazon EC2")
        || eq_ci(&d.board_vendor, "Amazon EC2")
        || eq_ci(&d.bios_vendor, "Amazon EC2")
        || (contains_ci(&d.product_version, "amazon") && eq_ci(&d.bios_vendor, "Xen"))
    {
        hit("sys_vendor", &d.sys_vendor);
        hit("product_name", &d.product_name);
        hit("bios_vendor", &d.bios_vendor);
        hit("product_version", &d.product_version);
        let metal = d
            .product_name
            .as_deref()
            .is_some_and(|p| p.to_ascii_lowercase().ends_with(".metal"));
        return Detection {
            provider: CloudProvider::Aws,
            evidence,
            bare_metal_instance: metal,
        };
    }
    if eq_ci(&d.product_name, "Google Compute Engine") {
        hit("sys_vendor", &d.sys_vendor);
        hit("product_name", &d.product_name);
        return Detection {
            provider: CloudProvider::Gcp,
            evidence,
            bare_metal_instance: false,
        };
    }
    // Microsoft Corporation alone is also Hyper-V on a desk; the asset tag is what marks Azure.
    if eq_ci(&d.sys_vendor, "Microsoft Corporation")
        && d.chassis_asset_tag.as_deref() == Some(AZURE_CHASSIS_ASSET_TAG)
    {
        hit("sys_vendor", &d.sys_vendor);
        hit("chassis_asset_tag", &d.chassis_asset_tag);
        return Detection {
            provider: CloudProvider::Azure,
            evidence,
            bare_metal_instance: false,
        };
    }
    Detection {
        provider: CloudProvider::Unknown,
        evidence,
        bare_metal_instance: false,
    }
}

/// Detect from the real or a fixture root.
pub fn detect_at(root: &Path) -> Detection {
    detect(&read_dmi(root))
}

// ---- nested virtualization ---------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct NestedParam {
    /// `kvm_intel` or `kvm_amd`.
    pub module: &'static str,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VirtFacts {
    pub kvm_exists: bool,
    pub kvm_usable: bool,
    pub cpu_vmx: bool,
    pub cpu_svm: bool,
    /// `None` when neither module is loaded.
    pub nested_param: Option<NestedParam>,
}

fn param_enabled(raw: &str) -> bool {
    matches!(raw.trim(), "Y" | "y" | "1")
}

/// Read `<root>/dev/kvm`, `<root>/proc/cpuinfo` and `<root>/sys/module/kvm_{intel,amd}/parameters/nested`.
pub fn read_virt(root: &Path) -> VirtFacts {
    let kvm = root.join("dev/kvm");
    let kvm_exists = kvm.exists();
    let kvm_usable = kvm_exists
        && std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&kvm)
            .is_ok();
    let cpuinfo = std::fs::read_to_string(root.join("proc/cpuinfo")).unwrap_or_default();
    let flags: Vec<&str> = cpuinfo
        .lines()
        .find(|l| l.starts_with("flags"))
        .and_then(|l| l.split_once(':'))
        .map(|(_, f)| f.split_whitespace().collect())
        .unwrap_or_default();
    let nested_param = [("kvm_intel", "kvm_intel"), ("kvm_amd", "kvm_amd")]
        .iter()
        .find_map(|(dir, module)| {
            let t = std::fs::read_to_string(
                root.join("sys/module").join(dir).join("parameters/nested"),
            )
            .ok()?;
            Some(NestedParam {
                module,
                enabled: param_enabled(&t),
            })
        });
    VirtFacts {
        kvm_exists,
        kvm_usable,
        cpu_vmx: flags.contains(&"vmx"),
        cpu_svm: flags.contains(&"svm"),
        nested_param,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PreflightLevel {
    Ok,
    Warn,
    Fail,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Preflight {
    pub level: PreflightLevel,
    pub summary: String,
    /// The individual observations (flags, module parameter), always listed.
    pub observed: Vec<String>,
    /// Provider-specific steps; present when not Ok.
    pub remediation: Option<String>,
}

/// What to do when a cloud VM has no usable KVM. Wording follows `docs/cloud/running-on-clouds.md`; every vendor claim
/// there is **[verify]** and stays marked here, because nobody has launched these sizes.
pub fn remediation(provider: CloudProvider) -> &'static str {
    match provider {
        CloudProvider::Aws => {
            "Use an instance type that supports nested virtualization, or a `.metal` instance. AWS documents nested \
             virtualization (CpuOptions NestedVirtualization=enabled) on selected 8th-generation Intel types \
             (c8i, m8i, r8i); Graviton is not supported [verify the current family list and Region in the EC2 \
             User Guide]."
        }
        CloudProvider::Gcp => {
            "Enable nested virtualization on the instance (Compute Engine: `--enable-nested-virtualization` or \
             the advancedMachineFeatures setting) and use an Intel family: not E2, not Arm, AMD only where the \
             page lists it (N4D) [verify]. An organization policy constraint can disable the feature."
        }
        CloudProvider::Azure => {
            "Use a VM size that supports nested virtualization: Dv3/Dsv3 or Ev3/Esv3, and newer series reported \
             by third parties (Dv4, Dv5, Ev4, Ev5, Fsv2); B-series and A-series are reported unsupported, and \
             the Trusted Launch security type is reported incompatible, so choose Standard [verify on the \
             per-series size page]."
        }
        CloudProvider::Unknown => {
            "Enable hardware virtualization (VT-x or AMD-V) in the firmware, or run on a host that exposes it."
        }
    }
}

/// Judge KVM readiness of a recognised cloud host. `vm_backend_required` is whether FluxVM needs a VM backend on
/// this host at all; when it does, a missing `/dev/kvm` is red, otherwise yellow.
pub fn preflight(det: &Detection, v: &VirtFacts, vm_backend_required: bool) -> Preflight {
    let provider = det.provider;
    let mut observed = vec![format!(
        "/dev/kvm: {}",
        match (v.kvm_exists, v.kvm_usable) {
            (true, true) => "present, openable",
            (true, false) => "present, not openable by this user",
            _ => "absent",
        }
    )];
    observed.push(format!(
        "cpu flags: vmx={} svm={}",
        if v.cpu_vmx { "yes" } else { "no" },
        if v.cpu_svm { "yes" } else { "no" }
    ));
    observed.push(match v.nested_param {
        Some(p) => format!(
            "{}.nested: {}",
            p.module,
            if p.enabled { "enabled" } else { "disabled" }
        ),
        None => "kvm_intel/kvm_amd nested parameter: module not loaded".into(),
    });
    let bad = if vm_backend_required {
        PreflightLevel::Fail
    } else {
        PreflightLevel::Warn
    };
    let cpu_virt = v.cpu_vmx || v.cpu_svm;
    let metal = if det.bare_metal_instance {
        " (a .metal instance: KVM is native here)"
    } else {
        ""
    };
    if v.kvm_usable {
        // The `nested` parameter only decides whether guests may run their own hypervisor, so it is a note.
        let nested_off = v.nested_param.is_some_and(|p| !p.enabled);
        if nested_off {
            return Preflight {
                level: PreflightLevel::Warn,
                summary: format!(
                    "{}: /dev/kvm works{metal}, but nested guests (a hypervisor inside a FluxVM guest) are off",
                    provider.display()
                ),
                observed,
                remediation: Some(
                    "Only needed if guests run their own KVM (for example k3s plus Kairon inside a guest): \
                     `echo 'options kvm_intel nested=1' | sudo tee /etc/modprobe.d/kvm-nested.conf` (kvm_amd \
                     for AMD), then reload the module with no VMs running."
                        .into(),
                ),
            };
        }
        return Preflight {
            level: PreflightLevel::Ok,
            summary: format!("{}: /dev/kvm is usable{metal}", provider.display()),
            observed,
            remediation: None,
        };
    }
    if !cpu_virt {
        return Preflight {
            level: bad,
            summary: format!(
                "{}: this VM does not expose vmx/svm, so KVM cannot work here",
                provider.display()
            ),
            observed,
            remediation: Some(remediation(provider).into()),
        };
    }
    if !v.kvm_exists {
        let module = if v.cpu_svm { "kvm_amd" } else { "kvm_intel" };
        return Preflight {
            level: bad,
            summary: format!(
                "{}: the CPU exposes virtualization but /dev/kvm is missing (module not loaded?)",
                provider.display()
            ),
            observed,
            remediation: Some(format!(
                "Run `sudo modprobe {module}`; if it fails, read `dmesg | grep -i kvm`. If the module loads and \
                 /dev/kvm still does not appear, the instance does not allow nested virtualization. {}",
                remediation(provider)
            )),
        };
    }
    Preflight {
        level: bad,
        summary: format!(
            "{}: /dev/kvm exists but this user cannot open it read-write",
            provider.display()
        ),
        observed,
        remediation: Some(
            "Run as root, or add the user to the `kvm` group (`sudo usermod -aG kvm $USER`) and log in again."
                .into(),
        ),
    }
}

// ---- the metadata guard switch -----------------------------------------------------------------------------------

/// `network.block_metadata_from_guests`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GuardMode {
    /// On when a cloud is detected, unchanged otherwise.
    #[default]
    Auto,
    On,
    Off,
}

impl GuardMode {
    /// Whether the guard should be installed on a host of this provider.
    pub fn wanted(self, provider: CloudProvider) -> bool {
        match self {
            Self::On => true,
            Self::Off => false,
            Self::Auto => provider.is_cloud(),
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::On => "true",
            Self::Off => "false",
        }
    }
}

impl Serialize for GuardMode {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Auto => s.serialize_str("auto"),
            Self::On => s.serialize_bool(true),
            Self::Off => s.serialize_bool(false),
        }
    }
}

impl<'de> Deserialize<'de> for GuardMode {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Bool(bool),
            Str(String),
        }
        match Raw::deserialize(d)? {
            Raw::Bool(true) => Ok(Self::On),
            Raw::Bool(false) => Ok(Self::Off),
            Raw::Str(s) => match s.trim().to_ascii_lowercase().as_str() {
                "auto" => Ok(Self::Auto),
                "true" | "on" | "yes" => Ok(Self::On),
                "false" | "off" | "no" => Ok(Self::Off),
                other => Err(serde::de::Error::custom(format!(
                    "network.block_metadata_from_guests must be true, false or \"auto\", not {other:?}"
                ))),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fixture(dmi: &[(&str, &str)]) -> tempfile::TempDir {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("sys/class/dmi/id");
        fs::create_dir_all(&d).unwrap();
        for (k, v) in dmi {
            fs::write(d.join(k), format!("{v}\n")).unwrap();
        }
        t
    }

    #[test]
    fn aws_nitro_is_recognised_and_metal_is_flagged() {
        let t = fixture(&[
            ("sys_vendor", "Amazon EC2"),
            ("product_name", "m8i.xlarge"),
            ("bios_vendor", "Amazon EC2"),
            ("board_vendor", "Amazon EC2"),
        ]);
        let d = detect_at(t.path());
        assert_eq!(d.provider, CloudProvider::Aws);
        assert!(!d.bare_metal_instance);
        assert!(d.evidence.contains(&"sys_vendor=Amazon EC2".to_string()));
        let m = fixture(&[("sys_vendor", "Amazon EC2"), ("product_name", "m5.metal")]);
        assert!(detect_at(m.path()).bare_metal_instance);
    }

    #[test]
    fn aws_xen_is_recognised_by_version_and_bios() {
        let t = fixture(&[
            ("sys_vendor", "Xen"),
            ("product_version", "4.11.amazon"),
            ("bios_vendor", "Xen"),
        ]);
        assert_eq!(detect_at(t.path()).provider, CloudProvider::Aws);
        // plain Xen is not AWS
        let x = fixture(&[("sys_vendor", "Xen"), ("bios_vendor", "Xen")]);
        assert_eq!(detect_at(x.path()).provider, CloudProvider::Unknown);
    }

    #[test]
    fn gcp_is_recognised() {
        let t = fixture(&[
            ("sys_vendor", "Google"),
            ("product_name", "Google Compute Engine"),
            ("bios_vendor", "Google"),
        ]);
        let d = detect_at(t.path());
        assert_eq!(d.provider, CloudProvider::Gcp);
        assert!(
            d.evidence
                .iter()
                .any(|e| e.contains("Google Compute Engine"))
        );
    }

    #[test]
    fn azure_needs_the_asset_tag_not_just_microsoft() {
        let t = fixture(&[
            ("sys_vendor", "Microsoft Corporation"),
            ("product_name", "Virtual Machine"),
            ("chassis_asset_tag", AZURE_CHASSIS_ASSET_TAG),
        ]);
        assert_eq!(detect_at(t.path()).provider, CloudProvider::Azure);
        let hv = fixture(&[
            ("sys_vendor", "Microsoft Corporation"),
            ("product_name", "Virtual Machine"),
            ("chassis_asset_tag", "None"),
        ]);
        assert_eq!(detect_at(hv.path()).provider, CloudProvider::Unknown);
    }

    #[test]
    fn bare_metal_missing_dmi_and_other_clouds_are_unknown() {
        let t = fixture(&[
            ("sys_vendor", "Dell Inc."),
            ("product_name", "PowerEdge R740"),
        ]);
        let d = detect_at(t.path());
        assert_eq!(d.provider, CloudProvider::Unknown);
        assert!(d.evidence.is_empty());
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(detect_at(empty.path()).provider, CloudProvider::Unknown);
        let qemu = fixture(&[
            ("sys_vendor", "QEMU"),
            ("product_name", "Standard PC (Q35)"),
        ]);
        assert_eq!(detect_at(qemu.path()).provider, CloudProvider::Unknown);
    }

    fn virt_fixture(kvm: bool, cpuinfo: &str, nested: Option<(&str, &str)>) -> tempfile::TempDir {
        let t = tempfile::tempdir().unwrap();
        if kvm {
            fs::create_dir_all(t.path().join("dev")).unwrap();
            fs::write(t.path().join("dev/kvm"), "").unwrap();
        }
        fs::create_dir_all(t.path().join("proc")).unwrap();
        fs::write(t.path().join("proc/cpuinfo"), cpuinfo).unwrap();
        if let Some((m, v)) = nested {
            let p = t.path().join("sys/module").join(m).join("parameters");
            fs::create_dir_all(&p).unwrap();
            fs::write(p.join("nested"), v).unwrap();
        }
        t
    }

    const VMX: &str = "processor\t: 0\nflags\t\t: fpu vme vmx sse\n";
    const SVM: &str = "processor\t: 0\nflags\t\t: fpu svm sse\n";
    const NONE: &str = "processor\t: 0\nflags\t\t: fpu vme sse\n";

    fn det(p: CloudProvider) -> Detection {
        Detection {
            provider: p,
            evidence: vec![],
            bare_metal_instance: false,
        }
    }

    #[test]
    fn virt_facts_read_flags_param_and_kvm() {
        let t = virt_fixture(true, VMX, Some(("kvm_intel", "Y\n")));
        let v = read_virt(t.path());
        assert!(v.kvm_exists && v.kvm_usable && v.cpu_vmx && !v.cpu_svm);
        assert_eq!(
            v.nested_param,
            Some(NestedParam {
                module: "kvm_intel",
                enabled: true
            })
        );
        let a = read_virt(virt_fixture(false, SVM, Some(("kvm_amd", "0\n"))).path());
        assert!(!a.kvm_exists && a.cpu_svm);
        assert!(!a.nested_param.unwrap().enabled);
        assert_eq!(
            read_virt(virt_fixture(false, NONE, None).path()).nested_param,
            None
        );
    }

    #[test]
    fn healthy_cloud_host_is_ok_and_nested_off_is_only_yellow() {
        let ok = read_virt(virt_fixture(true, VMX, Some(("kvm_intel", "Y"))).path());
        let p = preflight(&det(CloudProvider::Gcp), &ok, true);
        assert_eq!(p.level, PreflightLevel::Ok);
        assert!(p.remediation.is_none());
        let off = read_virt(virt_fixture(true, VMX, Some(("kvm_intel", "N"))).path());
        let p = preflight(&det(CloudProvider::Gcp), &off, true);
        assert_eq!(
            p.level,
            PreflightLevel::Warn,
            "required or not, nested=N never fails"
        );
        assert!(p.remediation.unwrap().contains("nested=1"));
    }

    #[test]
    fn no_cpu_virt_flags_is_red_only_when_a_backend_is_required() {
        let v = read_virt(virt_fixture(false, NONE, None).path());
        for (provider, needle) in [
            (CloudProvider::Aws, ".metal"),
            (CloudProvider::Gcp, "enable-nested-virtualization"),
            (CloudProvider::Azure, "Dv3"),
        ] {
            let red = preflight(&det(provider), &v, true);
            assert_eq!(red.level, PreflightLevel::Fail);
            let fix = red.remediation.unwrap();
            assert!(fix.contains(needle), "{provider:?}: {fix}");
            assert!(fix.contains("[verify"), "verify marker kept: {fix}");
            assert_eq!(
                preflight(&det(provider), &v, false).level,
                PreflightLevel::Warn
            );
        }
    }

    #[test]
    fn flags_without_dev_kvm_points_at_modprobe_for_the_right_cpu() {
        let intel = read_virt(virt_fixture(false, VMX, None).path());
        let p = preflight(&det(CloudProvider::Aws), &intel, true);
        assert_eq!(p.level, PreflightLevel::Fail);
        assert!(p.remediation.unwrap().contains("modprobe kvm_intel"));
        let amd = read_virt(virt_fixture(false, SVM, None).path());
        assert!(
            preflight(&det(CloudProvider::Azure), &amd, true)
                .remediation
                .unwrap()
                .contains("modprobe kvm_amd")
        );
    }

    #[test]
    fn unopenable_kvm_is_a_permission_problem() {
        let v = VirtFacts {
            kvm_exists: true,
            kvm_usable: false,
            cpu_vmx: true,
            cpu_svm: false,
            nested_param: None,
        };
        let p = preflight(&det(CloudProvider::Aws), &v, false);
        assert_eq!(p.level, PreflightLevel::Warn);
        assert!(p.remediation.unwrap().contains("kvm"));
    }

    #[test]
    fn guard_mode_parses_bool_and_strings_and_decides() {
        #[derive(Deserialize)]
        struct T {
            m: GuardMode,
        }
        let p = |s: &str| toml::from_str::<T>(s).map(|t| t.m);
        assert_eq!(p("m = true").unwrap(), GuardMode::On);
        assert_eq!(p("m = false").unwrap(), GuardMode::Off);
        assert_eq!(p("m = \"auto\"").unwrap(), GuardMode::Auto);
        assert_eq!(p("m = \"true\"").unwrap(), GuardMode::On);
        assert!(p("m = \"sometimes\"").is_err());
        // default and decisions
        assert_eq!(GuardMode::default(), GuardMode::Auto);
        assert!(GuardMode::Auto.wanted(CloudProvider::Aws));
        assert!(!GuardMode::Auto.wanted(CloudProvider::Unknown));
        assert!(GuardMode::On.wanted(CloudProvider::Unknown));
        assert!(!GuardMode::Off.wanted(CloudProvider::Azure));
    }

    #[test]
    fn config_default_leaves_non_cloud_hosts_unchanged() {
        let c = crate::config::Config::default();
        assert_eq!(c.network.block_metadata_from_guests, GuardMode::Auto);
        let c: crate::config::Config =
            toml::from_str("[network]\nblock_metadata_from_guests = false\n").unwrap();
        assert_eq!(c.network.block_metadata_from_guests, GuardMode::Off);
    }
}
