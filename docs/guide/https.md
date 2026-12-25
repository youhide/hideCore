# Local HTTPS

The [names](ports.md#names) work over plain HTTP, and most projects need no more: browsers treat them as
secure, so service workers, the camera and the clipboard work.

HTTPS is for what still wants it: cookies marked `Secure` in Safari, a sign-in provider that takes no
other address, HTTP/2, or an app that sends every request to `https://`.

hideCore serves it with **a certificate you bring**. It makes none by itself.

## Make a certificate

It has to be one your browser trusts. [mkcert](https://github.com/FiloSottile/mkcert) makes one:

```bash
mkcert -install
```

```bash
mkcert -cert-file ~/hidecore.pem -key-file ~/hidecore-key.pem "hidecore.localhost" "*.hidecore.localhost"
```

`mkcert -install` makes your computer trust an authority whose key is in a file of yours. Who gets that
file can pretend to be any site to you: never share it, and take the trust back with `mkcert -uninstall`
once you do not need it.

`*.hidecore.localhost` covers projects and containers, such as `shop.hidecore.localhost`. For services
add a name for each project: `"*.shop.hidecore.localhost"`. For Kubernetes' services add one for each
namespace: `"*.default.k8s.hidecore.localhost"`.

## Tell hideCore

Open the configuration file with `hidecore config`, or from Settings, **Configuration file**:

```toml
[domains.https]
certificate = "~/hidecore.pem"
key = "~/hidecore-key.pem"
```

Then start hideCore again, which stops what runs in it:

```bash
hidecore restart
```

`https://shop.hidecore.localhost` answers now. HTTP goes on working beside it.

The port is 443, or 7443 if that cannot be had, as is usual on Linux. The app shows each address with the
right one.

## If it does not work

Settings, **Network**, and `hidecore status` say what is wrong with the certificate. The names over HTTP
are not affected.

A new certificate is read when hideCore starts.

## What your app sees

The request arrives over HTTP, with `X-Forwarded-Proto: https`. If your framework sends the browser in
circles, tell it to trust that header.
