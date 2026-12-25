# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
"""A FluxVM sandbox provider for the OpenAI Agents SDK (``openai-agents``).

    pip install "fluxvm[openai-agents]"        # Python 3.10+

    client = FluxVMSandboxClient("http://127.0.0.1:7788", token=...)
    run_config = RunConfig(sandbox=SandboxRunConfig(client=client))

Each session is one FluxVM VM sandbox, which needs a guest running the FluxVM agent with ``sh`` and ``tar``.
Process (``procbox``) sandboxes are not supported: they take workspace-relative paths only.
Not supported: PTY, sandbox users, mounts, exposed ports. See docs/openai-agents-sandbox.md.

The provider overrides underscore-prefixed hooks of the SDK's ``BaseSandboxSession``, so the SDK version is
pinned to one minor release.
"""

import asyncio
import io
import math
import re
import shlex
import time
import uuid
from pathlib import Path
from typing import Any, Dict, Literal, Optional, Union

from agents.sandbox.errors import (
    ConfigurationError,
    ErrorCode,
    ExecTimeoutError,
    ExecTransportError,
    MountConfigError,
    WorkspaceArchiveReadError,
    WorkspaceArchiveWriteError,
    WorkspaceReadNotFoundError,
    WorkspaceStartError,
    WorkspaceWriteTypeError,
)
from agents.sandbox.manifest import Manifest
from agents.sandbox.session import SandboxSession, SandboxSessionState
from agents.sandbox.session.base_sandbox_session import BaseSandboxSession
from agents.sandbox.session.dependencies import Dependencies
from agents.sandbox.session.manager import Instrumentation
from agents.sandbox.session.sandbox_client import BaseSandboxClient, BaseSandboxClientOptions
from agents.sandbox.session.tar_workspace import shell_tar_exclude_args
from agents.sandbox.snapshot import SnapshotBase, SnapshotSpec, resolve_snapshot
from agents.sandbox.types import ExecResult, User
from agents.sandbox.util.tar_utils import prepare_tar_bytes_for_hydration, validate_tar_bytes
from agents.sandbox.workspace_paths import sandbox_path_str
from pydantic import ConfigDict, Field

from .client import MAX_FILE_TRANSFER_BYTES, FluxVM, Sandbox
from .errors import ApiError, AuthError, FluxVMError, NotFound, RequestTimeout
from .models import SandboxInfo

__all__ = [
    "FluxVMSandboxClient",
    "FluxVMSandboxClientOptions",
    "FluxVMSandboxSession",
    "FluxVMSandboxSessionState",
]

_BACKEND = "fluxvm"
_ENV_NAME = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")
_READY_POLL_SECS = 1.0


class FluxVMSandboxClientOptions(BaseSandboxClientOptions):
    """How to create the sandbox. ``template`` / ``spec`` / ``vcpus`` / ``memory_mib`` / ``ttl_seconds``
    are passed to ``POST /v1/sandboxes``; ``None`` leaves the server default.

    ``ttl_seconds`` defaults to one hour so that a crashed application does not leave VMs running.
    The server deletes the sandbox when it expires, even mid-run: raise it for long runs.
    ``exec_timeout_s`` applies to commands the SDK runs without a timeout.
    """

    model_config = ConfigDict(frozen=True, extra="forbid")

    type: Literal["fluxvm"] = _BACKEND
    template: Optional[str] = None
    spec: Optional[Dict[str, Any]] = None
    vcpus: Optional[int] = Field(default=None, gt=0)
    memory_mib: Optional[int] = Field(default=None, gt=0)
    ttl_seconds: Optional[int] = Field(default=3600, gt=0)
    create_timeout_s: float = Field(default=300.0, gt=0)
    ready_timeout_s: float = Field(default=180.0, gt=0)
    exec_timeout_s: int = Field(default=300, gt=0)


class FluxVMSandboxSessionState(SandboxSessionState):
    """What is needed to reattach. It never holds the API URL, the token or a raw create ``spec``."""

    type: Literal["fluxvm"] = _BACKEND
    sandbox_id: str
    template: Optional[str] = None
    used_spec: bool = False
    vcpus: Optional[int] = None
    memory_mib: Optional[int] = None
    ttl_seconds: Optional[int] = 3600
    create_timeout_s: float = 300.0
    ready_timeout_s: float = 180.0
    exec_timeout_s: int = 300


def _check_manifest(manifest: Manifest) -> None:
    if manifest.mount_targets():
        raise MountConfigError(message="FluxVM sandboxes do not support manifest mounts",
                               context={"backend": _BACKEND})
    if manifest.users or manifest.groups:
        raise ConfigurationError(
            message="FluxVM sandboxes do not support sandbox users or groups (including run_as)",
            error_code=ErrorCode.SANDBOX_CONFIG_INVALID, op="start", context={"backend": _BACKEND})


