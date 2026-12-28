---
title: Configuration
description: The settings of Cubel that are not in its web.
---

Almost everything is changed in the web, in **Settings**. What has to be known before it starts is in `/etc/cubel/cubel.env`, with one `NAME=value` in each line. After changing it, run `sudo bash install.sh --restart`.

## The panel

| Variable | Usual value | What it is |
|---|---|---|
| `CUBEL_SERVER_HOST` | `0.0.0.0` | The address where it listens. `127.0.0.1` for only this machine, such as behind a proxy |
| `CUBEL_SERVER_PORT` | `8080` | The port of the web |
| `CUBEL_SERVER_HTTPS` | `true` | Encrypt the connection with the browser. See [HTTPS](#with-https) |
| `CUBEL_SERVER_TRUST_PROXY` | `false` | Believe the address of the visitor that a reverse proxy writes. Only if the panel cannot be reached without going through it |
| `CUBEL_STORAGE_DATA_DIR` | `data` | The folder for everything |
| `RUST_LOG` | `info` | `debug` to write more in the log |

## Signing in

What an administrator changes in **Settings → Auth** goes before these.

| Variable | Usual value | What it is |
|---|---|---|
| `CUBEL_AUTH_LOCAL_ENABLED` | `true` | Accounts with a password |
| `CUBEL_AUTH_LOCAL_ALLOW_REGISTRATION` | `false` | Let anybody create an account |
| `CUBEL_AUTH_ANONYMOUS_ACCESS` | `false` | Let in without an account, with the permissions of the role `anonymous` |
| `CUBEL_AUTH_SESSION_TIMEOUT` | `86400` | Seconds until having to sign in again |

## Signing in with another service (OIDC)

There are guides for [Keycloak](/guides/oidc/keycloak/), [Authelia](/guides/oidc/authelia/), [Google](/guides/oidc/google/) and [Discord](/guides/oidc/discord/).

| Variable | Usual value | What it is |
|---|---|---|
| `CUBEL_AUTH_OIDC_ENABLED` | `false` | Turn it on |
| `CUBEL_AUTH_OIDC_ISSUER_URI` | | The address of the service |
| `CUBEL_AUTH_OIDC_CLIENT_ID` | | What the service calls Cubel |
| `CUBEL_AUTH_OIDC_CLIENT_SECRET` | | The password of Cubel in the service |
| `CUBEL_AUTH_OIDC_REDIRECT_URL` | | `https://panel.example.com/api/v1/auth/oidc/callback`, with your address |
| `CUBEL_AUTH_OIDC_SCOPES` | `profile,email` | What is asked of the service |
| `CUBEL_AUTH_OIDC_ROLE_CLAIM` | `groups` | Where the groups of the person come |
| `CUBEL_AUTH_OIDC_ROLE_MAPPING` | `{}` | The role of each group: `{"games":"admin"}` |
| `CUBEL_AUTH_OIDC_REJECT_UNMAPPED` | `false` | Only let in who has some role |
| `CUBEL_AUTH_OIDC_REQUIRED_CLAIM` | | Only let in who has in this claim... |
| `CUBEL_AUTH_OIDC_REQUIRED_VALUES` | | ...one of these values, separated by commas |
| `CUBEL_AUTH_OIDC_EXTRA_CLAIMS_URL` | | Another place with data of the person |
| `CUBEL_AUTH_OIDC_EXTRA_CLAIMS_KEY` | | Which part of its answer: `roles`, `#.id`... |
| `CUBEL_AUTH_OIDC_EXTRA_CLAIMS_NAME` | `extra` | The claim where it is kept |
| `CUBEL_AUTH_OIDC_SKIP_TLS_VERIFY` | `false` | Do not check the certificate of the service. Only to try things |

## With HTTPS

The panel is always seen through HTTPS, also at home: passwords and what you do in it go encrypted. Who writes `http://` is sent to `https://`, in the same port.

### The warning of the browser

Cubel makes its own certificate, which browsers do not know. Each one warns the first time: choose **Advanced** and go on. To remove the warning, **Settings → HTTPS** has a file to install in your devices and the steps for each one. That file is only good for home addresses, such as `192.168.1.5` or `panel.lan`: it cannot be used to pretend to be another page.

### With a certificate of your domain

Leave it in the `tls` folder of the data, `/var/lib/cubel/data/tls`, with these names and so that the user `cubel` can read them:

- `own.crt`: the certificate and those that go with it (`fullchain.pem` of Let's Encrypt)
- `own.key`: its key (`privkey.pem`)

Cubel notices within a minute, and again when they change, so whatever renews them only has to copy them there.

### Behind a reverse proxy

Caddy, Nginx Proxy Manager and others get the certificate by themselves. They have to let WebSocket through. With Caddy:

```
panel.example.com {
	reverse_proxy 127.0.0.1:8080
}
```

Then tell Cubel with `sudo bash install.sh --restart --behind-proxy`, which writes `CUBEL_SERVER_TRUST_PROXY=true` in `cubel.env` (`--no-proxy` takes it back). If the proxy is in this same machine, set `CUBEL_SERVER_HOST=127.0.0.1` there too, so that nobody reaches the panel without going through it. Cubel leaves HTTPS to the proxy when the request says that it came through one, with `X-Forwarded-For` or `X-Forwarded-Proto`.

### Without HTTPS

`sudo bash install.sh --restart --no-https` turns it off, and `--https` on again. It is `CUBEL_SERVER_HTTPS` in `cubel.env`. Do it only if something else already protects the connection, such as a VPN. From the same machine, `http://localhost:8080` always works, for scripts and tunnels.

## Minecraft servers

Their settings are in the web: memory, version, loader and Java in **Settings**, and those of the game in **Properties**. The usual values for new servers are in **Settings → Server defaults**.
