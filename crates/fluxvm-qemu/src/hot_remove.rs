// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Taking vCPUs and memory away from a running guest, which only works when the guest cooperates.
//!
//! A vCPU or a DIMM is removed with `device_del`: QEMU asks the guest to eject it, and it is gone only if the guest does.
//! Memory of a VM booted with `qemu_virtio_mem` is one `virtio-mem` device instead, whose size the guest's driver follows
//! in small blocks; only that reports how far it got. Every result here says what left, and why the rest did not.

use crate::qmp;
use anyhow::{Context, Result, bail};
use fluxvm_core::model::HotRemoveResult;
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(200);
/// How long the guest has to eject one vCPU or DIMM.
const EJECT: Duration = Duration::from_secs(20);
/// A `virtio-mem` size that has not moved for this long is as far as the guest goes.
const STALLED: Duration = Duration::from_secs(10);
const RESIZE: Duration = Duration::from_secs(90);

/// The device id `build_args` gives the `virtio-mem` device.
pub const VIRTIO_MEM_ID: &str = "vmem0";
const VIRTIO_MEM_PATH: &str = "/machine/peripheral/vmem0";
const MIB: u64 = 1 << 20;

/// `(requested, actual)` MiB of the VM's `virtio-mem` device, or `None` when it has none.
pub async fn virtio_mem(socket: &Path) -> Result<Option<(u64, u64)>> {
    let children = qmp::execute(
        socket,
        "qom-list",
        Some(json!({"path": "/machine/peripheral"})),
        TIMEOUT,
    )
    .await?;
    let present = children
        .as_array()
        .into_iter()
        .flatten()
        .any(|c| c["name"] == VIRTIO_MEM_ID);
    if !present {
        return Ok(None);
    }
    Ok(Some((
        property(socket, "requested-size").await?,
        property(socket, "size").await?,
    )))
}

async fn property(socket: &Path, name: &str) -> Result<u64> {
    let v = qmp::execute(
        socket,
        "qom-get",
        Some(json!({"path": VIRTIO_MEM_PATH, "property": name})),
        TIMEOUT,
    )
    .await?;
    Ok(v.as_u64()
        .with_context(|| format!("virtio-mem {name} is not a number"))?
        / MIB)
}

async fn request(socket: &Path, mib: u64) -> Result<()> {
    qmp::execute(
        socket,
        "qom-set",
        Some(json!({"path": VIRTIO_MEM_PATH, "property": "requested-size", "value": mib * MIB})),
        TIMEOUT,
    )
    .await
    .context("setting the virtio-mem size")?;
    Ok(())
}

/// Asks for `target` MiB and returns where the guest got to. When it stops short, the request is pulled back to that
/// size, so the guest does not go on by itself later.
async fn resize(socket: &Path, target: u64) -> Result<u64> {
    request(socket, target).await?;
    let started = tokio::time::Instant::now();
    let mut moved = started;
    let mut last = property(socket, "size").await?;
    while last != target && moved.elapsed() < STALLED && started.elapsed() < RESIZE {
        tokio::time::sleep(POLL).await;
        let now = property(socket, "size").await?;
        if now != last {
            (last, moved) = (now, tokio::time::Instant::now());
        }
    }
    if last != target {
        request(socket, last).await?;
    }
    Ok(last)
}

/// Grows the `virtio-mem` device by `add` MiB. Fails, changing nothing, when the guest takes none of it.
pub async fn grow_virtio_mem(socket: &Path, add: u64) -> Result<()> {
    let (_, before) = virtio_mem(socket).await?.context("no virtio-mem device")?;
    if add % 2 != 0 {
        bail!("virtio-mem adds memory in 2 MiB blocks; {add} MiB is not a multiple");
    }
    let after = resize(socket, before + add).await?;
    if after == before {
        bail!(
            "the guest took none of the {add} MiB (does it have the virtio_mem driver, and has it booted?)"
        );
    }
    if after < before + add {
        bail!(
            "the guest took only {} of the {add} MiB; it keeps those",
            after - before
        );
    }
    Ok(())
}

