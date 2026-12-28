---
title: Installing
description: Install Cubel in a Linux machine, update it and remove it.
---

## What it needs

- Linux with systemd, on x86-64 or ARM64
- [Podman](https://podman.io/) 5 or newer: Debian 13, Ubuntu 25.04, Fedora 40 or later. The installer adds it if it is missing
- Memory for your servers: 2 to 4 GB for a small one, 6 GB or more for a big modpack

Docker is not used, and can stay in the same machine.

## Install

```bash
curl -fsSLO https://github.com/Joelpcm/Cubel/releases/latest/download/install.sh
sudo bash install.sh
```

At the end it writes the address of the panel and a **setup code**. Open the address, write the code and create your account. The browser [warns the first time](/configuration/#the-warning-of-the-browser), as the panel makes its own certificate: go on to the page. The code keeps others from doing it before you.

`bash install.sh --help` shows the options, such as `--port 9000` or `--data /mnt/games/cubel`.

## What it leaves in the machine

| Where | What |
|---|---|
| `/usr/local/bin/cubel` | The program |
| `/etc/cubel/cubel.env` | Its [settings](/configuration/) |
| `/var/lib/cubel/data` | Servers, worlds, backups and accounts |
| `/etc/systemd/user/cubel.service` | The service |

It also creates the user `cubel`. The panel and the servers run as that user, without root: Podman gives each server a container of its own that sees nothing else in the machine. A mod with bad intentions can harm its server, not your machine.

## Everyday things

```bash
# What Cubel says
sudo journalctl _SYSTEMD_USER_UNIT=cubel.service -f

# After changing /etc/cubel/cubel.env
sudo bash install.sh --restart
```

## Update

Run the installer again. It keeps a copy of the accounts and settings, and if the new version does not start it goes back to the one there was.

Servers close and save their worlds while Cubel updates. Those with **Auto start** open again by themselves, and those with **Keep it on without Cubel** do not even notice. Both are in the **Settings** of each server.

## Remove

```bash
sudo bash install.sh --uninstall
```

Your servers and backups stay, and it says how to delete them too.
