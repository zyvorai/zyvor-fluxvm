// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Redefine a stopped QEMU VM (`POST /v1/vms/{id}/redefine`): change what it boots with and keep its disks.
//!
//! The body names fields of the create request. A field replaces the stored one as a whole, `null` returns it to its
//! default, and a field left out stays. The next start boots the result. No disk is touched: data disks are added,
//! removed and grown with the disk calls, which already work on a stopped VM.

use super::*;
use serde_json::{Map, Value};

/// What a stopped VM may change. Identity, ownership, image, storage, the disks and the security profile are not here.
pub const REDEFINABLE: &[&str] = &[
    "vcpus",
    "max_vcpus",
    "memory_mib",
    "max_memory_mib",
    "network",
    "cloud_init",
    "cdroms",
    "vfio_devices",
    "shared_folders",
    "shared_memory",
    "balloon",
    "tpm",
    "qga",
    "firmware",
    "kernel",
    "initrd",
    "kernel_args",
    "root_disk_io",
    "disk_hotplug_ports",
    "cpuset",
    "hugepages",
    "numa",
];

/// `current` with `patch` applied.
fn patched(current: &CreateVmRequest, patch: &Map<String, Value>) -> Result<CreateVmRequest> {
    if let Some(key) = patch.keys().find(|k| !REDEFINABLE.contains(&k.as_str())) {
        bail!(
            "{key:?} cannot be redefined; these can: {}",
            REDEFINABLE.join(", ")
        );
    }
    let mut spec = serde_json::to_value(current)?;
    let fields = spec.as_object_mut().context("a VM spec is a JSON object")?;
    for (k, v) in patch {
        if v.is_null() {
            fields.remove(k);
        } else {
            fields.insert(k.clone(), v.clone());
        }
    }
    serde_json::from_value(spec).context("invalid VM spec")
}

impl VmManager {
    /// Changes the spec of a stopped QEMU VM. Nothing is stored if any part of it is refused.
    pub async fn redefine(&self, id: Uuid, patch: Map<String, Value>) -> Result<VmRecord> {
        vm_ops::ensure_no_restore(id)?;
        let _lock = self.lock_vm(id).await?;
        let mut vm = self.get(id).await?;
        if vm.backend != BackendKind::Qemu {
            bail!(
                "only a QEMU VM can be redefined; {} runs on {:?}",
                vm.name,
                vm.backend
            );
        }
        let stopped = matches!(vm.status, VmStatus::Stopped | VmStatus::Failed);
        let alive = match vm.pid {
            Some(pid) => vmm_alive(&vm, pid).await,
            None => false,
        };
        if !stopped || alive {
            return Err(vm_restore::RestoreError::Conflict(format!(
                "VM {id} is {:?}; stop it before redefining it",
                vm.status
            ))
            .into());
        }
        if vm.hibernation.is_some() {
            return Err(vm_restore::RestoreError::Conflict(format!(
                "VM {id} is hibernated and its saved state fits only the current spec; resume it or discard the state first"
            ))
            .into());
        }
        if vm.requested_security_profile != fluxvm_core::security::SecurityProfile::default() {
            bail!(
                "a VM with a security profile cannot be redefined: its evidence covers the spec it was created with"
            );
        }

        let old = vm.request.clone();
        let mut req = patched(&old, &patch)?;
        self.check_redefined(&old, &mut req, id, &vm.workspace)
            .await?;

        let old_ci = Self::effective_cloud_init(&old);
        let new_ci = Self::effective_cloud_init(&req);
        // The guest's network-config names its cards, so a new network needs a new seed too.
        let reseed = serde_json::to_value(&old_ci)? != serde_json::to_value(&new_ci)?
            || (new_ci.is_some()
                && serde_json::to_value(&old.network)? != serde_json::to_value(&req.network)?);
        if reseed {
            vm.seed_disk = match &new_ci {
                Some(ci) => Some(self.reseed(id, &vm.workspace, &req.network, ci).await?),
                None => None,
            };
        }

        vm.request = req;
        self.store.update(vm.clone()).await?;
        let changed: Vec<&str> = patch.keys().map(String::as_str).collect();
        audit_event(
            "vm.redefine",
            &[("vm_id", &id.to_string()), ("fields", &changed.join(","))],
        );
        Ok(vm)
    }

