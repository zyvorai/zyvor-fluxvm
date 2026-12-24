// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `POST /v1/vms/{id}/hotplug/{cpu,memory}/remove`: see [`fluxvm_qemu::hot_remove`].

use super::*;
use fluxvm_core::model::HotRemoveResult;
use fluxvm_core::security::VmOperation;

impl VmManager {
    pub async fn remove_cpu(&self, id: Uuid, remove: u8) -> Result<HotRemoveResult> {
        let _lock = self.lock_vm(id).await?;
        let vm = self.running_qemu(id, VmOperation::HotplugCpu).await?;
        let socket = fluxvm_qemu::live_qmp_socket(&vm).await?;
        let out = fluxvm_qemu::hot_remove::remove_cpus(&socket, remove).await?;
        self.removed(id, "vm.cpu.remove", &out, Some(out.current as u8), None)
            .await?;
        Ok(out)
    }

    /// `current` in the result is the VM's whole memory, boot memory included.
    pub async fn remove_memory(&self, id: Uuid, remove: u64) -> Result<HotRemoveResult> {
        let _lock = self.lock_vm(id).await?;
        let vm = self.running_qemu(id, VmOperation::HotplugMemory).await?;
        let socket = fluxvm_qemu::live_qmp_socket(&vm).await?;
        let mut out = fluxvm_qemu::hot_remove::remove_memory(&socket, remove).await?;
        out.current += vm.request.memory_mib;
        self.removed(id, "vm.memory.remove", &out, None, Some(out.current))
            .await?;
        Ok(out)
    }

    async fn running_qemu(&self, id: Uuid, op: VmOperation) -> Result<VmRecord> {
        let vm = self.get(id).await?;
        fluxvm_core::security::check_operation(vm.requested_security_profile, op)?;
        if vm.backend != BackendKind::Qemu {
            bail!(
                "removing CPU or memory needs the QEMU backend, not {:?}",
                vm.backend
            );
        }
        if vm.status != VmStatus::Running {
            return Err(vm_restore::RestoreError::Conflict(format!(
                "VM {id} is {:?}; the guest has to be running to give anything back",
                vm.status
            ))
            .into());
        }
        Ok(vm)
    }

    /// Records the new live size. A refusal that removed nothing is an error (409), so it cannot read as success.
    async fn removed(
        &self,
        id: Uuid,
        event: &str,
        out: &HotRemoveResult,
        vcpus: Option<u8>,
        memory_mib: Option<u64>,
    ) -> Result<()> {
        if out.removed == 0 {
            let why = out.refused.clone().unwrap_or_default();
            return Err(
                vm_restore::RestoreError::Conflict(format!("nothing was removed: {why}")).into(),
            );
        }
        self.record_hotplugged_size(id, vcpus, memory_mib).await?;
        audit_event(
            event,
            &[
                ("vm_id", &id.to_string()),
                ("requested", &out.requested.to_string()),
                ("removed", &out.removed.to_string()),
            ],
        );
        Ok(())
    }
}