def _reject_user(user: Union[str, User, None], op: Literal["exec", "read", "write"]) -> None:
    if user is not None:
        raise ConfigurationError(
            message="FluxVM sandboxes do not support sandbox users; call `{}` without `user`".format(op),
            error_code=ErrorCode.SANDBOX_CONFIG_INVALID, op=op, context={"backend": _BACKEND})


def _agent_message(error: BaseException) -> str:
    """The guest agent's message. It arrives as ``200 {"result": "error"}``, or as a 400 ``{"error": ...}``."""
    body = getattr(error, "body", None)
    if isinstance(body, dict):
        return str(body.get("message") or body.get("error") or "")
    return str(body or "")


def _create_sandbox(fluxvm: FluxVM, options: Any, spec: Optional[Dict[str, Any]]) -> Sandbox:
    return fluxvm.create_sandbox(
        template=options.template, spec=spec, vcpus=options.vcpus, memory_mib=options.memory_mib,
        ttl_seconds=options.ttl_seconds, timeout=options.create_timeout_s)


class FluxVMSandboxSession(BaseSandboxSession):
    state: FluxVMSandboxSessionState

    def __init__(self, state: FluxVMSandboxSessionState, fluxvm: FluxVM) -> None:
        self.state = state
        self._fluxvm = fluxvm
        self._root_ready = False

    def _sandbox(self) -> Sandbox:
        return Sandbox(self._fluxvm, SandboxInfo(id=self.state.sandbox_id, name="", status=""))

    # ---------------------------------------------------------------- lifecycle

    async def _ensure_backend_started(self) -> None:
        """Wait until the guest agent answers: a new VM is still booting when create returns."""
        sandbox = self._sandbox()
        deadline = time.monotonic() + self.state.ready_timeout_s
        last: Optional[BaseException] = None
        while True:
            try:
                if (await asyncio.to_thread(sandbox.run, "true", 10)).exit_code == 0:
                    return
            except (AuthError, NotFound):
                raise
            except FluxVMError as error:
                last = error
            if time.monotonic() >= deadline:
                raise WorkspaceStartError(
                    path=self._workspace_root_path(), cause=last,
                    message="the FluxVM guest agent did not answer in time")
            await asyncio.sleep(_READY_POLL_SECS)

    async def _prepare_backend_workspace(self) -> None:
        root = self._workspace_root_path()
        result = await self.exec("mkdir", "-p", "--", root.as_posix(), shell=False)
        if not result.ok():
            raise WorkspaceStartError(path=root, context={"exit_code": result.exit_code})
        self._root_ready = True

    async def _apply_manifest(self, *, only_ephemeral: bool = False, provision_accounts: bool = True) -> Any:
        _check_manifest(self.state.manifest)
        return await super()._apply_manifest(only_ephemeral=only_ephemeral,
                                             provision_accounts=provision_accounts)

    async def _shutdown_backend(self) -> None:
        try:
            await asyncio.to_thread(self._sandbox().delete)
        except NotFound:
            pass

    async def running(self) -> bool:
        try:
            info = await asyncio.to_thread(self._sandbox().refresh)
        except FluxVMError:
            return False
        return info.status == "running"

    # --------------------------------------------------------------------- exec

    def _prepare_exec_command(self, *command: Union[str, Path], shell: Any, user: Any) -> "list[str]":
        _reject_user(user, "exec")
        return super()._prepare_exec_command(*command, shell=shell, user=None)

    async def _exec_internal(self, *command: Union[str, Path], timeout: Optional[float] = None) -> ExecResult:
        # One shell string rather than the API's argv form, which not every FluxVM backend accepts.
        script = ""
        if self._root_ready:
            script = "cd -- {} || exit 125\n".format(shlex.quote(self.state.manifest.root))
        for name, value in (await self.state.manifest.environment.resolve()).items():
            if not _ENV_NAME.fullmatch(name):
                raise ConfigurationError(
                    message="invalid environment variable name in the manifest",
                    error_code=ErrorCode.SANDBOX_CONFIG_INVALID, op="exec", context={"backend": _BACKEND})
            script += "export {}={}\n".format(name, shlex.quote(value))
        script += shlex.join([str(part) for part in command])
        seconds = self.state.exec_timeout_s if timeout is None else max(1, math.ceil(timeout))
        try:
            result = await asyncio.to_thread(self._sandbox().run, script, seconds)
        except RequestTimeout as error:
            raise ExecTimeoutError(command=command, timeout_s=seconds, cause=error) from error
        except ApiError as error:
            message = _agent_message(error)
            if "exceeded" in message and "timeout" in message:
                raise ExecTimeoutError(command=command, timeout_s=seconds, cause=error) from error
            raise ExecTransportError(command=command, cause=error, context={"backend": _BACKEND}) from error
        except FluxVMError as error:
            raise ExecTransportError(command=command, cause=error, context={"backend": _BACKEND}) from error
        return ExecResult(stdout=result.stdout.encode("utf-8"), stderr=result.stderr.encode("utf-8"),
                          exit_code=result.exit_code)

    # -------------------------------------------------------------------- files

    async def _validate_path_access(self, path: Union[Path, str], *, for_write: bool = False) -> Path:
        # Resolves symlinks inside the guest, so a link cannot lead outside the workspace.
        return await self._validate_remote_path_access(path, for_write=for_write)

    async def read(self, path: Path, *, user: Union[str, User, None] = None) -> io.IOBase:
        _reject_user(user, "read")
        target = await self._validate_path_access(path)
        try:
            data = await asyncio.to_thread(self._sandbox().read_file, sandbox_path_str(target))
        except ApiError as error:
            if "No such file" in _agent_message(error):
                raise WorkspaceReadNotFoundError(path=path, cause=error) from error
            raise WorkspaceArchiveReadError(path=path, cause=error) from error
        except FluxVMError as error:
            raise WorkspaceArchiveReadError(path=path, cause=error) from error
        return io.BytesIO(data)

    async def write(self, path: Path, data: io.IOBase, *, user: Union[str, User, None] = None) -> None:
        _reject_user(user, "write")
        target = await self._validate_path_access(path, for_write=True)
        payload = data.read()
        if isinstance(payload, str):
            payload = payload.encode("utf-8")
        if not isinstance(payload, (bytes, bytearray)):
            raise WorkspaceWriteTypeError(path=target, actual_type=type(payload).__name__)
        try:
            await asyncio.to_thread(self._sandbox().write_file, sandbox_path_str(target), bytes(payload))
        except (FluxVMError, ValueError) as error:  # ValueError: above the 64 MiB transfer limit
            raise WorkspaceArchiveWriteError(path=target, cause=error) from error

    # ---------------------------------------------------------------- workspace

    async def persist_workspace(self) -> io.IOBase:
        """A tar of the workspace root. It has to fit the guest agent's 64 MiB file limit."""
        root = self._workspace_root_path()
        archive = "/tmp/fluxvm-agents-{}.tar".format(self.state.session_id.hex)
        excludes = " ".join(shell_tar_exclude_args(self._persist_workspace_skip_relpaths()))
        script = "umask 077 && tar {} -C {} -cf {} .".format(
            excludes, shlex.quote(root.as_posix()), archive)
        try:
            result = await self.exec(script, shell=["sh", "-c"])
            if not result.ok():
                raise WorkspaceArchiveReadError(path=root, context={
                    "exit_code": result.exit_code,
                    "stderr": result.stderr.decode("utf-8", errors="replace")[:4096]})
            data = await asyncio.to_thread(self._sandbox().read_file, archive)
        except FluxVMError as error:
            raise WorkspaceArchiveReadError(path=root, cause=error) from error
        finally:
            await self._remove_quietly(archive)
        return io.BytesIO(data)

    async def hydrate_workspace(self, data: io.IOBase) -> None:
        root = self._workspace_root_path()
        archive = "/tmp/fluxvm-agents-{}.tar".format(self.state.session_id.hex)
        raw = data.read()
        if not isinstance(raw, (bytes, bytearray)):
            raise WorkspaceWriteTypeError(path=root, actual_type=type(raw).__name__)
        try:
            validate_tar_bytes(bytes(raw), allow_external_symlink_targets=False)
            payload = prepare_tar_bytes_for_hydration(bytes(raw))
            await asyncio.to_thread(self._sandbox().write_file, archive, payload, 0o600)
            result = await self.exec("sh", "-c", 'mkdir -p -- "$1" && tar -xf "$2" -C "$1"', "sh",
                                     root.as_posix(), archive, shell=False)
            if not result.ok():
                raise WorkspaceArchiveWriteError(path=root, context={
                    "exit_code": result.exit_code,
                    "stderr": result.stderr.decode("utf-8", errors="replace")[:4096]})
        except (FluxVMError, ValueError) as error:  # ValueError covers unsafe tar members and size
            raise WorkspaceArchiveWriteError(path=root, cause=error) from error
        finally:
            await self._remove_quietly(archive)

    async def _remove_quietly(self, path: str) -> None:
        try:
            await self.exec("rm", "-f", "--", path, shell=False)
        except Exception:  # best effort: the VM is discarded with the session anyway
            pass


