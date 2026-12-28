---
title: Keycloak (OIDC)
description: Sign in to Cubel with Keycloak.
---

## In Keycloak

1. In your realm, open **Clients → Create client**. Type **OpenID Connect**, and `cubel` as the **Client ID**.
2. Turn **Client authentication** on, and leave only **Standard flow**.
3. In **Valid redirect URIs**, write `https://panel.example.com/api/v1/auth/oidc/callback`.
4. Copy the **Client secret** from the **Credentials** tab.
5. For the groups to reach Cubel, open **Client scopes → cubel-dedicated → Add mapper → By configuration → Group Membership**. Write `groups` as the **Name** and the **Token Claim Name**, and turn **Full group path** off.

## In Cubel

Write this in `/etc/cubel/cubel.env`, with the address of your panel, and run `sudo bash install.sh --restart`:

```ini
CUBEL_AUTH_OIDC_ENABLED=true
CUBEL_AUTH_OIDC_ISSUER_URI=https://keycloak.example.com/realms/YOUR_REALM
CUBEL_AUTH_OIDC_CLIENT_ID=cubel
CUBEL_AUTH_OIDC_CLIENT_SECRET=THE_SECRET
CUBEL_AUTH_OIDC_REDIRECT_URL=https://panel.example.com/api/v1/auth/oidc/callback
CUBEL_AUTH_OIDC_ROLE_CLAIM=groups
CUBEL_AUTH_OIDC_ROLE_MAPPING={"minecraft-admins":"admin"}
```

The last line gives the role `admin` to who is in the group `minecraft-admins`.

Check that you can sign in before turning the accounts with a password off in **Settings → Auth**. What each variable does is in [Configuration](/configuration/#signing-in-with-another-service-oidc).
