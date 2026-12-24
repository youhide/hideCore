# 0019. Every stream to the guest has its own flow control

- **Status:** Accepted
- **Date:** 2026-12-21

## Context

Each client connection, to the Docker socket or to a published port, crosses
to the guest as a vsock connection of its own. All of them share one queue in
the VM's vsock device.

A client that stops reading (`docker logs | less`, a paused debugger, a
program that reads the output of `attach` only after `start` answers) fills
its connection. Virtualization.framework then stops taking bytes from the
queue, and with it from **every** connection: on the Intel Mac, one container
printing to an attached client that did not read froze the whole engine, a
`_ping` included, until that client left. The other direction does not have
the problem: Linux gives every connection its own room.

## Decision

`hidecore-stream` carries a connection through the tunnel, with the same code
at both ends:

- Each end always empties the tunnel at once, whatever its own client does.
- Neither end sends more than 1 MiB the other has not passed on. What is
  passed on comes back as credit.
- The end of one way is a frame too, so a connection can close one way and go
  on the other.
- Neither end closes the tunnel before the other has passed on all that came. The
  first one that was done used to: credit for the last bytes then met a closed
  connection, and on Windows what carries the tunnel dropped those bytes. 3 of 100
  `docker exec` with 930 kB of output lost up to 195 kB, and ended with 0. The
  connection itself is let go at once, and nothing waits for the tunnel.
- Who takes no more is still heard to the end: a program may end without reading all
  of its input, and what it said is on its way. The input that nobody takes is dropped
  as it comes, with credit given for it, so it never piles up; no more of it is taken
  once the output has ended.
- A connection that breaks at one end is told to the other in a frame of its own
  (`BROKEN`). So a tunnel that breaks is told from a client that leaves and from a
  server that resets: only the first is an error, and is logged.

The Docker socket and TCP ports use it. UDP ports do not: they drop what does
not fit, as a network does.

## Alternatives considered

- **Larger socket buffers on the Mac:** the stall comes later, not never.
- **Buffering without a limit in the daemon:** one unread stream takes all of
  the Mac's memory.
- **One vsock connection with an existing multiplexer** (HTTP/2, yamux): the
  same flow control, plus a connection to share and a library to follow.

## Consequences

- A stopped reader stops only its own container, as on Linux.
- An unread connection holds at most 1 MiB at each end.
- Throughput is where it was, as far as a busy Mac can tell: 64–218 MiB/s of
  `docker run` output against 66–166 MiB/s before, and 120–412 MiB/s from a
  published port against 144–232 MiB/s. To be measured again on an idle one.
- Guest and daemon must speak the same frames: protocol 6.
