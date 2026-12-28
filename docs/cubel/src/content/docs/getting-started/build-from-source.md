---
title: Building from Source
description: Build Cubel from its source code.
---

You need [Rust](https://rustup.rs/), [Node.js](https://nodejs.org/) 22 or newer, `make`, a C compiler and [buf](https://buf.build/docs/cli/installation/).

```bash
git clone https://github.com/Joelpcm/Cubel.git
cd Cubel
make
sudo ./install.sh --binary target/release/cubel
```

The program carries the web inside, so it is only one file. It can also be tried without installing it, as a normal user with Podman:

```bash
systemctl --user enable --now podman.socket
target/release/cubel      # http://localhost:8080, with its data in ./data
```

## While changing it

- `cargo run` starts the panel, and `make dev` a web that is made again at each change.
- `make check` does what the checks of GitHub do.
- `make test` installs and starts real servers.
- The API is defined in `crates/proto/proto`. Each method says which permission it needs, and Cubel does not compile if one does not.
