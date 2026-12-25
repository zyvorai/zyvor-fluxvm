# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
"""The OpenAI Agents provider against ``exec_server`` (commands run on this machine, no VM, no model).

Skipped when ``openai-agents`` is not installed: ``pip install "./python[openai-agents]"``.
"""
import io
import json
import os
import shutil
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

try:
    import agents  # noqa: F401
except ImportError:
    # CI's provider job sets this, so a broken install fails there instead of skipping.
    if os.environ.get("FLUXVM_REQUIRE_OPENAI_AGENTS"):
        raise
    agents = None

if agents is not None:
    from agents import ModelResponse, RunConfig, Runner, Usage
    from agents.models.interface import Model
    from agents.sandbox import Manifest, SandboxAgent, SandboxRunConfig
    from agents.sandbox.capabilities import Shell
    from agents.sandbox.entries import File, S3Mount, InContainerMountStrategy, MountpointMountPattern
    from agents.sandbox.errors import (
        ConfigurationError,
        ExecTimeoutError,
        InvalidManifestPathError,
        MountConfigError,
        WorkspaceReadNotFoundError,
    )
    from agents.sandbox.manifest import Environment
    from agents.sandbox.snapshot import LocalSnapshotSpec
    from openai.types.responses import ResponseFunctionToolCall, ResponseOutputMessage, ResponseOutputText

    from exec_server import ExecServer
    from fluxvm.openai_agents import FluxVMSandboxClient, FluxVMSandboxClientOptions

    class ScriptedModel(Model):
        """Calls the shell tool once, then answers. Stands in for a real model."""

        def __init__(self, command):
            self.command = command
            self.inputs = []

        async def get_response(self, system_instructions, input, model_settings, tools, *args, **kwargs):
            self.inputs.append(input)
            if len(self.inputs) == 1:
                item = ResponseFunctionToolCall(
                    type="function_call", call_id="c1", name="exec_command",
                    arguments=json.dumps({"cmd": self.command}))
            else:
                item = ResponseOutputMessage(
                    id="m1", type="message", role="assistant", status="completed",
                    content=[ResponseOutputText(type="output_text", text="done", annotations=[])])
            return ModelResponse(output=[item], usage=Usage(), response_id=None)

        def stream_response(self, *args, **kwargs):
            raise NotImplementedError


