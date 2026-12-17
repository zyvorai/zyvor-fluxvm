// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// "Host details": the machine this daemon runs on (GET /v1/host/details), as grouped cards with small inline bars and a
// plain-language line under each. Linux shows KVM, IOMMU/VFIO and PCI devices; a Mac shows the chip, Hypervisor.framework,
// Virtualization.framework, Rosetta and APFS free space. Same layout on both. Real data only: what could not be read says why.
import type { ReactNode } from 'react';
import { Copy } from 'lucide-react';
import { Button, Card, Pill, Skeleton, api, usePoll } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import { type HostDetails, barTone, fmtBytes, fmtUptime, hostText, machineTitle, platformLabel, severityTone, usedFraction, verdictTone, verdictWord } from '../lib/environment';
import type { Tone } from '../lib/kube';
import { DetectedHomeCard } from './Detected';
import './detect.css';

export function Bar({ frac, label }: { frac: number | null; label: string }) {
  const tone = barTone(frac);
  const w = frac == null ? 0 : Math.round(frac * 1000) / 10;
  return (
    <svg className={`hd-bar tone-${tone}`} viewBox="0 0 100 10" preserveAspectRatio="none" role="img" aria-label={frac == null ? `${label}: unknown` : `${label}: ${Math.round(frac * 100)}% used`}>
      <rect className="t" x="0" y="0" width="100" height="10" rx="5" />
      {frac == null ? null : <rect className="v" x="0" y="0" width={Math.max(w, 1.5)} height="10" rx="5" />}
    </svg>
  );
}

function Line({ k, v }: { k: string; v: ReactNode }) {
  return <div className="hd-line"><span className="fx-muted">{k}</span><span>{v}</span></div>;
}

function Meter2({ label, frac, text }: { label: string; frac: number | null; text: string }) {
  return (
    <div>
      <Line k={label} v={text} />
      <Bar frac={frac} label={label} />
    </div>
  );
}

const yn = (b: boolean, yes = 'yes', no = 'no'): ReactNode => <Pill tone={b ? 'ok' : 'bad'}>{b ? yes : no}</Pill>;
const hint = (t: string) => <p className="fx-muted hd-hint">{t}</p>;

export function SystemCard({ d }: { d: HostDetails }) {
  const s = d.system;
  return (
    <Card title="This machine">
      <Line k="Name" v={machineTitle(d)} />
      <Line k="Platform" v={platformLabel(d)} />
      <Line k="Operating system" v={`${s.os_name ?? 'unknown'} ${s.os_version ?? ''}${s.os_build ? ` (${s.os_build})` : ''}`} />
      <Line k="Kernel" v={<span className="fx-mono">{s.kernel ?? 'unknown'}</span>} />
      {s.model ? <Line k="Model" v={s.model} /> : null}
      <Line k="Up for" v={fmtUptime(s.uptime_secs)} />
      <Line k="Runs on" v={d.virtualization.role === 'vm' ? `a virtual machine${d.virtualization.product ? ` (${d.virtualization.product})` : ''}` : d.virtualization.role === 'bare-metal' ? `real hardware${d.virtualization.product ? ` (${d.virtualization.product})` : ''}` : 'unknown'} />
      {d.power ? <Line k="Power" v={d.power.source === 'ac' ? 'plugged in' : 'on battery'} /> : null}
      {hint('Studio shows the machine its daemon runs on. Another machine has its own daemon and its own page.')}
    </Card>
  );
}

