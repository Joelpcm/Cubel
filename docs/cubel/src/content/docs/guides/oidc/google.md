---
title: Google (OIDC)
description: Set up Cubel with Google as an OpenID Connect identity provider.
---

This guide sets up Cubel with [Google](https://developers.google.com/identity/openid-connect/openid-connect) to sign in.

:::note
Google does not include a `groups` claim in its OIDC tokens. Users are assigned Cubel's default roles on first login and can be promoted to admin via the Cubel UI. See [Role mapping](#role-mapping) below for Google Workspace options.
:::

## Create Google OAuth credentials

1. Go to the [Google Cloud Console — Credentials](https://console.cloud.google.com/apis/credentials)

2. Create or select a project

3. If you haven't already, configure the **OAuth consent screen**:
   - User type: **External** (or **Internal** if using Google Workspace and you only want org users)
   - App name, support email, and developer email are required
   - Scopes: add `openid`, `profile`, and `email`
   - For external apps: add test users while in "Testing" status, or publish the app for general access

4. Click **Create Credentials** → **OAuth client ID**
   - Application type: **Web application**
   - Authorized redirect URIs: add `https://panel.example.com/api/v1/auth/oidc/callback`

5. Copy the **Client ID** and **Client Secret**

## In Cubel

Write this in `/etc/cubel/cubel.env`, with the address of your panel, and run `sudo bash install.sh --restart`:

```ini
CUBEL_AUTH_OIDC_ENABLED=true
CUBEL_AUTH_OIDC_ISSUER_URI=https://accounts.google.com
CUBEL_AUTH_OIDC_CLIENT_ID=YOUR_ID
CUBEL_AUTH_OIDC_CLIENT_SECRET=YOUR_SECRET
CUBEL_AUTH_OIDC_REDIRECT_URL=https://panel.example.com/api/v1/auth/oidc/callback
```

## Role mapping

Google's OIDC tokens include standard claims (`sub`, `email`, `name`, `picture`, `hd`) but **not** a `groups` claim. This means automatic group-to-role mapping isn't available out of the box.

**For most setups**: do not write `CUBEL_AUTH_OIDC_ROLE_CLAIM`. Users get default roles on first login, and an admin can promote them in the Cubel UI.

**For Google Workspace organizations**: you can use the `hd` (hosted domain) claim to map an entire domain to a role:

```ini
CUBEL_AUTH_OIDC_ROLE_CLAIM=hd
CUBEL_AUTH_OIDC_ROLE_MAPPING={"yourdomain.com":"admin"}
```

This assigns the `admin` role to everyone who logs in from `yourdomain.com`.

Check that you can sign in before turning the accounts with a password off in **Settings → Auth**. What each variable does is in [Configuration](/configuration/#signing-in-with-another-service-oidc).