@unittest.skipIf(agents is None, "openai-agents is not installed")
class ProviderTest(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        self.tmp = os.path.realpath(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.root = os.path.join(self.tmp, "work space")  # a space, to catch quoting mistakes
        self.server = ExecServer(self.root)
        self.addCleanup(self.server.close)
        self.client = FluxVMSandboxClient(self.server.url, token="secret-token")

    def manifest(self, **kwargs):
        return Manifest(root=self.root, **kwargs)

    async def session(self, **kwargs):
        kwargs.setdefault("manifest", self.manifest())
        return await self.client.create(**kwargs)

    async def test_exec_files_and_delete(self):
        manifest = self.manifest(entries={"seed.txt": File(content=b"seed")},
                                 environment=Environment(value={"GREETING": "it's $HOME"}))
        async with await self.session(manifest=manifest) as s:
            r = await s.exec("pwd; cat seed.txt; echo; printf %s \"$GREETING\"")
            self.assertEqual(r.stdout.decode(), "{}\nseed\nit's $HOME".format(self.root), r.stderr)
            self.assertEqual((await s.exec("sh", "-c", "exit 7", shell=False)).exit_code, 7)
            blob = bytes(range(256))
            await s.write(Path("sub/blob.bin"), io.BytesIO(blob))
            self.assertEqual((await s.read(Path("sub/blob.bin"))).read(), blob)
            self.assertIn("seed.txt", [os.path.basename(e.path) for e in await s.ls(".")])
            self.assertTrue(await s.running())
        self.assertEqual(self.server.sandboxes, {})
        self.assertFalse(await s.running())
        await self.client.delete(s)  # the runner calls this after shutdown: must not raise

    async def test_options_reach_the_api(self):
        options = FluxVMSandboxClientOptions(template="py", vcpus=2, memory_mib=1024, ttl_seconds=60)
        s = await self.session(options=options)
        self.assertEqual(self.server.created[-1],
                         {"template": "py", "vcpus": 2, "memory_mib": 1024, "ttl_seconds": 60})
        await self.client.delete(s)

    async def test_waits_for_a_booting_guest(self):
        self.server.boot_failures = 2
        async with await self.session() as s:
            self.assertTrue((await s.exec("true")).ok())

    async def test_timeout(self):
        async with await self.session() as s:
            with self.assertRaises(ExecTimeoutError):
                await s.exec("sleep 3", timeout=1)

    async def test_path_confinement_and_missing_file(self):
        outside = os.path.join(self.tmp, "outside.txt")
        Path(outside).write_text("secret")
        async with await self.session() as s:
            with self.assertRaises(WorkspaceReadNotFoundError):
                await s.read(Path("nope.txt"))
            with self.assertRaises(InvalidManifestPathError):
                await s.read(Path("../outside.txt"))
            await s.exec("ln", "-s", outside, "link", shell=False)
            with self.assertRaises(InvalidManifestPathError):
                await s.read(Path("link"))

    async def test_unsupported_features_are_refused(self):
        with self.assertRaises(MountConfigError):
            await self.session(manifest=self.manifest(entries={"m": S3Mount(
                bucket="b", mount_strategy=InContainerMountStrategy(pattern=MountpointMountPattern()))}))
        with self.assertRaises(ConfigurationError):
            await self.session(manifest=self.manifest(users=[agents.sandbox.types.User(name="bob")]))
        self.assertEqual(self.server.created, [])
        async with await self.session() as s:
            with self.assertRaises(ConfigurationError):
                await s.exec("id", user="bob")

    async def test_state_holds_no_secrets(self):
        s = await self.session(options=FluxVMSandboxClientOptions(spec={"cloud_init": "spec-secret"}))
        payload = self.client.serialize_session_state(s.state)
        text = json.dumps(payload)
        for secret in ("secret-token", "spec-secret", self.server.url):
            self.assertNotIn(secret, text)
        state = self.client.deserialize_session_state(payload)
        self.assertEqual(state.sandbox_id, s.state.sandbox_id)
        await self.client.delete(s)
        other = FluxVMSandboxClient(self.server.url)
        with self.assertRaises(ConfigurationError):  # gone, and the spec is not in the state
            await other.resume(state)

    async def test_resume_reattaches_to_a_live_sandbox(self):
        s = await self.session()
        await s.start()
        await s.exec("echo kept > f")
        state = self.client.deserialize_session_state(self.client.serialize_session_state(s.state))
        resumed = await FluxVMSandboxClient(self.server.url).resume(state)
        async with resumed:
            self.assertEqual((await resumed.exec("cat f")).stdout, b"kept\n")
            self.assertEqual(len(self.server.created), 1)

    async def test_resume_restores_the_snapshot_into_a_replacement(self):
        spec = LocalSnapshotSpec(base_path=Path(self.tmp) / "snapshots")
        s = await self.session(snapshot=spec)
        blob = bytes(range(256))
        async with s:
            await s.write(Path("dir/blob.bin"), io.BytesIO(blob))
        self.assertFalse(os.path.exists(self.root))  # the VM and its disk are gone
        first = s.state.sandbox_id
        state = self.client.deserialize_session_state(self.client.serialize_session_state(s.state))
        async with await self.client.resume(state) as resumed:
            self.assertNotEqual(resumed.state.sandbox_id, first)
            self.assertEqual((await resumed.read(Path("dir/blob.bin"))).read(), blob)

    async def test_agent_run_uses_the_sandbox(self):
        model = ScriptedModel("echo from-the-sandbox > out.txt; cat out.txt")
        agent = SandboxAgent(name="t", instructions="x", model=model, capabilities=[Shell()],
                             default_manifest=self.manifest())
        result = await Runner.run(agent, "go", run_config=RunConfig(
            sandbox=SandboxRunConfig(client=self.client), tracing_disabled=True))
        self.assertEqual(result.final_output, "done")
        outputs = [i["output"] for i in model.inputs[1] if i.get("type") == "function_call_output"]
        self.assertIn("from-the-sandbox", outputs[0])
        self.assertEqual(len(self.server.created), 1)
        self.assertEqual(self.server.sandboxes, {})


if __name__ == "__main__":
    unittest.main()
