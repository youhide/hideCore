#!/usr/bin/env python3
"""A slow link in front of a TCP server, for a kernel without netem.

    slow-link.py LISTEN_PORT TARGET_PORT ONE_WAY_MS MBIT CONTROL_FILE

Bytes reach the other side ONE_WAY_MS later, at MBIT megabits a second each way,
shared by all connections. Connections take one round trip to open, as TCP's do.
What CONTROL_FILE holds is read every 50 ms: "silent" drops the link without
closing anything, as a laptop's network does when it goes; "closed" refuses and
ends connections; anything else lets bytes through. What came while silent comes
through afterwards, as TCP's repeats would have it.
Each connection, and the bytes each way, are in CONTROL_FILE.log.
"""

import asyncio
import sys
import time

listen, target, delay, mbit, control = sys.argv[1:6]
delay = float(delay) / 1000
rate = float(mbit) * 1e6 / 8
state = ""
free = {"up": 0.0, "down": 0.0}
opened = 0
total = {"up": 0, "down": 0}
writers = set()


def say(text):
    with open(control + ".log", "a") as log:
        log.write(f"{time.time():.3f} {text}\n")


async def follow_control():
    global state
    while True:
        try:
            with open(control) as file:
                now = file.read().strip()
        except FileNotFoundError:
            now = ""
        if now != state:
            state = now
            say(f"state {state or 'open'}")
        if state == "closed":
            for writer in list(writers):
                writer.transport.abort()
        await asyncio.sleep(0.05)


async def carry(reader, writer, way):
    queue = asyncio.Queue()

    async def take():
        while True:
            try:
                data = await reader.read(16384)
            except OSError:
                data = b""
            now = time.monotonic()
            free[way] = max(free[way], now) + len(data) / rate
            total[way] += len(data)
            # Bytes that wait for the line, or are on it.
            await queue.put((free[way] + delay, data))
            if not data:
                return
            # A buffer's worth, not all that the sender has.
            while free[way] - time.monotonic() > 0.25:
                await asyncio.sleep(0.01)

    taking = asyncio.create_task(take())
    try:
        while True:
            due, data = await queue.get()
            wait = due - time.monotonic()
            if wait > 0:
                await asyncio.sleep(wait)
            while state == "silent":
                await asyncio.sleep(0.05)
            if not data:
                writer.write_eof()
                return
            writer.write(data)
            await writer.drain()
    except OSError:
        pass
    finally:
        await taking


async def connection(reader, writer):
    global opened
    if state == "closed":
        writer.transport.abort()
        return
    opened += 1
    number = opened
    say(f"open {number}")
    writers.add(writer)
    await asyncio.sleep(2 * delay)
    while state == "silent":
        await asyncio.sleep(0.05)
    try:
        far_reader, far_writer = await asyncio.open_connection("127.0.0.1", int(target))
    except OSError:
        writer.transport.abort()
        return
    writers.add(far_writer)
    await asyncio.gather(carry(reader, far_writer, "up"), carry(far_reader, writer, "down"))
    for one in (writer, far_writer):
        writers.discard(one)
        one.close()
    say(f"close {number} up {total['up']} down {total['down']}")


async def main():
    server = await asyncio.start_server(connection, "127.0.0.1", int(listen))
    async with server:
        await asyncio.gather(server.serve_forever(), follow_control())


asyncio.run(main())
