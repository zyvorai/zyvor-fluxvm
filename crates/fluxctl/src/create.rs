// Copyright 2027 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `fluxctl create` without a hand-written spec: `--name` and `--image` start a `vz` VM request, and the `--apple-*`
//! style flags fill in `apple.*` fields. With `--spec` the flags are applied on top of the file.

use anyhow::{Context, Result, bail};
use clap::{Args, ValueEnum};
use serde_json::{Value, json};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum GuestOs {
    Linux,
    Macos,
}

fn image_help() -> String {
    format!(
        "Built-in image name ({}), catalog name, or disk image path. For a macOS guest: the IPSW path, or `macos` for Apple's newest",
        fluxvm_image::builtin::names()
    )
}

#[derive(Args, Debug, Default)]
#[command(group(clap::ArgGroup::new("source").args(["spec", "name", "image"]).required(true).multiple(true)))]
pub struct CreateArgs {
    /// Create the VM even though another one already has this name (they can then only be told apart by id).
    #[arg(long)]
    pub allow_duplicate_name: bool,
    /// JSON spec file (the REST create body). Flags below override its fields.
    #[arg(long)]
    pub spec: Option<PathBuf>,
    /// VM name; together with `--image` no spec file is needed (a `vz` VM on a Mac).
    #[arg(long)]
    pub name: Option<String>,
    #[arg(long, help = image_help())]
    pub image: Option<PathBuf>,
    /// Login user written by cloud-init. With a built-in image and no spec file the default is your user name.
    #[arg(long, value_name = "NAME")]
    pub user: Option<String>,
    /// File holding an SSH public key for that user, repeatable. With a built-in image and no spec file the default
    /// is your first `~/.ssh` key (one is generated if you have none). Without one, a `vz` Linux guest with a user
    /// still authorises the daemon's key, which `exec`, `ssh` and `port-forward` on this machine log in with.
    #[arg(long = "ssh-key", value_name = "FILE")]
    pub ssh_key: Vec<PathBuf>,
    /// Guest host name (default for a built-in image: the VM name).
    #[arg(long, value_name = "NAME")]
    pub hostname: Option<String>,
    /// Virtual CPUs (default: 2).
    #[arg(long)]
    pub vcpus: Option<u8>,
    /// Memory in MiB (default: 2048).
    #[arg(long)]
    pub memory_mib: Option<u64>,
    /// Root disk size in GiB (default: the image's own size, which leaves little free space in a cloud image).
    #[arg(long)]
    pub disk_size_gib: Option<u64>,
    /// Size class, `NAME` or `NAME:VERSION` (`fluxctl instancetype ls`). It sets vcpus and memory, so it
    /// cannot be combined with `--vcpus`/`--memory-mib`.
    #[arg(long, value_name = "NAME[:VERSION]")]
    pub instancetype: Option<String>,
    /// Device and firmware defaults by name (`fluxctl preference ls`); settings in the spec win.
    #[arg(long, value_name = "NAME")]
    pub preference: Option<String>,
    /// Guest OS on the `vz` backend (`apple.guest_os`).
    #[arg(long, value_enum)]
    pub guest: Option<GuestOs>,
    /// Open the guest's console window.
    #[arg(long)]
    pub window: bool,
    /// Initial display, `WIDTHxHEIGHT` or `WIDTHxHEIGHT@PPI` (`apple.display_*`).
    #[arg(long, value_name = "WxH[@PPI]")]
    pub display: Option<String>,
    /// Number of displays for a macOS guest (1-8).
    #[arg(long)]
    pub displays: Option<u8>,
    /// Expose the host Rosetta runtime to a Linux guest.
    #[arg(long)]
    pub rosetta: bool,
    /// Linux guest SPICE clipboard sharing.
    #[arg(long)]
    pub clipboard: bool,
    /// Expose the host microphone to the guest.
    #[arg(long)]
    pub microphone: bool,
    /// Guest→host vsock service, repeatable: `PORT=metadata`, `PORT=telemetry` (answered by the runner) or `PORT=socket:NAME`
    /// (relayed to the host Unix socket for NAME; see `apple.vsock_services`).
    #[arg(long = "vsock-service", value_name = "PORT=KIND")]
    pub vsock_service: Vec<String>,
    /// Do not play guest audio on the host.
    #[arg(long)]
    pub mute: bool,
    /// Nested virtualization for a Linux guest (macOS 15+ host).
    #[arg(long)]
    pub nested_virtualization: bool,
    /// EFI Secure Boot with the default keys for a Linux guest (macOS 27+).
    #[arg(long)]
    pub secure_boot: bool,
    /// The `virtio-flux` custom Virtio device for a Linux guest (macOS 27+; see guest/virtio-flux).
    #[arg(long)]
    pub custom_virtio: bool,
    /// Add an XHCI controller so USB devices can be hot-attached.
    #[arg(long)]
    pub usb_controller: bool,
    /// No USB keyboard and pointer behind a Linux guest's screen (`apple.usb_input`): needed to restore memory
    /// snapshots of a guest whose kernel has no USB drivers. Already the default for the built-in `kali` image.
    #[arg(long)]
    pub no_usb_input: bool,
    /// Number of XHCI controllers (USB buses, 1-4); implies --usb-controller.
    #[arg(long, value_name = "N")]
    pub usb_controllers: Option<u8>,
    /// Sparse ASIF overlay for guest writes (macOS 27+).
    #[arg(long)]
    pub asif_overlay: bool,
    /// Install a macOS guest from the IPSW before first boot.
    #[arg(long)]
    pub install: bool,
    /// Boot a macOS guest into Recovery.
    #[arg(long)]
    pub recovery: bool,
    /// Bridge the guest onto this host interface (for example `en0`).
    #[arg(long, value_name = "IFACE")]
    pub bridge: Option<String>,
    /// macOS 27 first-boot account: full name, user name and a file holding the password.
    #[arg(long, value_name = "NAME")]
    pub provision_full_name: Option<String>,
    /// macOS 27 first-boot account: user name (needs `--provision-password-file`).
    #[arg(long, value_name = "NAME", requires = "provision_password_file")]
    pub provision_username: Option<String>,
    /// macOS 27 first-boot account: file holding the password.
    #[arg(long, value_name = "FILE", requires = "provision_username")]
    pub provision_password_file: Option<PathBuf>,
    /// Log the provisioned macOS account in at boot.
    #[arg(long)]
    pub provision_auto_login: bool,
    /// Turn on Remote Login (ssh) in the provisioned macOS guest.
    #[arg(long)]
    pub provision_remote_login: bool,
}

