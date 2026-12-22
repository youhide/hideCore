# 0027. Local HTTPS is asked for, and can only speak for our own names

- **Status:** Accepted. The user's own certificate and the proxy (points 11 to 15) are built.
  The CA of our own (points 1 to 10) is accepted after its trial on a Mac, and not built yet.
- **Date:** 2026-12-22

## Context

The names under `hidecore.localhost` ([ADR 0021](0021-local-domains-are-names-under-localhost.md))
answer over HTTP. No public CA signs names under `.localhost`, so HTTPS for them needs a
CA of the user's own machine, which its programs are told to trust. That is a lot to ask:
whoever has the key of a CA that a computer trusts can pretend to be any site to it.

### What it would be good for

Browsers treat `localhost` as secure already. Tried with Chromium 159, on
`http://shop.hidecore.localhost`: the page is a
[secure context](https://www.w3.org/TR/secure-contexts/), and cookies with `Secure`, with
`SameSite=None` and with the prefixes `__Host-` and `__Secure-` are kept and sent back.

| Need | Over HTTP today |
| --- | --- |
| Service workers, camera, clipboard, WebCrypto | Work, as in any secure context. |
| `Secure` cookies in Chrome and Edge | Work. |
| `Secure` cookies in Safari | Not kept. A [fix](https://bugs.webkit.org/show_bug.cgi?id=232088) has landed in part. |
| Signing in through a provider | Many take `http://` only for `localhost` itself, not for a name under it. |
| HTTP/2 and later in a browser | No: browsers speak them only over TLS. |
| An app that sends every request to `https://` | Fails, unless it is told not to. |

So it is for some projects, and most need nothing.

## Decision

1. **Off, and one step of its own.** `hidecore https on`, and a button in Settings that says
   what is about to be trusted before the system asks. Never in the welcome, never by
   itself, and nothing else waits for it. While it is off nothing listens on 443.
2. **The CA can sign our names and nothing else,** and that is in what the computer trusts,
   not only in what we do. Certificates carry critical name constraints: only
   `hidecore.localhost` and what is below it, and **no IP address**. A list of permitted
   names alone says nothing of addresses: with only that, OpenSSL, `curl`, Node, Go and
   Chromium all took a certificate for `127.0.0.1` from such a CA. It is for servers
   only (`serverAuth`).
3. **The root's key does not outlive its first minute.** Whether the limits of a root itself
   count is up to each program: Java took `example.com` from it. All of them honor those of
   a certificate below. So the root signs one intermediate with the same limits, and its key is
   dropped without ever being written to a disk. What is trusted can sign nothing more,
   and what can still sign is limited for everyone:

   | A certificate from the key we keep, for | OpenSSL, `curl` | Node 22 | Go 1.27 | Java 21 | Chromium 159 |
   | --- | --- | --- | --- | --- | --- |
   | `api.shop.hidecore.localhost` | yes | yes | yes | yes | yes |
   | `app.localhost`, `127.0.0.1` | no | no | no | no | no |

   Edge [always enforces](https://learn.microsoft.com/en-us/deployedge/microsoft-edge-policies/enforcelocalanchorconstraintsenabled)
   them, also in a root. The system's own check on macOS 15 (`SecTrust`), which Safari goes by, honors
   them as well, in a root too. It also took `127.0.0.1` from a CA that is limited by names alone.
4. **The intermediate's key** is worth what it can do: pretend to be a page of
   `hidecore.localhost`, to this computer only. Still, a container that was given the home
   folder must not read it, so it is not a plain file where the system has something
   better: the login keychain on macOS, for `hidecored` only; the user's data protection
   (DPAPI) on Windows; on Linux a file that only the user reads, in `~/.hidecore`, which
   machines cannot see. It is never in the VM, a log, a backup of ours or an export. Each
   computer makes its own.
5. **Certificates** are made for one name when it is first asked for, in memory, with a
   new key, for 90 days. Not a wildcard, for the reasons in ADR 0021. A name that leads
   nowhere gets one too, or its page that says so could not show; a name that is not
   ours ends the handshake. Apple allows
   [825 days](https://support.apple.com/en-us/103769) at most, and its limit of 398 is
   [not for a CA the user added](https://support.apple.com/en-us/102028).
   The root and the intermediate hold for ten years. After that, or when the
   key is lost, the user is asked again: nothing renews what is trusted in silence.

### Trusting it, and taking it back

6. **For this user, never for the whole computer,** and always with the system's own question
   on the screen. On macOS the app asks, also for `hidecore https on`: a program outside the
   graphical session, as over ssh, is refused without a question. hideCore asks for no administrator's password and keeps none.

   | | Put in | Taken out |
   | --- | --- | --- |
   | macOS | The login keychain, trusted for TLS servers only, in the user's trust settings. macOS asks for the password or Touch ID. | The settings and the certificate, by fingerprint. It asks again. |
   | Windows | The current user's `Root` store, which needs no administrator. | The same store, by fingerprint. |
   | Linux, Chrome and Chromium | The user's [NSS database](https://chromium.googlesource.com/chromium/src/+/main/docs/linux/cert_management.md), with `certutil`. Its place changed with version 146. | The same. |
   | Linux, everything else | The system's store belongs to root and differs by distribution. The command is shown, not run. | The command to undo it, too. |

7. **Firefox** has a store of its own. Since version 120 it also takes what the user added to
   the system's, [on macOS and Windows](https://support.mozilla.org/en-US/kb/automatically-trust-third-party-certificates),
   unless that is turned off. On Linux it has to go into each profile. We do not write
   there: Settings says how to import the file.
8. **Programs with a list of their own** (Node, Python, Java) do not look at the system's.
   `hidecore https path` prints where the root's certificate is, for
   `NODE_EXTRA_CA_CERTS` and the like. The certificate is no secret.
9. **Containers and machines do not trust it.** Names are for the host, and an image does not
   change because of what is on the computer.
10. **`hidecore https off` takes everything back:** the trust, the certificate and the
    key, then looks whether it is really gone and says so. `hidecore delete` and the
    removal of the app do it first, since a CA that is left behind is what must not
    happen. If the user refuses the system's question, it says what is left and
    where, and the key is dropped anyway: a trusted CA that nobody can sign with.

### How it is served

11. The daemon listens on 443 as it does on 80, with the same fallback to a high port
    and the same rule for a container that publishes 443. What asks in the handshake for a
    name that is not ours goes to that container, unread.
12. It ends TLS and passes each request on by its own `Host`, to the same place as the name
    over HTTP. The browser may speak HTTP/2, since what is routed is a request and not a
    connection: that it uses one connection for several names does no harm. The server
    behind gets HTTP/1.1, and WebSockets go through. A connection to a server is closed two
    seconds after its last answer, whatever the browser keeps open: an open one would keep
    the VM from going to sleep.
13. **The app behind is told that it was HTTPS,** in `X-Forwarded-Proto`, `-Host`, `-Port`
    and `-For`, or one that insists on HTTPS sends the browser in circles. Such headers from
    the client are taken out.
14. HTTP stays, and is not redirected. An app's own `Strict-Transport-Security`, sent over
    HTTPS, makes a browser refuse HTTP for that name from then on, also once this is
    off. The proxy drops that header, and `Alt-Svc`, which would lead to a port that is not
    there.

### The user's own certificate

15. Two paths in `config.toml` turn it on, and nothing has to be trusted for hideCore:

    ```toml
    [domains.https]
    certificate = "~/certs/hidecore.pem"
    key = "~/certs/hidecore-key.pem"
    ```

    The certificate is for the names the user wants: `*.hidecore.localhost` covers
    projects and containers, not `api.shop.hidecore.localhost`. The daemon reads it when it
    starts. If something is wrong with it, Settings and `hidecore status` say what, and the
    names over HTTP are not affected. The app shows both addresses.

## Alternatives considered

- **Nothing.** It costs nothing and is right for most projects. It leaves Safari until its
  fix is out, sign-in providers, and HTTP/2.
- **A CA without limits, as local tools commonly make.** Its key is
  [complete power](https://github.com/FiloSottile/mkcert) over the user's secure
  connections, in a file.
- **A certificate that nobody trusts:** a warning on each name, and calls from one name to
  another fail with none.
- **A public domain that leads to `127.0.0.1`,** with a real certificate: its key would
  have to be in every copy of hideCore. A key that is public gets its certificate
  revoked.
- **One key for all users, or one CA made by us:** the same, and worse.

## Checked, and open

- The proxy, in QEMU with a certificate of a CA of ours for the test: Chromium 159 opens a
  container's page over HTTP/2 with a `__Host-` cookie, and a WebSocket; HTTP still works
  after an app sent `Strict-Transport-Security`; `curl` gets 30 MB in about the time it takes
  over HTTP.
- The same on the Intel Mac, with Chrome: a `__Host-` cookie, a WebSocket, and Vite's hot
  reload, which changes the page without loading it again. 100 MB take 1.77 s, and 1.69 s over
  HTTP. A container that publishes 443 keeps it beside the names.
- Checked on Linux: the table above, and that without the exclusion of addresses they are
  accepted. The versions are OpenSSL 3.0, `curl` 8.5, Node 22.24, Go 1.27, Java 21 and
  Chromium 159, the last with the CA in its user database.
- Checked on macOS 15.8, with `SecTrust` and the root given to it for that one check, so
  that nothing was trusted: `hidecore.localhost` and what is below it yes; `app.localhost`,
  `example.com` and `127.0.0.1` no.
- A throwaway root with these limits, trusted by the user on macOS 15.8 for TLS servers only,
  in the login keychain, then taken out again:

  | | Before | Trusted | Taken out |
  | --- | --- | --- | --- |
  | `shop.hidecore.localhost` in WebKit, Chrome and the system's `curl` | refused | opens, no warning | refused |
  | `app.localhost` and `127.0.0.1`, signed by the same CA | refused | refused | refused |

  In WebKit the page came over HTTP/2, kept a `__Host-` cookie and used a WebSocket. It was
  WebKit in a program of ours, through a proxy, because the resolver of macOS 15 does not know
  names below `localhost`: Safari there opens none of them, with HTTPS or without.
- Who can have macOS ask: a program of the graphical session. From another one
  `security add-trusted-cert` fails at once with "no user interaction was possible".
  Nothing stays behind after the removal, neither in the trust settings nor in the keychain.
- Open, on macOS: whether the keychain keeps the key for `hidecored` alone through an update.
  It goes by the signature, so it takes two releases signed with the same Developer ID.
- Open, on Windows: that the system asks before it adds a root for the user. What was found
  says only that no administrator is needed.
- Open: Firefox with these limits, on any system.
