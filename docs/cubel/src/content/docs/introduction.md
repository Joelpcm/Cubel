---
title: Introduction
description: What Cubel is and what it does.
---

Cubel is a panel to have your own Minecraft servers at home or in a rented machine, and manage them from the browser.

- **All kinds of servers**: Vanilla, Paper, Folia, Purpur, Fabric, Quilt, Forge, NeoForge and your own jars, each one with the Java that it needs
- **[Modpacks](/guides/modpacks/)** and mods of Modrinth and CurseForge, and a doctor that repairs servers with mods that do not start
- **[Players](/guides/players/)** with their health, position and ping
- **[Backups](/guides/backups/)** on a schedule, restored with one button
- **[One address for all](/guides/proxy/)**, and servers that sleep while nobody plays
- **[Bedrock players](/guides/bedrock/)**, maps in 3D, a Discord bot, tasks and an API
- **Accounts with roles**, down to what each one can do in each server

## How it works

Cubel is a single program that runs as a normal user. Each server runs in its own container of Podman, also without root, with the official images of Java from Eclipse Temurin.

There is nothing in the middle: Cubel asks Mojang, Modrinth and the authors of each thing directly, and sends no data about you or your servers to anybody.
