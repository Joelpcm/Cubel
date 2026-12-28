---
title: Proxmox
description: Run Cubel in a container of Proxmox.
---

Cubel works in a normal, unprivileged container (LXC).

1. Create a container with the **Debian 13** template. In **Options → Features**, turn on **Nesting**.
2. In **Resources → Add → Device Passthrough**, add `/dev/net/tun`. The network of the servers needs it.
3. Start it, open its console and [install Cubel](/getting-started/install/).

The installer knows that these containers have fewer user identifiers than a normal machine, and prepares Podman for it.

## How much to give it

- **Processor**: Minecraft mostly uses one core for each server, so fast cores matter more than many. 4 is a good start.
- **Memory**: what your servers have in **Memory**, plus 1 GB.
- **Disk**: 20 GB to begin with. Worlds and backups grow, and it can be made bigger later.

To keep the data in another disk, add a mount point to the container and install with `--data /that/folder/cubel`.