class FluxVMSandboxClient(BaseSandboxClient[Optional[FluxVMSandboxClientOptions]]):
    """Sandbox client for ``SandboxRunConfig(client=...)``.

    :param base_url: the FluxVM API. Or pass a configured :class:`fluxvm.FluxVM` as ``fluxvm=``.
    :param token: bearer token with the ``admin`` role (guest routes need it). Keep it in the
        application: it is never written to session state or sent into the sandbox.
    :param resume_spec: the create ``spec``, needed only to *replace* a sandbox created from a spec
        when resuming in a new process (the spec is not saved in session state).
    """

    backend_id = _BACKEND
    supports_default_options = True

    def __init__(
        self,
        base_url: Optional[str] = None,
        *,
        token: Optional[str] = None,
        fluxvm: Optional[FluxVM] = None,
        resume_spec: Optional[Dict[str, Any]] = None,
        instrumentation: Optional[Instrumentation] = None,
        dependencies: Optional[Dependencies] = None,
    ) -> None:
        if (fluxvm is None) == (base_url is None) or (fluxvm is not None and token is not None):
            raise ValueError("pass either base_url (with an optional token) or fluxvm=")
        self._fluxvm = fluxvm if fluxvm is not None else FluxVM(base_url, token=token)
        self._resume_spec = resume_spec
        self._specs: Dict[uuid.UUID, Dict[str, Any]] = {}
        self._instrumentation = instrumentation or Instrumentation()
        self._dependencies = dependencies

    async def create(
        self,
        *,
        snapshot: Union[SnapshotSpec, SnapshotBase, None] = None,
        manifest: Optional[Manifest] = None,
        options: Optional[FluxVMSandboxClientOptions] = None,
    ) -> SandboxSession:
        options = options or FluxVMSandboxClientOptions()
        manifest = manifest or Manifest()
        _check_manifest(manifest)
        self._validate_manifest_for_create(manifest)
        session_id = uuid.uuid4()
        snapshot_instance = resolve_snapshot(snapshot, str(session_id))
        sandbox = await asyncio.to_thread(_create_sandbox, self._fluxvm, options, options.spec)
        if options.spec is not None:
            self._specs[session_id] = options.spec
        state = FluxVMSandboxSessionState(
            session_id=session_id, manifest=manifest, snapshot=snapshot_instance, sandbox_id=sandbox.id,
            used_spec=options.spec is not None,
            **options.model_dump(exclude={"type", "spec"}),
        )
        return self._wrap_session(FluxVMSandboxSession(state, self._fluxvm),
                                  instrumentation=self._instrumentation)

    async def delete(self, session: SandboxSession) -> SandboxSession:
        inner = session._inner
        if not isinstance(inner, FluxVMSandboxSession):
            raise TypeError("FluxVMSandboxClient.delete expects a FluxVMSandboxSession")
        await inner._shutdown_backend()
        return session

    async def resume(self, state: SandboxSessionState) -> SandboxSession:
        """Reattach to the saved sandbox. If it is gone, create a replacement; the SDK then restores
        the workspace from ``state.snapshot`` (nothing is restored with the default no-op snapshot)."""
        if not isinstance(state, FluxVMSandboxSessionState):
            raise TypeError("FluxVMSandboxClient.resume expects a FluxVMSandboxSessionState")
        state.assert_path_grants_rebound()
        _check_manifest(state.manifest)
        reattached = True
        try:
            await asyncio.to_thread(self._fluxvm.get_sandbox, state.sandbox_id)
        except NotFound:
            spec = self._specs.get(state.session_id, self._resume_spec)
            if state.used_spec and spec is None:
                raise ConfigurationError(
                    message="the sandbox is gone and was created from a spec; pass resume_spec= to replace it",
                    error_code=ErrorCode.SANDBOX_CONFIG_INVALID, op="start", context={"backend": _BACKEND})
            sandbox = await asyncio.to_thread(_create_sandbox, self._fluxvm, state, spec)
            state.sandbox_id = sandbox.id
            state.workspace_root_ready = False
            reattached = False
        inner = FluxVMSandboxSession(state, self._fluxvm)
        inner._set_start_state_preserved(reattached)
        return self._wrap_session(inner, instrumentation=self._instrumentation)

    def deserialize_session_state(self, payload: Dict[str, object]) -> SandboxSessionState:
        return self._deserialize_session_state_payload(payload, FluxVMSandboxSessionState)