export function CpuCard({ d }: { d: HostDetails }) {
  const c = d.cpu;
  const virt: Record<string, string> = { 'vt-x': 'Intel VT-x', 'amd-v': 'AMD-V', 'apple-hypervisor': 'Apple Hypervisor', none: 'none' };
  const load = d.load.one;
  const frac = load != null && c.threads ? Math.min(1, load / c.threads) : null;
  return (
    <Card title="Processor">
      <Line k="Model" v={c.model ?? 'unknown'} />
      <Line k="Cores / threads" v={`${c.cores ?? '?'} / ${c.threads ?? '?'}${c.sockets && c.sockets > 1 ? ` · ${c.sockets} sockets` : ''}`} />
      {c.levels.length ? <Line k="By performance level (as reported)" v={c.levels.map((l) => `${l.name} ${l.physical}`).join(' · ')} /> : null}
      <Line k="Virtualization" v={<Pill tone={c.virt_extension === 'none' ? 'bad' : 'ok'}>{virt[c.virt_extension] ?? c.virt_extension}</Pill>} />
      {c.vm_flags.length ? <Line k="Useful for VMs" v={c.vm_flags.join(', ')} /> : null}
      {c.numa_nodes != null ? <Line k="NUMA nodes" v={c.numa_nodes} /> : null}
      {d.load.one != null ? <Meter2 label={`Load now (1 / 5 / 15 min: ${d.load.one} / ${d.load.five ?? '?'} / ${d.load.fifteen ?? '?'})`} frac={frac} text={frac == null ? 'unknown' : `${Math.round(frac * 100)}% of ${c.threads} threads`} /> : <Line k="Load" v="not reported on this platform" />}
      {d.load.psi_cpu_pct != null ? <Line k="CPU waiting (PSI, 10 s)" v={`${d.load.psi_cpu_pct}%`} /> : null}
      {hint('More cores and threads mean more VMs at full speed. A VM can use at most as many vCPUs as threads without being slowed.')}
    </Card>
  );
}

export function MemoryCard({ d }: { d: HostDetails }) {
  const m = d.memory;
  const used = usedFraction(m.total_bytes, m.available_bytes);
  const swapUsed = usedFraction(m.swap_total_bytes || null, m.swap_free_bytes);
  return (
    <Card title={d.platform === 'macos' ? 'Unified memory' : 'Memory'}>
      <Meter2 label="In use" frac={used} text={`${fmtBytes(m.total_bytes != null && m.available_bytes != null ? m.total_bytes - m.available_bytes : null)} of ${fmtBytes(m.total_bytes)}`} />
      <Line k="Available" v={fmtBytes(m.available_bytes)} />
      {m.swap_total_bytes ? <Meter2 label="Swap" frac={swapUsed} text={`${fmtBytes(m.swap_total_bytes)} total`} /> : <Line k="Swap" v={m.swap_total_bytes === 0 ? 'none' : 'unknown'} />}
      {m.pressure ? <Line k="Memory pressure" v={<Pill tone={m.pressure === 'normal' ? 'ok' : m.pressure === 'warning' ? 'warn' : 'bad'}>{m.pressure}</Pill>} /> : null}
      {m.pressure_pct != null ? <Line k="Waiting for memory (PSI, 10 s)" v={`${m.pressure_pct}%`} /> : null}
      {m.hugepages_total != null ? <Line k="Huge pages" v={m.hugepages_total ? `${m.hugepages_total} × ${fmtBytes(m.hugepage_size_bytes)}` : 'none reserved'} /> : null}
      {hint('A VM needs its memory free when it starts. Available memory is what new VMs can use before the host starts swapping.')}
    </Card>
  );
}

export function StorageCard({ d }: { d: HostDetails }) {
  return (
    <Card title="Storage">
      {d.storage.volumes.length ? d.storage.volumes.map((v) => <Meter2 key={v.role} label={`Where FluxVM keeps its ${v.role === 'data volume' ? 'data (volume)' : v.role}`} frac={usedFraction(v.total_bytes, v.free_bytes)} text={`${fmtBytes(v.free_bytes)} free of ${fmtBytes(v.total_bytes)}`} />) : <Line k="Free space" v="unknown" />}
      {d.storage.devices.length ? (
        <table className="hd-table"><tbody>
          {d.storage.devices.map((x) => <tr key={x.name}><td className="fx-mono">{x.name}</td><td>{fmtBytes(x.size_bytes)}</td><td>{x.kind === 'hdd' ? 'spinning disk (slow for VMs)' : x.kind === 'nvme' ? 'NVMe SSD' : 'SSD'}{x.removable ? ', external' : ''}</td></tr>)}
        </tbody></table>
      ) : null}
      {hint('VM disks and images live here. SSD or NVMe makes VMs start and run much faster than a spinning disk; keep some free space for snapshots.')}
    </Card>
  );
}

