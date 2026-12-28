# Rewriting the backend in Rust

Status: all the phases are done, on `feat/rust-backend`. The Go backend was removed
from the repository, and version 0.0.4 is the last one with it.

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
- The first account needs a setup code that the panel writes in its log. Without
  it, whoever found a new panel first would own it. It is asked again after using
  the recovery key.
- No images of our own: servers run in the official `eclipse-temurin` ones. The
  version of Java comes from Mojang, and only a known one can be chosen.
- The console is a pipe inside the container, not its input: attaching to the
  input and leaving closes it, which would end the server when the panel restarts.
  RCON is only for the answers of commands, and only listens inside the machine.
- Each server has its own network (pasta), so it sees the real address of players
  and cannot reach other containers.
- Options of Docker that open doors to the machine (`privileged`, devices,
  capabilities, network mode...) are gone. Additional folders are only for
  administrators. The user and group of the server, JMX and installers from any
  address are gone too.
- Changing settings does not restart a running server, which would throw players
  out: it is marked as needing a restart.
- What is installed is written in the database, not in the folder of the server,
  where a plugin could change it.
- The owner accepts the licence of Minecraft. DiscoPanel accepted it for them.
- Loaders without a trustworthy source of files (Spigot and CraftBukkit builds of
  others) or abandoned (Magma, CatServer...) are shown as not installable. `Custom`
  runs any jar that the owner uploads.
- Downloads and uploads are plain requests, not calls of the API: they carry files
  of any size, and an upload that is cut goes on from where it was.
- Installing a mod or two versions of the same one turns the old one off instead of
  deleting it.
- Modpacks have no index: each search asks Modrinth or CurseForge. The key of
  CurseForge belongs to the panel, and no server shows it. When the author of a mod
  does not let other programs download it, the panel says which one and where from.
- A pack remembers the sum of each file that it left. In an update, what the owner
  changed or deleted stays, unless the pack itself changed that file; then the
  values that the owner changed are written again in the new one. Their world and
  `server.properties` are never replaced.
- Files of a `.mrpack` only come from the hosts that its format allows.
- Mods only for players are left out by what the pack, the jar and Modrinth say.
- An imported server keeps its `server.properties`. One that ran a loader which Cubel
  does not install goes on with its own jar.
- Backups have their own service instead of the one of DiscoPanel, which only knew
  worlds. While the game runs it is told to save and stop writing, and to write again
  however the copy ends. A copy of the whole server also remembers its loader, pack
  and settings. The panel copies the whole server before changing its modpack, and
  what there is before restoring; it keeps three of each. Deleting a server deletes
  its backups.
- Events come from the console, so they need no plugin. Deaths and advancements are
  only believed of players who are inside.
- Who writes a task needs the permission to do by hand what it does. Scripts run in a
  container of their own that only sees the folder of the server.
- Webhooks keep the names that their templates already used. What a player writes
  cannot break the JSON, and the answer is not shown, only its code.
- A task whose time passed more than ten minutes ago, with the panel off, waits for
  the next time.
- Operators and white list are given to the game as commands, so that it finds out
  the identifier of each player by itself.
- The proxy tells servers apart by the name that the player wrote. A server that it
  serves only opens its port inside the machine, so nobody goes around it. Each one
  keeps its own port, so turning the proxy off needs no conversion.
- Turning it on moves the server that had its port to another one and sends to it
  whoever uses an unknown address: those who joined before still can.
- Instead of a lobby (a small world that would have to be written again for each
  version of the game), who joins a sleeping server waits in the screen of joining.
  From 1.13 there is no hurry; before, 22 seconds.
- With a white list, only those in it wake a server. The names are not proved then,
  but this keeps out the robots that try addresses.
- Only web pages and games go by name. UDP and other TCP ports are opened directly,
  as the proxy could not tell two of them apart anyway.
- HTTPS stays for the proxy that people already have in front (Caddy, Nginx Proxy
  Manager...): DiscoPanel does not issue certificates either.
- What the first server says of forwarded players is removed, as it would let
  anybody say who they are. Cubel prepares Paper to receive the real address.
- A frozen server forgets the watchdogs of the game and of Paper, which would end it
  when waking.
- The public address is asked to checkip.amazonaws.com, only when somebody opens the
  map of the network, once an hour at most.
- The Java agent (`agent/`, a small jar that `build.sh` makes) only measures: it
  opens no port and changes nothing of the game. TPS comes from the times of the last
  100 ticks. Folia has no such list, so there it is not known.
- Pings of players come from `ss`, so the machine needs `iproute2`.
- Metrics are kept each few seconds for an hour, then averaged for a week and a year.
- The advice of health comes from fixed rules. One that was dismissed returns if what
  it says changes.
- Command completion comes from the help of the game itself.
- Faces of players come from Mojang and GeyserMC, through the panel. Statistics need
  1.13 or newer; for who is outside, they are the last that the game saved.
