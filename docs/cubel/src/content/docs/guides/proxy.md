---
title: One Address for All Servers
description: Reach each server by its own name with a single open port.
---

Usually each server has its own port, and players write it after the address: `example.com:25566`. With addresses by name, each server has one, such as `survival.example.com`, and all of them share a port.

## Turn it on

1. You need a domain. In its DNS, make an `A` record for `*.example.com` with the address of your house or machine.
2. Open only port **25565** in your router.
3. In the **Network** page, turn addresses by name on and write your domain.
4. In the **Network** tab of each server, choose its name.

The server that had port 25565 moves to another one, and whoever joins without a name goes to it, so nobody has to change anything.

## Servers that sleep

A server that sleeps while nobody plays wakes when somebody joins. They wait in the screen for joining until it is ready. If the server has a white list, only those in it can wake it.

## Web pages

Pages of modules, such as the map of BlueMap, and the panel itself can also have a name. The panel only answers through HTTPS. The pages of modules answer with and without it: with `https://` the browser warns, unless Cubel has [a certificate of your domain](/configuration/#with-a-certificate-of-your-domain).