export function VirtualizationCard({ d }: { d: HostDetails }) {
  const l = d.linux;
  const m = d.macos;
  return (
    <Card title={m ? 'Virtualization on this Mac' : 'Virtualization'}>
      {l ? (
        <>
          <Line k="KVM (/dev/kvm)" v={l.kvm_present ? (l.kvm_accessible ? yn(true, 'usable') : <Pill tone="bad">present, daemon cannot open it</Pill>) : yn(false, 'usable', 'missing')} />
          <Line k="IOMMU groups" v={l.iommu_groups ? `${l.iommu_groups}` : <Pill tone="idle">off</Pill>} />
          <Line k="VFIO passthrough" v={l.vfio_ready ? yn(true, 'ready') : <Pill tone="idle">not ready</Pill>} />
          {d.pci.length ? <table className="hd-table"><tbody>{d.pci.map((p, i) => <tr key={i}><td>{p.class === 'gpu' ? 'Graphics' : 'Network card'}</td><td>{p.name}</td></tr>)}</tbody></table> : <Line k="GPUs and network cards (PCI)" v="none found" />}
          {hint('KVM lets VMs run at near hardware speed. The IOMMU and VFIO are only needed to hand a whole GPU or network card to a VM.')}
        </>
      ) : null}
      {m ? (
        <>
          <Line k="Chip" v={m.chip ?? 'unknown'} />
          <Line k="Hypervisor.framework" v={yn(m.hypervisor_framework, 'available', 'unavailable')} />
          <Line k="Virtualization.framework (vz backend)" v={yn(m.virtualization_framework, 'available', 'unavailable')} />
          <Line k="macOS guests" v={yn(m.macos_guests, 'supported', 'not supported')} />
          <Line k="Rosetta 2" v={<Pill tone={m.rosetta_installed ? 'ok' : 'idle'}>{m.rosetta_installed ? 'installed' : 'not installed'}</Pill>} />
          <Line k="Rosetta for Linux VMs" v={<Pill tone={m.rosetta_for_linux_vms ? 'ok' : 'idle'}>{m.rosetta_for_linux_vms ? 'present' : 'absent'}</Pill>} />
          <Line k="Nested virtualization" v={m.nested_virtualization} />
          {hint('The vz backend runs Linux and macOS VMs on Apple silicon. macOS guests need Apple silicon; Rosetta lets x86_64 programs run in Linux VMs.')}
        </>
      ) : null}
    </Card>
  );
}

export function NetworkCard({ d }: { d: HostDetails }) {
  const nics = d.network.filter((n) => n.kind !== 'loopback');
  return (
    <Card title="Network">
      {nics.length ? (
        <table className="hd-table"><tbody>
          {nics.map((n) => (
            <tr key={n.name}>
              <td className="fx-mono">{n.name}</td>
              <td><Pill tone={n.state === 'up' ? 'ok' : n.state === 'down' ? 'idle' : 'info'}>{n.state}</Pill></td>
              <td>{n.kind}{n.speed_mbps ? ` · ${n.speed_mbps >= 1000 ? `${n.speed_mbps / 1000} Gb/s` : `${n.speed_mbps} Mb/s`}` : ''}{n.public ? ' · public address' : ''}</td>
              <td className="fx-mono">{n.addresses.join(', ')}</td>
            </tr>
          ))}
        </tbody></table>
      ) : <Line k="Interfaces" v="none found" />}
      {hint('A public address means this machine is reachable from the internet. Bridges and virtual interfaces belong to VMs and containers.')}
    </Card>
  );
}

export function ToolsCard({ d }: { d: HostDetails }) {
  if (!d.tools.length) return null;
  return (
    <Card title="Tools FluxVM uses">
      <table className="hd-table"><tbody>
        {d.tools.map((t) => (
          <tr key={t.name}>
            <td>{t.name}</td>
            <td><Pill tone={t.state === 'found' ? 'ok' : t.required_by_config ? 'warn' : 'idle'}>{t.state === 'found' ? 'found' : t.required_by_config ? 'missing' : 'not installed'}</Pill></td>
            <td className="fx-mono">{t.version ?? ''}{t.path ? <div className="fx-muted">{t.path}</div> : null}</td>
          </tr>
        ))}
      </tbody></table>
      {hint('Hypervisors start VMs; qemu-img and cloud-localds prepare disks. "Missing" means the config names it but it is not on this machine.')}
    </Card>
  );
}

