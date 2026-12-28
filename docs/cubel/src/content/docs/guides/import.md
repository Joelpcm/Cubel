---
title: Moving a Server to Cubel
description: Create a server from the files of an existing one
---

Compress the folder of your server as `.zip` or `.tar.gz`, with the server stopped. In Cubel, press **Create server**, choose **A server I have** and select the file.

Cubel finds out the Minecraft version, the mod loader and its version, the world, the mods and the plugins. Check that they are right before creating the server: Cubel warns you about anything it could not find out.

## What is kept

- The world, whatever its name, with its players, operators, bans and whitelist
- Mods, plugins and their settings
- The settings in `server.properties`, except the port and the RCON password, which Cubel manages

The program of the server is installed again by Cubel, with the same version. If it used one that Cubel does not install, such as a hybrid, it goes on with its own jar.

## Moving between two Cubels

To move from Cubel 0.0.x with everything, see [Updating from 0.0.x](/getting-started/from-0-0/). For only one server:

Make a backup of the whole server in the **Backups** tab, download it and use it as an existing server in the other Cubel. It also keeps the modpack and its version.