/// `WIDTHxHEIGHT` or `WIDTHxHEIGHT@PPI`.
fn parse_display(s: &str) -> Result<(u32, u32, Option<u32>)> {
    let (dims, ppi) = match s.split_once('@') {
        Some((d, p)) => (d, Some(p.parse::<u32>().context("display ppi")?)),
        None => (s, None),
    };
    let (w, h) = dims
        .split_once(['x', 'X'])
        .context("display must be WIDTHxHEIGHT or WIDTHxHEIGHT@PPI")?;
    Ok((
        w.parse().context("display width")?,
        h.parse().context("display height")?,
        ppi,
    ))
}

/// The user name and public key a built-in image gets when none are named: yours.
fn own_login() -> Result<(String, String)> {
    let home = PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?);
    let user = std::env::var("USER")
        .ok()
        .filter(|u| !u.is_empty() && u != "root")
        .unwrap_or_else(|| "fluxvm".into());
    let (key, _) = crate::run::ssh_key(&home)?;
    Ok((user, key))
}

/// `--user`, `--ssh-key` and `--hostname` as `cloud_init` fields. A stock built-in Linux image has no way in without
/// them, so a flags-only create of one fills in your own user and key.
fn apply_login(
    obj: &mut serde_json::Map<String, Value>,
    a: &CreateArgs,
    own: impl FnOnce() -> Result<(String, String)>,
) -> Result<()> {
    let builtin = a.spec.is_none()
        && !matches!(a.guest, Some(GuestOs::Macos))
        && a.image
            .as_ref()
            .and_then(|i| i.to_str())
            .is_some_and(|i| fluxvm_image::builtin::find(i).is_some());
    let mut keys = Vec::new();
    for f in &a.ssh_key {
        let k = std::fs::read_to_string(f).with_context(|| format!("reading {}", f.display()))?;
        if !k.trim_start().starts_with(['s', 'e']) {
            bail!("--ssh-key {}: not an SSH public key", f.display());
        }
        keys.extend(
            k.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_owned),
        );
    }
    let mut user = a.user.clone();
    if builtin && (user.is_none() || keys.is_empty()) {
        let (own_user, own_key) = own()?;
        user.get_or_insert(own_user);
        if keys.is_empty() {
            keys.push(own_key);
        }
    }
    if user.is_none() && keys.is_empty() && a.hostname.is_none() {
        return Ok(());
    }
    let ci = obj
        .entry("cloud_init")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .context("cloud_init must be an object")?;
    if let Some(u) = user {
        ci.insert("user".into(), json!(u));
    }
    if !keys.is_empty() {
        ci.insert("ssh_authorized_keys".into(), json!(keys));
    }
    if let Some(h) = a
        .hostname
        .clone()
        .or_else(|| a.name.clone().filter(|_| builtin))
    {
        ci.insert("hostname".into(), json!(h));
    }
    Ok(())
}

