---
title: Server Backups
description: Make backups by hand or on a schedule, and restore them.
---

## Make one

In the **Backups** tab of the server:

- **Back up the world**: only the worlds. Enough to undo a bad day in the game.
- **Back up everything**: the whole server except logs, with the version of Minecraft and of the modpack.

It can be done while people play: Cubel tells the game to save everything and to stop writing until the copy ends. Folia has no order for that, so with it the backup warns that the world was in use.

## Make them by themselves

In the **Tasks** tab, create a task of the type **Backup** and choose what to copy and when.

| Option | What it does |
|---|---|
| **Retention (days)** | Older ones are deleted. `0` keeps them forever |
| **Min backups** | Never leave fewer than these, however old they are |
| **Max backups** | Never keep more than these. `0` for no limit |

Each task only deletes its own backups, never those made by hand nor those of another task.

Cubel also makes one by itself before changing the version of a modpack and before restoring. It keeps the last three of each.

## Restore

Stop the server, and press **Restore** on the backup.

| Backup | What changes |
|---|---|
| **World** | The worlds. Mods and settings stay as they are |
| **Whole server** | The server goes back to how it was, with its mods, settings and version. Logs stay |
| **Some files** | Only those files |

Everything is extracted and checked before touching the server: if the backup is damaged or the disk fills up, nothing changes. While it works it needs room for a second copy.

## Where they are

In `backups`, inside of the folder of data, with a folder for each server. A backup in the same disk is lost with it, so download the important ones, or copy that folder to another machine.

Deleting a server deletes its backups. Download them first if you want them.
