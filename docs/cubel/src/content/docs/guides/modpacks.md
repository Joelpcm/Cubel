---
title: Modpacks
description: Install a modpack, change its version and go back.
---

Search in **Modpacks** those of [Modrinth](https://modrinth.com/modpacks) and [CurseForge](https://www.curseforge.com/minecraft/search?class=modpacks), or upload yours as `.mrpack` or `.zip`. CurseForge needs [a key](/faq/#how-do-i-get-a-curseforge-key), which is free.

A server **stays in its version** until you change it. Everybody who joins needs the same one, so a server that updated by itself would leave players out.

## Change the version

In **Settings** of the server, choose another version of the modpack and restart the server. When it starts, Cubel:

1. Makes a backup of the whole server.
2. Replaces the files of the old version. The mods that you added, the worlds and `server.properties` are not touched.
3. Puts back what you had changed in the settings of the mods.

If it does not work, restore that backup. Do it instead of choosing the older version: worlds may not open in an older version of the mods.

## Your changes in the settings of the mods

A new version brings its own settings and would replace yours. What you change in the **Files** tab is remembered value by value and written again. The list is in **Properties → Settings of the mods**, where you can add others by hand.

It understands `.toml`, `.json`, `.json5`, `.yml`, `.properties`, `.cfg` and `.snbt`.

## When it does not start

- **The doctor.** Many modpacks forget to say that a mod is needed in the server, or bring one that only works for players. Cubel reads the error, adds or turns off what is needed and tries again. It says what it did, and it can be undone. It never turns off a mod that may already have things in your world: then it only gives advice.
- **Memory.** Big modpacks need 6 to 10 GB. If the server closes without an error, give it more.
- **Anything else** is in the **Console**, usually in the last lines with `ERROR`.