- Folia has no command to save, so its backups warn that the world was in use.
- Modules run the programs of their authors (Geyser, BlueMap, playit), checked by
  their sums, in the same official Java images. DiscoPanel's images are not used.
- A module does not share the network of its server: it sees one port of the machine
  that always leads to that server, through the proxy, and wakes it if it sleeps.
- Modules get no token of the panel. Folders of the machine are only for
  administrators; those of a server need permission over its files, and commands
  need permission to command. Passwords are never shown again.
- Cubel writes the key that Geyser and Floodgate share, and installs Floodgate and
  ViaVersion in the server. It turns off `enforceSecureProfile`, which Bedrock players
  cannot meet, unless the owner chose it.
- The Doctor acts when a server with mods fails before being ready. It reads what the
  loader says, installs from Modrinth what is missing (what the author of the mod
  declares, or a mod with more than 100,000 downloads; and only if the file is really
  the mod that was asked for), and turns off, never deletes, what fails.
- It does not turn off a mod that may have things in the world, because the game would
  remove them: only those put after the last time that the server worked, those only
  for players, or any if there is no world yet. In the rest it only gives advice.
- If its repair does not help, it leaves everything as it was. The owner can undo it,
  and then it does not do the same again.
- A server that ends without an error before being ready has failed: Fabric, Forge and
  NeoForge do so when a mod breaks.
- The Discord bot, the metrics for Prometheus and the public status are part of the
  panel, not modules: they need no container, nor a token of the panel.
- The bot only obeys in the Discord that the owner chose, and its commands that change
  something begin only for its administrators. Who sets it up needs to be allowed to do
  in all the servers what the bot can do. What players write is shown without links or
  mentions. Channels are chosen in the web, instead of with commands.
- `/metrics` needs an API token and only shows the servers that it can read. The public
  status of a server is off until somebody turns it on, and has no list of servers.
- There is no Steam bridge: it needs a Steam account in the panel, a closed program of
  Valve in the machine and another one in the computer of each player.
- The web is the one of DiscoPanel v3 with our name, colours and tabs, and goes inside
  the program already compressed. What only served its own services (index, support,
  telemetry) was taken out.
- Support bundles are only saved in the computer of who asks for them, without
  passwords. The definition of the API is served as OpenAPI in JSON.
- A backup is only restored with the server stopped, instead of stopping it.
- What the old Cubel had comes with an order, `cubel import`, instead of by itself when
  updating: the old one ran in Docker as root and its files belong to others. Modules,
  invitations and settings of Docker are not brought, and it says so.
- Old passwords are written again with argon2 the first time that each one signs in.
- It is installed as a service of the user `cubel`, who cannot sign in. The program
  belongs to root, so nobody who took over the panel could change it.
- If a new version does not start, the installer goes back to the one before, with the
  accounts and settings as they were.
- Releases are only made by hand in GitHub, with the version of `Cargo.toml`. There are
  no more Docker images, nor programs for Windows and macOS.
- Advisories that do not apply to Cubel: `rsa` (RUSTSEC-2023-0071) is about using private
  keys, and Cubel only checks signatures; those of SvelteKit are of its server, and the web
  has none; the rest are of tools that only build it.

## Checked for real

`cargo test --test podman -- --ignored --nocapture` installs, starts, commands and
stops real servers. On 2026-12-28 these passed: Vanilla 1.21.11 and 1.8.9; Paper,
Folia, Purpur and Fabric 1.21.11; Quilt, NeoForge and Forge 1.21.1; NeoForge and
Forge 1.20.1; Forge 1.12.2; and the modpack Cobblemon for Fabric. Backups with the game running and scripts
passed on Paper 1.21.11 and Vanilla 1.8.9. The proxy started, froze and woke a Paper
1.21.11, which saw the real address of the player. The agent, health and completion
passed on all of those loaders. Geyser with Floodgate, BlueMap and playit started next
to a Paper 1.21.11, and playit only had a wrong key. Players joined a Paper 26.4.1 from
Java and from Bedrock. The Doctor repaired Fabric 1.21.11, Quilt and NeoForge 1.21.1 and Forge 1.20.1.
The bot has only talked with a fake Discord. CurseForge is only tested against a fake one, because a key is needed.

A real Cubel 0.0.4, with its data made by the release, was brought with its two accounts,
servers, tasks and backups: the old passwords, tokens, worlds and backups work. The
installer was tried in Debian 13 inside of a container of Proxmox: new, bringing the old
data, updating, updating to a broken program (it went back), and removing.

Not tried: OIDC with a real provider, CurseForge with a key, playit
with a key, the bot in a real Discord, Fedora, Ubuntu, ARM64 and the jobs of GitHub.

## Pending

- A task on the event of deleting a server may not run: the server is gone first.
- Lists of versions of each loader, to choose instead of typing.
- Hybrids with a published source: Arclight, Mohist, Youer, Banner, Ketting.