/// The REST create body: the spec file (or a fresh `vz` request) with every flag that was given applied on top.
pub fn create_body(a: &CreateArgs) -> Result<Value> {
    create_body_for(a, own_login, cfg!(target_os = "macos"))
}

/// What `--name` and `--image` start from when there is no `--spec`. On a Mac that is a `vz` VM. Anywhere else it used to be
/// `vz` too, so `create --image debian-13` on Linux made a VM record that could only fail ("the Apple runner was not found") and
/// stayed in the list as a failed VM. Now the daemon picks the backend (QEMU on Linux), with user-mode networking and the
/// loopback SSH forward `fluxctl run` also adds, because a user-mode guest has no address on the host.
fn default_body(is_mac: bool, name: Option<&str>) -> Value {
    if is_mac {
        return json!({"backend": "vz"});
    }
    let mut forwards = vec![];
    if let Some(port) =
        name.and_then(|n| crate::vm_net::pick_ssh_port(n, &crate::vm_net::loopback_port_free))
    {
        forwards.push(json!({"host_port": port, "guest_port": 22, "host_addr": "127.0.0.1"}));
    }
    json!({"backend": "auto", "network": {"mode": "user", "forwards": forwards}})
}

fn create_body_for(
    a: &CreateArgs,
    own: impl FnOnce() -> Result<(String, String)>,
    is_mac: bool,
) -> Result<Value> {
    let mut body = match &a.spec {
        Some(p) => serde_json::from_slice::<Value>(
            &std::fs::read(p).with_context(|| format!("reading {}", p.display()))?,
        )?,
        None => default_body(is_mac, a.name.as_deref()),
    };
    let obj = body
        .as_object_mut()
        .context("the spec must be a JSON object")?;
    if let Some(n) = &a.name {
        obj.insert("name".into(), json!(n));
    }
    if let Some(i) = &a.image {
        obj.insert("image".into(), json!(i));
    }
    if a.spec.is_none() && (!obj.contains_key("name") || !obj.contains_key("image")) {
        bail!(
            "without --spec both --name and --image are required, for example:\n  fluxctl create --name dev --image debian-13\nBuilt-in images: {}",
            fluxvm_image::builtin::names()
        );
    }
    apply_login(obj, a, own)?;
    if let Some(v) = a.vcpus {
        obj.insert("vcpus".into(), json!(v));
    }
    if let Some(v) = a.memory_mib {
        obj.insert("memory_mib".into(), json!(v));
    }
    if let Some(v) = &a.instancetype {
        obj.insert("instancetype".into(), json!(v));
    }
    if let Some(v) = &a.preference {
        obj.insert("preference".into(), json!(v));
    }
    if let Some(v) = a.disk_size_gib {
        obj.insert("disk_size_gib".into(), json!(v));
    }

    if a.secure_boot {
        obj.insert("secure_boot".into(), json!(true));
    }

    let mut apple = serde_json::Map::new();
    if let Some(g) = a.guest {
        apple.insert(
            "guest_os".into(),
            json!(match g {
                GuestOs::Linux => "linux",
                GuestOs::Macos => "macos",
            }),
        );
    }
    if let Some(d) = &a.display {
        let (w, h, ppi) = parse_display(d)?;
        apple.insert("display_width".into(), json!(w));
        apple.insert("display_height".into(), json!(h));
        if let Some(p) = ppi {
            apple.insert("display_ppi".into(), json!(p));
        }
    }
    if let Some(n) = a.usb_controllers {
        apple.insert("usb_controllers".into(), json!(n));
    }
    if let Some(n) = a.displays {
        apple.insert("display_count".into(), json!(n));
    }
    for (on, key) in [
        (a.window, "window"),
        (a.rosetta, "rosetta"),
        (a.clipboard, "clipboard"),
        (a.microphone, "microphone"),
        (a.nested_virtualization, "nested_virtualization"),
        (a.usb_controller, "usb_controller"),
        (a.asif_overlay, "asif_overlay"),
        (a.custom_virtio, "custom_virtio"),
        (a.install, "install"),
        (a.recovery, "recovery"),
        (a.provision_auto_login, "provision_auto_login"),
        (a.provision_remote_login, "provision_remote_login"),
    ] {
        if on {
            apple.insert(key.into(), json!(true));
        }
    }
    if a.mute {
        apple.insert("audio_output".into(), json!(false));
    }
    if a.no_usb_input {
        apple.insert("usb_input".into(), json!(false));
    }
    if !a.vsock_service.is_empty() {
        let list = a
            .vsock_service
            .iter()
            .map(|v| parse_vsock_service(v))
            .collect::<Result<Vec<_>>>()?;
        apple.insert("vsock_services".into(), json!(list));
    }
    if let Some(b) = &a.bridge {
        apple.insert("bridge_interface".into(), json!(b));
    }
    if let Some(v) = &a.provision_full_name {
        apple.insert("provision_full_name".into(), json!(v));
    }
    if let Some(v) = &a.provision_username {
        apple.insert("provision_username".into(), json!(v));
    }
    if let Some(p) = &a.provision_password_file {
        apple.insert("provision_password_file".into(), json!(p));
    }
    if !apple.is_empty() && !is_mac && a.spec.is_none() {
        bail!(
            "the Apple flags (--guest, --display, --rosetta, --provision-*, ...) only apply to a VM on a Mac; this computer runs QEMU. Leave them out, or pass --spec FILE"
        );
    }
    if !apple.is_empty() {
        let slot = obj.entry("apple").or_insert_with(|| json!({}));
        let existing = slot.as_object_mut().context("apple must be an object")?;
        existing.extend(apple);
    }
    Ok(body)
}