export function ReadinessCard({ d, notify }: { d: HostDetails; notify: Notify }) {
  const r = d.readiness;
  const copy = () => navigator.clipboard.writeText(hostText(d)).then(() => notify('Copied the host details'), () => notify('Copy blocked by the browser', 'bad'));
  return (
    <Card title="Ready to run VMs?" action={<Button size="sm" onClick={() => void copy()}><Copy size={14} /> Copy as text</Button>}>
      <p><Pill tone={verdictTone(r.verdict)}>{verdictWord(r.verdict)}</Pill> {r.summary}</p>
      {r.reasons.length ? (
        <ul className="hd-reasons">
          {r.reasons.map((x, i) => <li key={`${x.code}${i}`}><Pill tone={severityTone(x.severity) as Tone}>{x.severity}</Pill><span>{x.text}</span></li>)}
        </ul>
      ) : null}
      {d.unknown.length ? <p className="fx-muted hd-hint">Could not read: {d.unknown.map((u) => `${u.section} (${u.reason})`).join('; ')}.</p> : null}
    </Card>
  );
}

/** The full panel for the Host page. */
export function HostDetailsPanel({ notify }: { notify: Notify }) {
  const q = usePoll(async () => await api.get<HostDetails>('/v1/host/details'), 15000);
  const err = q.error as (Error & { status?: number }) | null;
  if (q.loading && !q.data) return <div className="fx-section"><Skeleton h={120} /></div>;
  if (!q.data) return <div className="fx-section" data-testid="hostdetails-problem"><Card title="Host details"><p className="fx-muted">{err?.status === 404 ? 'This daemon is older than Studio: it cannot report host details, so this section is unavailable. Upgrade the daemon (fluxctl upgrade) to see it.' : `Could not read the host details: ${err?.message ?? 'no answer'}`}</p></Card></div>;
  const d = q.data;
  return (
    <div className="fx-section" data-testid="hostdetails">
      <div className="hd-grid">
        <div style={{ gridColumn: '1 / -1' }}><ReadinessCard d={d} notify={notify} /></div>
        <SystemCard d={d} />
        <CpuCard d={d} />
        <MemoryCard d={d} />
        <StorageCard d={d} />
        <VirtualizationCard d={d} />
        <NetworkCard d={d} />
        <ToolsCard d={d} />
      </div>
    </div>
  );
}

/** The small Home card: the verdict and the two numbers that decide it. */
export function HostDetailsHomeCard() {
  const q = usePoll(async () => await api.get<HostDetails>('/v1/host/details'), 15000);
  const d = q.data;
  if (!d) return q.error && (q.error as { status?: number }).status === 404 ? <div className="fx-section"><Card title="This machine"><p className="fx-muted">This daemon is older than Studio and cannot report host details. Upgrade it (fluxctl upgrade).</p></Card></div> : null;
  const mem = usedFraction(d.memory.total_bytes, d.memory.available_bytes);
  const vol = d.storage.volumes[0];
  return (
    <div className="fx-section" data-testid="hostdetails-home">
      <Card title={`This machine: ${machineTitle(d)}`} action={<Pill tone={verdictTone(d.readiness.verdict)}>{verdictWord(d.readiness.verdict)}</Pill>}>
        <p className="fx-muted">{platformLabel(d)} · {d.cpu.model ?? 'unknown CPU'} · {d.cpu.threads ?? '?'} threads · up {fmtUptime(d.system.uptime_secs)}</p>
        <Meter2 label="Memory" frac={mem} text={`${fmtBytes(d.memory.available_bytes)} available of ${fmtBytes(d.memory.total_bytes)}`} />
        {vol ? <Meter2 label="Disk" frac={usedFraction(vol.total_bytes, vol.free_bytes)} text={`${fmtBytes(vol.free_bytes)} free of ${fmtBytes(vol.total_bytes)}`} /> : null}
        {d.readiness.reasons.filter((r) => r.severity !== 'info').slice(0, 2).map((r, i) => <p key={`${r.code}${i}`} className="fx-muted hd-hint">{r.text}</p>)}
      </Card>
    </div>
  );
}

/** One-line mount for the Home page. */
export function HomeHostCards() {
  return (
    <>
      <HostDetailsHomeCard />
      <DetectedHomeCard />
    </>
  );
}
