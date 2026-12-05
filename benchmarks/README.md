# FluxVM Sentinel GA benchmark contract

`sentinel-ga-budgets.json` is the versioned release budget read by `tools/fluxvm-sentinel-certify.py`. Measurements come
from separate workload-specific harnesses, so the evaluator does not hide how a number was obtained. Sandbox and
MicroVM benchmarks are in [docs/benchmarks](../docs/benchmarks/README.md).

## Measurement file

```json
{
  "schema_version": 1,
  "metadata": {"host": "lab-a", "kernel": "6.12.0"},
  "metrics": {
    "vm_boot_p95_ms": 812.4,
    "vm_runnable_p99_ms": 1.7,
    "block_io_p99_ms": 3.1,
    "network_rtt_p99_ms": 0.42,
    "packet_loss_pct": 0.0,
    "throughput_gbps": 12.4,
    "migration_downtime_p95_ms": 74.0,
    "ebpf_ringbuf_loss_pct": 0.0
  }
}
```

A missing metric is **not silently passed**: it is reported as `missing`. Use `--require-all-metrics` to fail on it, so a
partial run is possible while the release gate stays strict.
