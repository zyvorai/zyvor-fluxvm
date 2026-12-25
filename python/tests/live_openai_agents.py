# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
"""Live check of the OpenAI Agents provider against a real daemon (KVM host, golden template). No model is called.

It has NOT been run yet. Same prerequisites as ``live_vm.py``, plus ``pip install "./python[openai-agents]"``:

    FLUXVM_LIVE_URL=http://127.0.0.1:7788 python3 -m unittest python/tests/live_openai_agents.py
"""
import io
import json
import os
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))

URL = os.environ.get("FLUXVM_LIVE_URL")
SPEC = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "examples",
                    "fluxvm-native-agent.json")


@unittest.skipUnless(URL, "FLUXVM_LIVE_URL not set")
class LiveOpenAIAgents(unittest.IsolatedAsyncioTestCase):
    async def test_exec_files_timeout_and_restore(self):
        from agents.sandbox.errors import ExecTimeoutError
        from agents.sandbox.snapshot import LocalSnapshotSpec

        from fluxvm.openai_agents import FluxVMSandboxClient, FluxVMSandboxClientOptions

        with open(SPEC) as f:
            spec = json.load(f)
        spec["name"] = "live-openai-agents"
        client = FluxVMSandboxClient(URL, token=os.environ.get("FLUXVM_TOKEN"))
        with tempfile.TemporaryDirectory() as tmp:
            session = await client.create(options=FluxVMSandboxClientOptions(spec=spec, ttl_seconds=900),
                                          snapshot=LocalSnapshotSpec(base_path=Path(tmp)))
            blob = bytes(range(256))
            async with session:
                self.assertEqual((await session.exec("pwd")).stdout.strip(), b"/workspace")
                await session.write(Path("a.bin"), io.BytesIO(blob))
                with self.assertRaises(ExecTimeoutError):
                    await session.exec("sleep 10", timeout=2)
            async with await client.resume(session.state) as resumed:
                self.assertEqual((await resumed.read(Path("a.bin"))).read(), blob)


if __name__ == "__main__":
    unittest.main()
