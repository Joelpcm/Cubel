---
title: Contributing
description: How to help with Cubel.
---

Ideas and problems are welcome as [issues](https://github.com/Joelpcm/Cubel/issues). Before a big change, open one to talk about it.

- [Building from Source](/getting-started/build-from-source/) says how to run it. `make check` has to pass.
- Commits follow [Conventional Commits](https://www.conventionalcommits.org/): `feat:`, `fix:`, `docs:`...
- Files of servers are only opened through `src/rooted.rs`, which does not let a link lead out of their folder, and addresses that a user writes are only visited through `src/net.rs`.
- These pages are in `docs/cubel`: `make docs` shows them on `http://localhost:4321`.