/// Takes `remove` MiB away: from the `virtio-mem` device, or else as whole hot-added DIMMs, newest first. `current` in
/// the result counts the memory hot-added and still there; the caller adds the boot memory.
pub async fn remove_memory(socket: &Path, remove: u64) -> Result<HotRemoveResult> {
    if remove == 0 {
        bail!("remove_memory_mib must be >= 1");
    }
    if let Some((_, before)) = virtio_mem(socket).await? {
        if remove > before || remove % 2 != 0 {
            bail!(
                "only memory added while the VM runs can be removed, in 2 MiB blocks: {before} MiB, asked {remove}"
            );
        }
        let after = resize(socket, before - remove).await?;
        let removed = before.saturating_sub(after);
        return Ok(HotRemoveResult {
            requested: remove,
            removed,
            current: after,
            refused: (removed < remove).then(|| {
                "the guest kept the rest: it holds memory there that it cannot move".into()
            }),
        });
    }

    let mut dimms = dimms(socket).await?;
    dimms.reverse();
    let mut left = remove;
    let chosen: Vec<(String, String, u64)> = dimms
        .iter()
        .filter(|(_, _, size)| {
            let fits = *size <= left;
            if fits {
                left -= size;
            }
            fits
        })
        .cloned()
        .collect();
    if chosen.is_empty() {
        let sizes: Vec<String> = dimms.iter().map(|(_, _, s)| format!("{s} MiB")).collect();
        bail!(
            "no hot-added DIMM fits in {remove} MiB; whole DIMMs are removed and boot memory cannot be. Hot-added: [{}]",
            sizes.join(", ")
        );
    }
    let (mut removed, mut refused) = (0, None);
    for (id, memdev, size) in chosen {
        match eject(socket, &id, || async {
            Ok(!dimms_of(socket).await?.iter().any(|d| d.0 == id))
        })
        .await
        {
            Ok(()) => {
                removed += size;
                qmp::execute(socket, "object-del", Some(json!({"id": memdev})), TIMEOUT)
                    .await
                    .context("object-del")?;
            }
            Err(e) => {
                refused = Some(format!("{e:#}"));
                break;
            }
        }
    }
    if refused.is_none() && removed < remove {
        refused = Some("the rest is not a whole hot-added DIMM".into());
    }
    let current = self::dimms(socket).await?.iter().map(|d| d.2).sum();
    Ok(HotRemoveResult {
        requested: remove,
        removed,
        current,
        refused,
    })
}

/// `(id, memdev, MiB)` of every hot-added DIMM, oldest slot first.
async fn dimms(socket: &Path) -> Result<Vec<(String, String, u64)>> {
    dimms_of(socket).await
}

async fn dimms_of(socket: &Path) -> Result<Vec<(String, String, u64)>> {
    let mut out: Vec<(i64, String, String, u64)> = qmp::query_memory_devices(socket, TIMEOUT)
        .await?
        .iter()
        .filter(|d| d["type"] == "dimm")
        .filter_map(|d| {
            let d = &d["data"];
            Some((
                d["slot"].as_i64()?,
                d["id"].as_str()?.to_string(),
                d["memdev"].as_str()?.rsplit('/').next()?.to_string(),
                d["size"].as_u64()? / MIB,
            ))
        })
        .collect();
    out.sort();
    Ok(out.into_iter().map(|(_, i, m, s)| (i, m, s)).collect())
}

/// `device_del` and wait for the guest to let go.
async fn eject<F, Fut>(socket: &Path, device: &str, gone: F) -> Result<()>
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = Result<bool>>,
{
    qmp::execute(socket, "device_del", Some(json!({"id": device})), TIMEOUT)
        .await
        .with_context(|| format!("device_del {device}"))?;
    let deadline = tokio::time::Instant::now() + EJECT;
    while tokio::time::Instant::now() < deadline {
        if gone().await? {
            return Ok(());
        }
        tokio::time::sleep(POLL).await;
    }
    bail!(
        "the guest did not release {device} within {}s; QEMU's request stays pending, so it may still go later",
        EJECT.as_secs()
    )
}

/// The realized vCPUs as `(position, QOM path)`, last first. Position `(0, 0, 0)` is the boot CPU.
async fn cpus(socket: &Path) -> Result<Vec<((i64, i64, i64), String)>> {
    let entries = qmp::execute(socket, "query-hotpluggable-cpus", None, TIMEOUT).await?;
    let mut out: Vec<_> = entries
        .as_array()
        .context("query-hotpluggable-cpus did not return an array")?
        .iter()
        .filter_map(|e| {
            let at = |k: &str| e["props"][k].as_i64().unwrap_or(0);
            Some((
                (at("socket-id"), at("core-id"), at("thread-id")),
                e.get("qom-path").and_then(Value::as_str)?.to_string(),
            ))
        })
        .collect();
    out.sort_by(|a, b| b.cmp(a));
    Ok(out)
}

/// Takes `remove` vCPUs away, last first; the boot CPU stays.
pub async fn remove_cpus(socket: &Path, remove: u8) -> Result<HotRemoveResult> {
    let before = cpus(socket).await?;
    if remove == 0 || usize::from(remove) >= before.len() {
        bail!(
            "remove_vcpus must be between 1 and {} (the VM has {} and keeps at least one)",
            before.len().saturating_sub(1),
            before.len()
        );
    }
    let (mut removed, mut refused) = (0, None);
    for (at, path) in before.iter().take(usize::from(remove)) {
        debug_assert_ne!(*at, (0, 0, 0));
        // A hot-added CPU has an id; a boot CPU is only reachable by its QOM path.
        let device = path.strip_prefix("/machine/peripheral/").unwrap_or(path);
        match eject(socket, device, || async {
            Ok(!cpus(socket).await?.iter().any(|c| c.0 == *at))
        })
        .await
        {
            Ok(()) => removed += 1,
            Err(e) => {
                refused = Some(format!("{e:#}"));
                break;
            }
        }
    }
    Ok(HotRemoveResult {
        requested: remove.into(),
        removed,
        current: cpus(socket).await?.len() as u64,
        refused,
    })
}
