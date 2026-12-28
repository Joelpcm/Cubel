# Rewriting the backend in Rust

Status: phase 1 done, phase 2 done except OIDC, on `feat/rust-backend`. The Go backend stays in the
repository, and keeps being the one that is released, until the Rust one does
everything it does.

## Goals

- One Rust binary instead of the Go one, with the web embedded.
- Podman without root instead of Docker. The panel refuses an engine with root.
- An engine of our own: our runtime images and an installer in the panel, instead
  of `itzg/minecraft-server`.
- The features of DiscoPanel v3 that Cubel lacks, without losing those that only
  Cubel has: players, importing a whole server, backups of the whole server,
  settings kept when a modpack changes, and Bedrock with Floodgate.

## What can be reused

- DiscoPanel is MIT: its panel, web and protocol can be ported with credit in
  `LICENSE-DISCOPANEL`.
- Its runtime, JVM agent, Doctor, Discord bot, Playit and Steam modules are only
  published as images, without source or an open license. Ours are written from
  scratch, from what they are documented to do. No decompiling.
- Its index and support servers are theirs. Cubel must not use them.
- Arkel (ours) already has in Rust: rootless Podman, sessions, two factors,
  encrypted secrets, scheduled tasks, backups and updates.

## Security rules

- Files of a server are only opened through `rooted`, which the kernel confines.
- Addresses written by users are only requested through `net`.
- Every method of the API needs a session and a permission unless it is in a short
  list of public ones. A method without a rule is refused, and a test checks it.
- Containers: no new privileges, all capabilities dropped, read-only root, limits
  of memory and processes. Options that reach the host need the settings permission.
- `unsafe` is forbidden.

## Phases

Each one ends with its tests passing and its commits on the branch.

| # | Phase | Contents |
| --- | --- | --- |
| 1 | Foundation | API generated from `proto/`, confined files, guarded requests, Podman check, first service |
| 2 | Accounts | Configuration, database, users, sessions, roles, invitations, API tokens, OIDC |
| 3 | Runtime | Images for each Java version, console, clean stop; create, start, stop and logs over WebSocket |
| 4 | Installer | Vanilla, Paper, Purpur, Folia, Fabric, Quilt, Forge, NeoForge; then hybrids and the rest |
| 5 | Files | File manager, uploads, downloads, mods, kept settings |
| 6 | Modpacks | Modrinth, CurseForge with the user's key, `.mrpack` and `.zip`, versions, repairs, imports |
| 7 | Backups and tasks | World and whole server, schedules, webhooks, events |
| 8 | Proxy | Hostnames, listeners, UDP, PROXY protocol, HTTPS, wake on connect, lobby |
| 9 | Agent | Java agent: TPS, tick time, memory, events, command completion; history and health |
| 10 | Modules | Bedrock, status, exporter, map; then Doctor, Discord bot, Playit, Steam |
| 11 | Web | New design, network map, charts, search, installable app |
| 12 | Move over | Import data from 0.0.x, installer, documentation, CI, removal of the Go code |

Phase 12 is the first point where the Rust version can be released.

## Decisions (2026-12-28)

1. Web and protocol: start from the ones of DiscoPanel v3 (MIT, credited), with
   the name and colors of Cubel. What only Cubel has gets its own tabs, designed
   like the rest: Players (health, position, ping and actions), Backups (world or
   whole server), importing a whole server, and settings kept when a modpack
   changes. Its messages and services are added to that protocol.
2. Connection: no index, no heartbeat and no server of ours. The panel asks
   Modrinth, Mojang and the others directly. CurseForge needs the user's key.
3. Platforms: only Linux (amd64 and arm64), because of rootless Podman.

## Rulings while building

- The protocol of DiscoPanel v3 lives in `crates/proto/proto`, so that the one of
  the Go backend in `proto/` stays as it is until phase 12. Fields with secrets,
  the messages of its database, its telemetry and the upload of support bundles
  were removed.
- Each method declares its permission in the protocol, and the panel does not
  compile if one does not. `connect.rs` checks it before the service runs.
- Settings only come from environment variables, with the names that Cubel already
  used. `config.yaml` is not read: phase 12 must say so to who updates.
- The database is a new file, `panel.db`. Phase 12 imports the old `cubel.db`,
  whose passwords use bcrypt.
- Unlike DiscoPanel: guessing is limited; nobody gives, takes or changes
  permissions that they lack; an API token cannot create others or change
  the password; sessions are kept hashed; and passwords cannot be turned off while
  they are the only way in, instead of making everybody an administrator.

## Pending

- Phase 2: OIDC (`GetOIDCLoginURL` and its two pages), and allowing passwords to be
  turned off when it works.
- Phase 3: who owns a task or a module (`Accounts::admit` refuses them until then)
  and the servers in the permission matrix.