/// `PORT=metadata`, `PORT=telemetry`, `PORT=socket:NAME` or `PORT=tcp:127.0.0.1:PORT` → one `apple.vsock_services` entry.
fn parse_vsock_service(s: &str) -> Result<serde_json::Value> {
    let (port, kind) = s
        .split_once('=')
        .with_context(|| format!("--vsock-service {s:?}: expected PORT=KIND"))?;
    let port: u32 = port
        .parse()
        .with_context(|| format!("--vsock-service {s:?}: {port:?} is not a port"))?;
    Ok(if let Some(name) = kind.strip_prefix("socket:") {
        json!({"port": port, "socket": name})
    } else if let Some(addr) = kind.strip_prefix("tcp:") {
        json!({"port": port, "tcp": addr})
    } else {
        json!({"port": port, "builtin": kind})
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args() -> CreateArgs {
        CreateArgs {
            allow_duplicate_name: false,
            name: Some("mac".into()),
            image: Some("/img/macos.ipsw".into()),
            ..Default::default()
        }
    }

    /// The flags of a Mac VM, whatever computer runs the test: `create_body` follows the host, and CI runs these on Linux.
    fn mac_body(a: &CreateArgs) -> Result<Value> {
        create_body_for(a, own_login, true)
    }

    #[test]
    fn builds_a_vz_request_from_flags() {
        let mut a = args();
        a.guest = Some(GuestOs::Macos);
        a.display = Some("2560x1440@144".into());
        a.install = true;
        a.mute = true;
        a.vcpus = Some(6);
        let b = mac_body(&a).unwrap();
        assert_eq!(b["backend"], "vz");
        assert_eq!(b["name"], "mac");
        assert_eq!(b["vcpus"], 6);
        assert_eq!(b["apple"]["guest_os"], "macos");
        assert_eq!(b["apple"]["display_width"], 2560);
        assert_eq!(b["apple"]["display_ppi"], 144);
        assert_eq!(b["apple"]["install"], true);
        assert_eq!(b["apple"]["audio_output"], false);
        assert!(b["apple"].get("rosetta").is_none());
    }

    #[test]
    fn on_linux_image_and_name_make_a_qemu_vm_with_an_ssh_forward_not_a_vz_one() {
        let own = || Ok(("me".to_owned(), "ssh-ed25519 AAAA me".to_owned()));
        let mut a = args();
        a.image = Some("debian-13".into());
        let b = create_body_for(&a, own, false).unwrap();
        assert_eq!(b["backend"], "auto");
        assert_eq!(b["network"]["mode"], "user");
        let f = &b["network"]["forwards"][0];
        assert_eq!(f["guest_port"], 22);
        assert_eq!(f["host_addr"], "127.0.0.1");
        assert!(
            f["host_port"]
                .as_u64()
                .is_some_and(|p| (22000..23000).contains(&p)),
            "{f}"
        );
        assert_eq!(b["cloud_init"]["user"], "me");
        // The Mac default is unchanged.
        assert_eq!(create_body_for(&a, own, true).unwrap()["backend"], "vz");
    }

    #[test]
    fn apple_flags_without_a_spec_are_refused_off_a_mac() {
        let own = || Ok(("me".to_owned(), "ssh-ed25519 AAAA me".to_owned()));
        let mut a = args();
        a.image = Some("debian-13".into());
        a.rosetta = true;
        let e = create_body_for(&a, own, false).unwrap_err().to_string();
        assert!(
            e.contains("only apply to a VM on a Mac") && e.contains("--spec"),
            "{e}"
        );
        assert!(create_body_for(&a, own, true).is_ok());
    }

    #[test]
    fn a_builtin_image_gets_your_user_and_key() {
        let own = || Ok(("me".to_owned(), "ssh-ed25519 AAAA me".to_owned()));
        let mut a = args();
        a.image = Some("debian-13".into());
        let b = create_body_for(&a, own, true).unwrap();
        assert_eq!(b["cloud_init"]["user"], "me");
        assert_eq!(
            b["cloud_init"]["ssh_authorized_keys"][0],
            "ssh-ed25519 AAAA me"
        );
        assert_eq!(b["cloud_init"]["hostname"], "mac");
        a.user = Some("ops".into());
        a.hostname = Some("box".into());
        let b = create_body_for(&a, own, true).unwrap();
        assert_eq!(
            (&b["cloud_init"]["user"], &b["cloud_init"]["hostname"]),
            (&json!("ops"), &json!("box"))
        );
        // Any other disk is left as it is.
        let none = || -> Result<(String, String)> { panic!("no key is read for other images") };
        assert!(
            create_body_for(&args(), none, true)
                .unwrap()
                .get("cloud_init")
                .is_none()
        );
        let dir = tempfile::tempdir().unwrap();
        let bad = dir.path().join("id");
        std::fs::write(&bad, "-----BEGIN OPENSSH PRIVATE KEY-----\n").unwrap();
        let mut a = args();
        a.ssh_key = vec![bad];
        assert!(
            create_body_for(&a, none, true)
                .unwrap_err()
                .to_string()
                .contains("not an SSH public key")
        );
    }

    #[test]
    fn secure_boot_and_custom_virtio_flags() {
        let mut a = args();
        a.secure_boot = true;
        a.custom_virtio = true;
        let b = mac_body(&a).unwrap();
        assert_eq!(b["secure_boot"], true);
        assert_eq!(b["apple"]["custom_virtio"], true);
        assert!(mac_body(&args()).unwrap().get("secure_boot").is_none());
    }

    #[test]
    fn vsock_services_from_flags() {
        let mut a = args();
        a.vsock_service = vec!["5001=metadata".into(), "5003=socket:echo".into()];
        let b = mac_body(&a).unwrap();
        assert_eq!(b["apple"]["vsock_services"][0]["builtin"], "metadata");
        assert_eq!(b["apple"]["vsock_services"][1]["socket"], "echo");
        assert_eq!(b["apple"]["vsock_services"][1]["port"], 5003);
        let t = parse_vsock_service("5100=tcp:127.0.0.1:11434").unwrap();
        assert_eq!(t["tcp"], "127.0.0.1:11434");
        assert!(t.get("builtin").is_none());
        assert!(parse_vsock_service("5001").is_err());
        assert!(parse_vsock_service("x=metadata").is_err());
    }

    #[test]
    fn instancetype_and_preference_flags_reach_the_body() {
        let mut a = args();
        a.instancetype = Some("large:1".into());
        a.preference = Some("linux".into());
        let b = mac_body(&a).unwrap();
        assert_eq!(b["instancetype"], "large:1");
        assert_eq!(b["preference"], "linux");
        assert!(b.get("vcpus").is_none());
        // With --vcpus the body carries both, which the daemon refuses as a conflict.
        a.vcpus = Some(2);
        assert!(mac_body(&a).unwrap().get("vcpus").is_some());
    }

    #[test]
    fn create_with_no_source_lists_every_way_to_name_one() {
        use clap::Parser;
        #[derive(Parser, Debug)]
        struct C {
            #[command(flatten)]
            args: CreateArgs,
        }
        let e = C::try_parse_from(["create"]).unwrap_err().to_string();
        for flag in ["--spec", "--name", "--image"] {
            assert!(e.contains(flag), "{e}");
        }
        assert!(C::try_parse_from(["create", "--image", "debian-13"]).is_ok());
    }

    #[test]
    fn name_without_image_is_refused() {
        let a = CreateArgs {
            name: Some("x".into()),
            ..Default::default()
        };
        let e = mac_body(&a).unwrap_err().to_string();
        assert!(e.contains("debian-13") && e.contains("--image"), "{e}");
    }

    #[test]
    fn display_forms() {
        assert_eq!(parse_display("1920x1080").unwrap(), (1920, 1080, None));
        assert_eq!(
            parse_display("5120X2880@218").unwrap(),
            (5120, 2880, Some(218))
        );
        assert!(parse_display("1920").is_err());
    }
}