    /// What `create` checks about these fields.
    async fn check_redefined(
        &self,
        old: &CreateVmRequest,
        req: &mut CreateVmRequest,
        id: Uuid,
        workspace: &std::path::Path,
    ) -> Result<()> {
        if req.vcpus == 0 || req.memory_mib == 0 {
            bail!("vcpus and memory_mib must be at least 1");
        }
        if req.max_vcpus.is_some_and(|m| m < req.vcpus) {
            bail!(
                "max_vcpus is below vcpus ({}); raise it or set it to null",
                req.vcpus
            );
        }
        if req.max_memory_mib.is_some_and(|m| m < req.memory_mib) {
            bail!(
                "max_memory_mib is below memory_mib ({}); raise it or set it to null",
                req.memory_mib
            );
        }
        validate_policy(req, &self.cfg)?;
        validate_netns_extras(req)?;
        validate_backend_support(req)?;
        req.validate_vfio_devices()?;
        if req.balloon.is_some() {
            req.validate_balloon()?;
        }
        if !req.numa.is_empty() {
            req.validate_numa()?;
        }
        if let Some(io) = &req.root_disk_io {
            io.validate(true)
                .map_err(|e| anyhow::anyhow!("root_disk_io: {e}"))?;
        }
        match req.disk_hotplug_ports {
            Some(n) if n > fluxvm_qemu::disks::MAX_DISK_HOTPLUG_PORTS => bail!(
                "disk_hotplug_ports must be at most {}",
                fluxvm_qemu::disks::MAX_DISK_HOTPLUG_PORTS
            ),
            Some(_) => {}
            None => req.disk_hotplug_ports = Some(fluxvm_qemu::disks::DEFAULT_DISK_HOTPLUG_PORTS),
        }
        if req.cdroms.len() > fluxvm_core::model::MAX_CDROMS {
            bail!("at most {} cdroms", fluxvm_core::model::MAX_CDROMS);
        }
        let mut seen = std::collections::HashSet::new();
        for c in &mut req.cdroms {
            fluxvm_qemu::disks::validate_disk_name(&c.name)
                .with_context(|| format!("cdrom {:?}", c.name))?;
            if !seen.insert(c.name.clone()) {
                bail!("duplicate cdrom name {:?}", c.name);
            }
            if !c.is_ejected() {
                c.path = self
                    .check_disk_source(&c.path)
                    .with_context(|| format!("cdrom {:?}", c.name))?;
            }
        }
        fluxvm_core::sockets::check_socket_paths(&self.cfg, req, id, workspace)?;

        // Quotas, when the VM grows: it is priced as if it were created again in the room its old size leaves.
        if req.vcpus > old.vcpus || req.memory_mib > old.memory_mib {
            let mut ledger =
                fluxvm_core::policy::ledger_with_reservations(&self.store.quota_ledger().await?);
            let (tenant, token) = (old.tenant.as_deref(), old.created_by_token.as_deref());
            ledger.release(tenant, token, old.vcpus, old.memory_mib);
            if let Some(tenant) = tenant
                && !self.cfg.policy.tenants.is_empty()
            {
                fluxvm_core::policy::enforce_tenant_totals(
                    tenant,
                    req.vcpus,
                    req.memory_mib,
                    &self.cfg.policy,
                    &ledger,
                )?;
            }
            fluxvm_core::policy::enforce_host_totals(
                req.vcpus,
                req.memory_mib,
                &self.cfg.policy,
                &ledger,
            )?;
            if let Some(token) = token.filter(|t| !matches!(*t, "anonymous-admin" | "none")) {
                fluxvm_core::policy::enforce_token_totals(
                    token,
                    req.vcpus,
                    req.memory_mib,
                    self.cfg.auth.max_vms_per_token,
                    self.cfg.auth.max_memory_mib_per_token,
                    &ledger,
                )?;
            }
        }
        Ok(())
    }

    /// Builds the seed again under a new instance id, so cloud-init in the guest applies it on the next boot.
    async fn reseed(
        &self,
        id: Uuid,
        workspace: &std::path::Path,
        network: &NetworkSpec,
        ci: &CloudInitSpec,
    ) -> Result<std::path::PathBuf> {
        // A static address exists only while the network is prepared, and is the same every time for one VM.
        let prepared = match ci.static_network {
            true => Some(fluxvm_network::prepare(&self.cfg, id, network).await?),
            false => None,
        };
        let static_net = prepared
            .as_ref()
            .and_then(|p| p.guest_cidr.as_deref().zip(p.gateway.as_deref()));
        let built = async {
            fluxvm_image::cloudinit::bump_instance_revision(workspace)?;
            fluxvm_image::cloudinit::build_seed(&self.cfg, workspace, ci, static_net).await
        }
        .await;
        if let Some(p) = &prepared
            && let Some(tap) = &p.tap_name
        {
            p.close_launch_fds();
            fluxvm_network::cleanup(&self.cfg.state_dir, id, network, tap, p.netns.as_deref())
                .await?;
        }
        built
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn spec() -> CreateVmRequest {
        serde_json::from_value(json!({
            "name": "web", "backend": "qemu", "image": "/base.qcow2", "vcpus": 2, "memory_mib": 512,
            "max_vcpus": 4, "network": {"mode": "user"},
        }))
        .unwrap()
    }

    fn patch(v: Value) -> Result<CreateVmRequest> {
        patched(&spec(), v.as_object().unwrap())
    }

    #[test]
    fn named_fields_replace_null_resets_and_the_rest_stays() {
        let new =
            patch(json!({"memory_mib": 1024, "max_vcpus": null, "network": {"mode": "none"}}))
                .unwrap();
        assert_eq!((new.vcpus, new.memory_mib, new.max_vcpus), (2, 1024, None));
        assert!(matches!(new.network, NetworkSpec::None));
        assert_eq!(new.image, spec().image);
    }

    #[test]
    fn identity_disks_and_security_are_not_redefinable() {
        for key in [
            "name",
            "image",
            "backend",
            "tenant",
            "data_disks",
            "security_profile",
            "extra_args",
        ] {
            let mut fields = Map::new();
            fields.insert(key.into(), Value::Null);
            let e = patched(&spec(), &fields).unwrap_err().to_string();
            assert!(e.contains("cannot be redefined"), "{key}: {e}");
        }
    }
}
