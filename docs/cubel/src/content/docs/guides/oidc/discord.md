---
title: Discord (OIDC)
description: Set up Cubel with Discord as an OpenID Connect identity provider.
---

This guide sets up Cubel with [Discord](https://discord.com/developers/docs/topics/oauth2) to sign in.

:::note
By default, any Discord user can log in. To restrict access to members of a specific server, see [Guild restriction](#guild-restriction) below.
:::

## Create a Discord application

1. Go to the [Discord Developer Portal — Applications](https://discord.com/developers/applications)

2. Click **New Application**, give it a name, and save

3. In the left sidebar, click **OAuth2**

4. Under **Redirects**, click **Add Redirect** and enter `https://panel.example.com/api/v1/auth/oidc/callback`

5. Copy the **Client ID** and **Client Secret** (click "Reset Secret" if you don't have one yet)

## In Cubel

Write this in `/etc/cubel/cubel.env`, with the address of your panel, and run `sudo bash install.sh --restart`:

```ini
CUBEL_AUTH_OIDC_ENABLED=true
CUBEL_AUTH_OIDC_ISSUER_URI=https://discord.com
CUBEL_AUTH_OIDC_CLIENT_ID=YOUR_ID
CUBEL_AUTH_OIDC_CLIENT_SECRET=YOUR_SECRET
CUBEL_AUTH_OIDC_REDIRECT_URL=https://panel.example.com/api/v1/auth/oidc/callback
CUBEL_AUTH_OIDC_SCOPES=identify,email
```

## Guild restriction

Discord's OIDC tokens don't include server membership data, but the access token can fetch it from Discord's API. Cubel supports this through the **extra claims** mechanism — a generic feature that fetches additional user data from a provider endpoint during login.

### Restrict to a specific server

Add `guilds` to your scopes and configure the extra claims to pull guild membership:

```ini
CUBEL_AUTH_OIDC_SCOPES=identify,email,guilds
CUBEL_AUTH_OIDC_EXTRA_CLAIMS_URL=https://discord.com/api/users/@me/guilds
CUBEL_AUTH_OIDC_EXTRA_CLAIMS_KEY=#.id
CUBEL_AUTH_OIDC_EXTRA_CLAIMS_NAME=guilds
CUBEL_AUTH_OIDC_REQUIRED_CLAIM=guilds
CUBEL_AUTH_OIDC_REQUIRED_VALUES=YOUR_GUILD_ID
```

Replace `YOUR_GUILD_ID` with your Discord server's ID. To find it: enable Developer Mode in Discord settings, then right-click the server name and select **Copy Server ID**.

`EXTRA_CLAIMS_KEY` is a [gjson path](https://github.com/tidwall/gjson/blob/master/SYNTAX.md) — `#.id` extracts the `id` field from each object in the array. The result is stored as the `guilds` claim, and `REQUIRED_CLAIM` + `REQUIRED_VALUES` gate login on whether the guild ID is present.

Users who aren't in the server will be turned away at login.

### Map Discord roles to Cubel roles

If you want login restricted to a server **and** want Discord roles to translate to Cubel roles, use the guild member endpoint instead. This requires:

1. Adding `guilds.members.read` to your scopes
2. Installing your Discord application in the server (OAuth2 → URL Generator → select `bot` → use the invite link)

```ini
CUBEL_AUTH_OIDC_SCOPES=identify,email,guilds.members.read
CUBEL_AUTH_OIDC_EXTRA_CLAIMS_URL=https://discord.com/api/users/@me/guilds/YOUR_GUILD_ID/member
CUBEL_AUTH_OIDC_EXTRA_CLAIMS_KEY=roles
CUBEL_AUTH_OIDC_EXTRA_CLAIMS_NAME=discord_roles
CUBEL_AUTH_OIDC_ROLE_CLAIM=discord_roles
CUBEL_AUTH_OIDC_ROLE_MAPPING={"DISCORD_ROLE_ID":"admin","OTHER_ROLE_ID":"moderator"}
CUBEL_AUTH_OIDC_REJECT_UNMAPPED=true
```

`EXTRA_CLAIMS_KEY=roles` pulls the `roles` array from the member response and stores it as the `discord_roles` claim. The role mapping then translates Discord role IDs to Cubel roles. `REJECT_UNMAPPED=true` means users whose Discord roles don't match any mapping entry are denied login.

Non-members are also rejected — Discord's API returns a 403 for users who aren't in the guild.

To find role IDs: go to Server Settings → Roles, right-click a role, and select **Copy Role ID** (requires Developer Mode).

Check that you can sign in before turning the accounts with a password off in **Settings → Auth**. What each variable does is in [Configuration](/configuration/#signing-in-with-another-service-oidc).
