# Cubel

<div align="center">
  <img src="assets/cubel.svg" alt="Cubel" width="140" height="140" />

  **A self-hosted panel for your Minecraft servers**
</div>

---

## What is this?

Cubel is a web panel to create and manage Minecraft servers, with a built-in proxy and modpack support. Each server runs in its own Docker container.

It is an independent continuation of [DiscoPanel](https://github.com/discohaus/discopanel) by Nicholas W. Heyer, with its full commit history. It is not affiliated with or supported by the original project: please report Cubel problems here, not there.

## What changes from DiscoPanel

- **Modrinth `.mrpack` uploads**: upload an exported pack and create a server from it.
- **Bedrock players out of the box**: the Geyser module sets up Floodgate by itself and works with current Bedrock versions ([guide](docs/cubel/src/content/docs/guides/bedrock.mdx)).
- **Nothing is sent to a support server**: support bundles hold logs and configuration, so they are only saved to your computer.
- **Reproducible code generation**: the protobuf plugins are pinned, because their latest versions no longer build.

## What it does

- **Docker-powered**: vanilla, modded, different versions, side by side without conflicts
- **Smart proxy**: players connect through custom hostnames with a single open port
- **Modpacks**: install them from Modrinth or CurseForge, change their version from the panel without losing your settings, and go back if it goes wrong ([guide](docs/cubel/src/content/docs/guides/modpacks.mdx))
- **Players**: faces, health, position and ping of everyone online, with the usual commands one click away ([guide](docs/cubel/src/content/docs/guides/players.mdx))
- **Bring your server**: create one from the files of an existing server ([guide](docs/cubel/src/content/docs/guides/import.mdx))
- **Backups**: by hand, on a schedule or before each modpack change, and restored with one button ([guide](docs/cubel/src/content/docs/guides/backups.mdx))
- **Auto-everything**: auto-start, auto-stop, auto-pause, scheduled tasks and backups
- **API**: everything the web does is available through a documented API (see `proto/cubel/v1`)

## Quick Start

```bash

# Non-exhaustive list of requirements for building from source:
# 1. Go (v1.24.5 if that matters)
# 2. NodeJs + npm (for building front end)

# Clone it
git clone https://github.com/Joelpcm/cubel
cd cubel

# Generate the rpc/api code for server/client using buf in docker
docker run --rm -v "$(pwd):/workspace" -w /workspace -u "$(id -u):$(id -g)" bufbuild/buf:latest generate

# Get npm deps and build frontend first
cd web/cubel && npm install && npm run build && cd ../..

# Build backend and embed front end
go build -o cubel cmd/cubel/main.go

# Run it
./cubel

# Open it
# http://localhost:8080
```

> For development, just install `make` (on ubuntu/deb, `sudo apt install make`) and run `make gen` + `make dev` after the above `git clone` and `cd` step. Super easy!

## Docker Run

```bash

docker run -d \
  --name cubel \
  --restart unless-stopped \
  --network host \
  -v /var/run/docker.sock:/var/run/docker.sock \
  -v ./data:/app/data \
  -v ./backups:/app/backups \
  -v ./tmp:/app/tmp \
  -v ./config.yaml:/app/config.yaml:ro \
  -e CUBEL_DATA_DIR=/app/data \
  -e CUBEL_HOST_DATA_PATH="$(pwd)/data" \
  -e TZ=UTC \
  ghcr.io/joelpcm/cubel:latest
```

## Docker Compose (Recommended)

```yaml

services:
  cubel:
    image: ghcr.io/joelpcm/cubel:latest
    container_name: cubel
    restart: unless-stopped

    # Option 1 (RECOMENDED FOR SIMPLICITY): Use host network mode
    network_mode: host

    # Option 2 (MORE COMPLICATED, ONLY USE IF YOU NEEDED): Use bridge mode with port mapping (default)
    #
    # NOTE: Only specify minecraft server ports (25565 ... etc) for proxied minecraft servers using a hostname. 
    #       Cubel will automatically expose ports needed on the managed minecraft server instances. In other
    #       words, only the cubel web port is needed + proxy port(s).
    # ports:
    #   - "8080:8080"         # Cubel web interface
    #   - "25565:25565"       # Minecraft port/proxy-port
    #   - "25565-25665:25565-25665/tcp" # Additional ports/proxy-ports if needed
    #   - "25565-25665:25565-25665/udp" # Also map UDP for some Minecraft features

    volumes:
      # Docker socket for managing containers
      # NOTE FOR FEDORA/RHEL/CENTOS/ETC.: SE Linux requires :z to be added as a suffix to volume mounts. EX: - /var/run/docker.sock:/var/run/docker.sock:z
      - /var/run/docker.sock:/var/run/docker.sock
  
      # IMPORTANT: This is where your server(s) data will be stored on the host.
      # You can set this to any path you'd like, but the path must exist AND you must use the same
      # absolute paths below for the below env vars (in the environment section at the bottom). Example:
      # CUBEL_DATA_DIR=/app/data
      # CUBEL_HOST_DATA_PATH=/home/user/data
      # (See environment)
      - /home/user/data:/app/data

      - ./backups:/app/backups
      - ./tmp:/app/tmp
      
      # Configuration file, uncomment if you are using a config file (optional, see config.example.yaml for all available options).
      #- ./config.yaml:/app/config.yaml:ro
    environment:
      - CUBEL_DATA_DIR=/app/data

      # IMPORTANT: THIS MUST BE SET TO THE SAME PATH AS THE SERVER DATA PATH IN "volumes" above
      - CUBEL_HOST_DATA_PATH=/home/user/data
      - TZ=UTC

    # DONT FORGET THIS
    extra_hosts:
      - "host.docker.internal:host-gateway"

```


## Features That Actually Matter

### Server Management
- Create servers in seconds with any Minecraft version
- Support for Forge, Fabric, Paper, Spigot, and every other mod loader that exists
- Live console access and log streaming
- RCON support for remote commands
- Automatic Java version selection (no more version hell, unless you are into that)

### Proxy System
- Can be enabled / disabled depending on your preference (disabled by default)
- Automatic routing based on hostname
- Multiple proxy listeners for different use cases
- Custom hostnames for each server (`survival.yourserver.com`, `creative.yourserver.com`)

>> NOTE: DNS needs a wildcard A record, like `*.yourserver.com` -> your IP

- Just one open port is required. No port forwarding nightmares

>> NOTE: With just the default proxy port 25565:25565 forwarded, you can host a virtually unlimited amount of servers

### Modpack Integration
- Direct CurseForge modpack installation
- Automatic mod downloading and updates
- Server pack support for easier distribution
- Manual mod uploads when automation fails

### Resource Management
- Per-server memory limits
- JVM flag optimization (Aikar's flags included)
- Automatic cleanup of orphaned containers
- Detached mode for persistent servers

### Security
- Can be enabled / disabled depending on your preference (disabled by default)
- Built-in user authentication system with role-based access
- Admin, Editor, and Viewer roles
- Recovery key system (because passwords get forgotten)
- Session management and JWT tokens

## FAQ

#### Please look here if you have any issues with running Cubel or Minecraft servers through Cubel.
<details>
  <summary>
    Failed to start server: [failed_precondition] server container not created or 'ERROR: Failed to create container: failed to create container: Error response from daemon: invalid mount config for type "bind": bind source path does not exist:'
  </summary>
  This is usually due to a permissions issue. Cubel runs minecraft server containers as PUID:GID 1000:1000 by default so if that user or group does not have access to the directory that Cubel is installed in, then that will cause this issue. Using `ls -a` to show permissions on files and directories, `chown` to change ownership of files and directories and `chmod` to change the permissions of files and directories will be very helpful for troubleshooting and solving the issue on a Linux host.
</details>

<details>
  <summary>
    Anything related to fuego, Curseforge API or other issues
  </summary>
  These are likely not something that we can help with unfortunately. Either your DNS is not working properly, Curseforge's API is having issues or your connection to Curseforge's servers are otherwise hindered, for example, by a firewall.
</details>

## Configuration

Cubel uses a `config.yaml` file. Here's what matters:

```yaml
storage:
  data_dir: "./data/servers"
  backup_dir: "./data/backups"

proxy:
  enabled: true
  base_url: "minecraft.example.com"
  listen_ports: [25565]
```

>> NOTE: There are a metric ton worth of configurable settings for your Cubel and the servers it hosts, they can all be setup here ahead of time

## Requirements

- Docker (obviously)
- Go 1.24.5+ (only if building from source)
- A functioning brain (optional but recommended)

## API

Cubel has a full REST API if you're into that sort of thing:

```bash
# List servers
curl http://localhost:8080//cubel.v1.ServerService/ListServers

# Create a server
curl -X POST http://localhost:8080/cubel.v1.ServerService/CreateServers \
  -H "Content-Type: application/json" \
  -d '{"name":"My Server","mc_version":"1.20.1","mod_loader":"vanilla"}'

# Start a server
curl -X POST http://localhost:8080/cubel.v1.ServerService/RestartServer \
-data '{ "id": "${id}"}'
```

>> NOTE: See the API section in the left sidebar of the Cubel WebUI for all the routes.

## Contributing

Found a bug? Want a feature? Open an issue or submit a PR. Just don't make it worse.

### Generating Proto Code

Proto files live in `proto/`. After making changes, regenerate Go and TypeScript code:

```bash
# With make (requires Docker)
make gen

# or

# Without make (...also requires Docker)
docker run --rm -v "$(pwd):/workspace" -w /workspace bufbuild/buf:latest generate
```

## Docs

The doc site lives in `docs/cubel/` and is built with [Astro](https://astro.build) + [Starlight](https://starlight.astro.build).

### Contributing, building, & viewing locally

```bash
make dev-docs
```

Open `http://localhost:4321`.

### Reporting doc issues

If something is wrong or missing, open an issue on [GitHub](https://github.com/Joelpcm/cubel/issues).

## Coming from DiscoPanel

There is no automatic migration. Environment variables start with `CUBEL_` instead of `DISCOPANEL_`, the database is `cubel.db`, and Cubel does not recognise containers created by DiscoPanel. Make a backup before trying to reuse its data.

## Icon

Drawn by `assets/generate_icon.py`, which also exports every size.

## License

Cubel is free for noncommercial use: [PolyForm Noncommercial 1.0.0](LICENSE) with an additional permission for donations. The source is available, but this is not an OSI open source license.

| You can | You cannot |
|---|---|
| Use it, change it and share it for noncommercial purposes | Sell Cubel or a modified version |
| Run a server for your friends or a free public one | Offer paid hosting based on it |
| Accept donations to cover costs, with nothing in return | Sell ranks, kits, cosmetics, VIP or paid access on a server run with it |

This table is only a summary: the [LICENSE](LICENSE) file is what applies. For anything else, open an issue and ask for permission.

The parts that come from DiscoPanel are © 2025 Nicholas W. Heyer and remain under the [MIT License](LICENSE-DISCOPANEL). That includes the editor of mod settings (`pkg/configedit`), written by [soitswxlfee](https://github.com/soitswxlfee) for DiscoPanel.

Cubel is not an official Minecraft product. It is not approved by or associated with Mojang or Microsoft.
