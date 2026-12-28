---
title: Bedrock players
description: Let players on phones, Windows and consoles join your Java server.
---

The **Geyser** module translates between Bedrock and Java, and **Floodgate** lets Bedrock players in with their own Xbox account, without buying Java Edition. Cubel sets up both.

## Add it

1. Open your server, go to **Modules** and add **Bedrock (Geyser)**.
2. Restart the Minecraft server once, so that it loads Floodgate. Geyser waits for it and starts by itself.
3. Bedrock players connect to the address of your machine and port **19132**.

Bedrock names start with a dot (`.Steve`), so they never clash with a Java player.

## Which servers work

| Server | Minecraft version |
|---|---|
| Paper, Purpur, Folia | Any that Floodgate and ViaVersion support. Cubel installs both |
| Fabric, Quilt, NeoForge | Only the version that Geyser plays. Cubel tells you if yours is different |
| Forge, vanilla | Not supported |

Mods that add blocks or items do not work for Bedrock players in general.

## Play from outside your network

Forward the Bedrock port on your router for **both TCP and UDP**, to the same port number. Current Bedrock versions need both.

If people cannot join, write in **Other addresses** of the module those that they use, for example `192.168.1.10,play.example.com`.

## Whitelist

Recent Minecraft versions have the whitelist turned on. Add Bedrock players with `fwhitelist add Name` in the console (without the dot), not with the usual command.

## What changes on your server

- Floodgate, and the translators in the table, are added to `plugins` or `mods`.
- `enforce-secure-profile` is set to `false`, because Bedrock players cannot sign their chat messages. If you set that option yourself in Cubel, your choice is kept.
- `online-mode` stays on: Java players are checked as always.

Keep `plugins/floodgate/key.pem` secret. Whoever has it can join with any Bedrock name.

## A player cannot join

1. Try a public server, such as The Hive. If the player cannot join that one either, the problem is the account or the device, not your server. Sign out and in again in Minecraft, check in the [Xbox privacy settings](https://account.xbox.com/settings) that the account may join multiplayer games, or try another account.
2. If public servers work and yours does not, read the logs of the module.
3. In the module, change **Way to connect** to RakNet, which older versions of Bedrock use.
