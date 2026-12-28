# Cubel

<div align="center">
  <img src="assets/cubel.svg" alt="Cubel" width="140" height="140" />

  **A self-hosted panel for your Minecraft servers**
</div>

---

Cubel is a web panel to create and manage Minecraft servers in your own machine. It is a single program written in Rust. Each server runs in a container of its own with [Podman](https://podman.io/), and nothing runs as root.

## Install

On Linux with systemd (Debian 13, Ubuntu 25.04, Fedora 40 or newer), x86-64 or ARM64:

```bash
curl -fsSLO https://github.com/Joelpcm/Cubel/releases/latest/download/install.sh
sudo bash install.sh
```

It ends with the address of the panel and the code to create the first account. More in [Installing](docs/cubel/src/content/docs/getting-started/install.md), also for [Proxmox](docs/cubel/src/content/docs/getting-started/proxmox.md).

**Do you have Cubel 0.0.x, the one with Docker?** The installer [brings your servers, accounts and backups](docs/cubel/src/content/docs/getting-started/from-0-0.md).

## What it does

- **Servers of all kinds**: Vanilla, Paper, Folia, Purpur, Fabric, Quilt, Forge, NeoForge and your own jars, from the oldest versions to the newest, each one with the Java that it needs
- **Modpacks and mods** from Modrinth and CurseForge. Change the version of a modpack without losing your settings ([guide](docs/cubel/src/content/docs/guides/modpacks.md))
- **A doctor for mods**: when a server does not start, it finds which mod is missing or fails, and repairs it
- **Backups** by hand, on a schedule or before each dangerous change, restored with one button ([guide](docs/cubel/src/content/docs/guides/backups.md))
- **Players**: faces, health, position and ping of everybody online, with the usual commands one click away ([guide](docs/cubel/src/content/docs/guides/players.md))
- **One address for all**: players reach each server by its name with a single open port, and servers sleep while nobody plays ([guide](docs/cubel/src/content/docs/guides/proxy.md))
- **Bedrock players**, maps in 3D and playit.gg, as modules ([guide](docs/cubel/src/content/docs/guides/bedrock.md))
- **Performance**: TPS, memory and processor, with advice in plain words
- **Bring your server**: create one from the files of an existing one ([guide](docs/cubel/src/content/docs/guides/import.md))
- **Tasks**, webhooks, a Discord bot and an [API](docs/cubel/src/content/docs/api.md) with metrics for Prometheus
- **Accounts with roles**, and signing in with Google, Discord, Keycloak and others

## Privacy and safety

- Cubel sends nothing about you or your servers to anybody. It asks Mojang, Modrinth and the authors of each program directly, only for what you use.
- A server only sees its own folder. A mod with bad intentions cannot reach the machine or the other servers.
- The first account needs a code that only who installs Cubel can see.

## Build it

With Rust, Node.js 22, `make`, a C compiler and [buf](https://buf.build/docs/cli/installation/):

```bash
make
sudo ./install.sh --binary target/release/cubel
```

More in [Building from Source](docs/cubel/src/content/docs/getting-started/build-from-source.md). The documentation is in `docs/cubel`: `make docs` shows it.

## Where it comes from

Cubel began as an independent continuation of [DiscoPanel](https://github.com/discohaus/discopanel) by Nicholas W. Heyer, and keeps its commit history. The program was later written again in Rust; the web comes from that of DiscoPanel v3. It is not affiliated with or supported by the original project: please report the problems of Cubel here, not there.

## Icon

Drawn by `assets/generate_icon.py`, which also exports every size.

## License

Cubel is free for noncommercial use: [PolyForm Noncommercial 1.0.0](LICENSE) with an additional permission for donations. The source is available, but this is not an OSI open source license.

| You can | You cannot |
|---|---|
| Use it, change it and share it for noncommercial purposes | Sell Cubel or a modified version |
| Run a server for your friends or a free public one | Offer paid hosting based on it |
| Accept donations to cover costs, with nothing in return | Sell ranks, kits, cosmetics, VIP or paid access on a server run with it |

This table is only a summary: the [LICENSE](LICENSE) file is what applies. For anything else, open an issue and ask for permission.

The parts that come from DiscoPanel are © 2025 Nicholas W. Heyer and remain under the [MIT License](LICENSE-DISCOPANEL). That includes the web and the definitions of the API, adapted from DiscoPanel v3, and the editor of mod settings (now `src/leaves.rs`), from the one that [soitswxlfee](https://github.com/soitswxlfee) wrote for DiscoPanel.

Cubel is not an official Minecraft product. It is not approved by or associated with Mojang or Microsoft.
