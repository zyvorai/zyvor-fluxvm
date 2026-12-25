# FluxVM as an OpenAI Agents SDK sandbox

`fluxvm.openai_agents` lets a [sandbox agent](https://openai.github.io/openai-agents-python/sandbox_agents/) run its
commands and files in a FluxVM VM. It is a third-party client passed to `SandboxRunConfig`; OpenAI does not ship or
endorse it. **It has not been run against a real FluxVM daemon yet** (see [What is proven](#what-is-proven)).

## Install

Python 3.10 or later. The package is not on PyPI, so install from a checkout:

```bash
pip install "./python[openai-agents]"
```

## Use

```python
from agents import RunConfig, Runner
from agents.sandbox import SandboxAgent, SandboxRunConfig

from fluxvm.openai_agents import FluxVMSandboxClient, FluxVMSandboxClientOptions

client = FluxVMSandboxClient("http://127.0.0.1:7788", token=FLUXVM_ADMIN_TOKEN)
agent = SandboxAgent(name="coder", instructions="Work in the workspace.")
result = await Runner.run(agent, "List the files", run_config=RunConfig(sandbox=SandboxRunConfig(
    client=client,
    options=FluxVMSandboxClientOptions(template="my-template", memory_mib=1024),
)))
```

## Requirements

- A **VM** sandbox whose guest runs the FluxVM guest agent and has `sh`, `tar`, `mkdir` and `rm`. Give a `template` or
  `spec` that provides this.
- The workspace root (`/workspace` unless the manifest says otherwise) is created by the guest agent's user.
- An `admin` token. It stays in your application: it is not written to session state or sent into the guest.
- Process (`procbox`) sandboxes do **not** work: they accept workspace-relative paths only.

## Behaviour

| Topic | What happens |
|---|---|
| Lifetime | The VM is deleted when the run ends. `ttl_seconds` (default 3600) deletes it even if your process dies, and also mid-run if the run is longer |
| Resume | Reattaches if the sandbox still exists. Otherwise it creates a new one and restores `state.snapshot`. **With the default no-op snapshot the files are gone**: pass `SandboxRunConfig(snapshot=LocalSnapshotSpec(...))` to keep them |
| Snapshots | A tar of the workspace root, made by the SDK's usual mechanism. FluxVM memory snapshots are not used |
| Timeouts | Whole seconds, rounded up. Commands the SDK runs without one get `exec_timeout_s` (300). Cancelling a run does not stop the guest command; its timeout does |
| Output | Text decoded in the guest: bytes that are not UTF-8 are replaced, and each stream is cut at 16 MiB. File reads and writes are byte-exact |
| Manifest environment | Exported in the shell command, so the values are visible in the guest's process list. Do not put secrets there |
| Spec in state | A raw create `spec` is not saved. To replace a lost spec-made sandbox from another process, pass `resume_spec=` to the client |

**Not supported** (refused, not ignored): sandbox users and `run_as`, manifest mounts. PTY sessions and exposed ports
raise the SDK's "not supported" errors.

**Limits:** one file, and the whole workspace archive, must fit in 64 MiB. A snapshot holding symlinks that point
outside the workspace (for example a Python virtualenv) is refused on restore.

The provider overrides underscore-prefixed hooks of the SDK's `BaseSandboxSession`, so it is pinned to
`openai-agents` 0.30.x. There is no TypeScript provider.

## What is proven

- **Tested** (`python/tests/test_openai_agents.py`, openai-agents 0.30.0, in CI): create, exec, environment, binary
  read and write, timeout, path and symlink confinement, refusals, state round trip, reattach, restore into a new
  sandbox, and one `Runner.run` with a scripted model calling the shell tool. The FluxVM API there is a stand-in that
  runs the commands **on the test machine**: there is no VM and no FluxVM daemon.
- **Not tested:** any real daemon or guest, any backend's behaviour, a real model, `apply_patch` and the other
  capabilities, concurrency, large workspaces, the runner's human-approval pause and resume.
- **Written but never run:** `python/tests/live_openai_agents.py`, for a KVM host with the golden template.
