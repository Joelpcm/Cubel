---
title: FAQ
description: Frequently asked questions.
---

### How do I update Cubel?

Run [the installer](/getting-started/install/#update) again.

### Something is already on port 8080. How do I change it?

`sudo bash install.sh --port 9000`, or `CUBEL_SERVER_PORT` in [the settings](/configuration/).

### Why does the browser say that the connection is not private?

It is encrypted, but with a certificate that Cubel made and the browser does not know. Go on to the page, or [remove the warning](/configuration/#the-warning-of-the-browser).

### How do my friends join from outside?

Forward the port of the server in your router to the machine of Cubel. The **Network** page shows the addresses and, in **Router**, which ports answer from your public address. *Not checked* means that your router does not allow that test, or that the server is off. If you cannot open ports, add the **playit.gg** module to the server.

For several servers with one port, see [One Address for All Servers](/guides/proxy/).

### Why does my server use less memory than I gave it?

The memory of a server is for all of its container. Java needs some for itself besides that of the game, so Cubel gives the game a bit less and leaves the rest. Otherwise the system would close it when full.

### How do I open the port of Simple Voice Chat, Dynmap or another mod?

In **Settings** of the server, add an additional port. For a map in 3D, the **BlueMap** module does it all by itself.

### Will Cubel update my servers by itself?

No. It tells you when there is a new version of the modpack, and [you choose when](/guides/modpacks/).

### How do I get a CurseForge key?

It is free in [console.curseforge.com](https://console.curseforge.com/#/api-keys). Write it in **Settings → Server defaults**. A new one may take a day to work. Modrinth needs none.

### A mod could not be downloaded from CurseForge

Its author does not let other programs download it. Cubel says which one and where it is: download it with your browser and upload it in **Mods**.

### Can I use Spigot, Velocity or a hybrid of mods and plugins?

Paper runs what is made for Spigot. For anything else, choose **Custom** and upload its jar.

### Can it run on Windows or macOS?

No, only on Linux. A virtual machine with Debian 13 works.
