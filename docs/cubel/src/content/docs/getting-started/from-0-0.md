---
title: Updating from 0.0.x
description: Bring the servers, accounts and backups of Cubel 0.0.x.
---

Until 0.0.x, Cubel ran in Docker with access to its socket, which is the same as being root in the machine. Now it runs [without root in Podman](/getting-started/install/), so it is installed as a new program that brings what the old one had. The old data is copied, never changed.

## How to do it

1. Stop the old Cubel **and all of its servers**, for example with `docker compose down` and then `docker stop` for each server that is still on.
2. Look at which folders it used: that of data, with a `cubel.db` inside, and that of backups.
3. Install the new one, telling it where they are:

```bash
curl -fsSLO https://github.com/Joelpcm/Cubel/releases/latest/download/install.sh
sudo bash install.sh --import /home/user/data --import-backups /home/user/backups
```

You need as much free space as those folders take. When you have seen that everything is there, delete the old ones.

## What it brings

- Accounts with their passwords, roles and API tokens
- Servers with their worlds, mods, settings and ports, and which modpack they have
- Tasks and backups
- The proxy, the usual settings for new servers and the CurseForge key

## What changes

- **Modules** (Geyser and others) are not brought: add them again in the **Modules** tab.
- **Container settings** of Docker, such as environment variables or additional networks, are not brought. The installer says which servers had them.
- **Ports below 1024** need root, so those servers get another one.
- **`config.yaml` is not read.** Settings are written in `/etc/cubel/cubel.env`; the variables have [the same names](/configuration/).
- The first time that a server starts, Cubel may ask you to accept the licence of Minecraft (EULA).
- There are no more Docker images, nor versions for Windows or macOS.
