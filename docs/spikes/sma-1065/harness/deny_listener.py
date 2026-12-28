# SPDX-License-Identifier: Apache-2.0
"""A proxy that refuses each request and records its target.

The harness sets HTTP_PROXY and HTTPS_PROXY to this listener. It records only the
requests that reach it. A process that ignores these variables and connects directly to
an outside host is not seen. So an empty record does not prove that no process did that.
"""

from __future__ import annotations

import asyncio
import time

import common


async def handle(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
    try:
        try:
            first = await asyncio.wait_for(reader.read(1), 5)
        except TimeoutError:
            first = b""
        if not first:
            return  # a connect with no data is not a call
        try:
            line = first + await asyncio.wait_for(reader.readline(), 5)
        except (TimeoutError, ValueError):
            line = b""
        fields = line.decode("latin-1").split()
        target = fields[1] if len(fields) > 1 else ""
        # A proxy call has a host: "CONNECT host:443" or "GET http://host/...". A path is a
        # direct request to this port. The bare path "/" comes from local port scanners and
        # is not recorded. Each other path is recorded, because an agent can call this port
        # directly (the LangSmith endpoint of langgraph-l1 is this port).
        if target and target != "/":
            kind = "direct" if target.startswith("/") else "proxy"
            common.append_ndjson(
                common.deny_path(), {"t_epoch_ms": int(time.time() * 1000), "target": target, "kind": kind}
            )
        writer.write(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
        await writer.drain()
    except ConnectionError:
        pass
    finally:
        writer.close()


async def main() -> None:
    server = await asyncio.start_server(handle, common.HOST, common.DENY_PORT)
    async with server:
        await server.serve_forever()


if __name__ == "__main__":
    try:
        asyncio.run(main())
    except KeyboardInterrupt:
        pass
