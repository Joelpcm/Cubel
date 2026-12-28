---
title: Troubleshooting
description: What to do when something fails.
---

## First

**Settings → Support** checks the machine (disk, memory, ports, Podman, Internet) and says how to fix what it finds.

If it is a server that fails, its **Console** has the reason, usually in the last lines. With mods, the doctor may have already written in **Overview** which one it is.

## The panel does not open

```bash
sudo journalctl _SYSTEMD_USER_UNIT=cubel.service -n 50
```

- **Address already in use**: something else has its port. Change `CUBEL_SERVER_PORT` in `/etc/cubel/cubel.env`.
- **It cannot connect to Podman**: see if it works for its user, with `sudo -u cubel XDG_RUNTIME_DIR=/run/user/$(id -u cubel) podman info`.

## Nobody can sign in

If another administrator can, they can give you a new password in **Settings → Users**. If not, use **Forgot access? Recovery** in the page for signing in, with the key that is in the folder of data. It **removes all the accounts** and lets you create the first one again; servers stay as they are.

```bash
sudo cat /var/lib/cubel/data/recovery.key
```

## Asking for help

Open an [issue](https://github.com/Joelpcm/Cubel/issues) with your version and what the log says. **Settings → Support** makes a file with all that is useful, without passwords. It is saved in your computer and not sent anywhere: look at it before sharing it.
