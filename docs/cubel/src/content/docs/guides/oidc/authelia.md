---
title: Authelia (OIDC)
description: Sign in to Cubel with Authelia.
---

## In Authelia

You need [OpenID Connect](https://www.authelia.com/configuration/identity-providers/openid-connect/provider/) set up in it. Make a secret and its hash:

```bash
authelia crypto hash generate pbkdf2 --variant sha512 --random --random.length 72 --random.charset rfc3986
```

Add the client to `configuration.yml`, with the hash:

```yaml
identity_providers:
  oidc:
    claims_policies:
      cubel:
        # Without this, the groups do not reach Cubel.
        id_token: ['groups', 'email', 'email_verified', 'preferred_username', 'name']
    clients:
      - client_id: 'cubel'
        client_name: 'Cubel'
        client_secret: '$pbkdf2-sha512$...'
        authorization_policy: 'two_factor'
        claims_policy: 'cubel'
        redirect_uris:
          - 'https://panel.example.com/api/v1/auth/oidc/callback'
        scopes: ['openid', 'profile', 'email', 'groups']
```

## In Cubel

Write this in `/etc/cubel/cubel.env`, with the address of your panel, and run `sudo bash install.sh --restart`:

```ini
CUBEL_AUTH_OIDC_ENABLED=true
CUBEL_AUTH_OIDC_ISSUER_URI=https://auth.example.com
CUBEL_AUTH_OIDC_CLIENT_ID=cubel
CUBEL_AUTH_OIDC_CLIENT_SECRET=THE_SECRET_NOT_THE_HASH
CUBEL_AUTH_OIDC_REDIRECT_URL=https://panel.example.com/api/v1/auth/oidc/callback
CUBEL_AUTH_OIDC_SCOPES=profile,email,groups
CUBEL_AUTH_OIDC_ROLE_CLAIM=groups
CUBEL_AUTH_OIDC_ROLE_MAPPING={"admins":"admin"}
```

Check that you can sign in before turning the accounts with a password off in **Settings → Auth**. What each variable does is in [Configuration](/configuration/#signing-in-with-another-service-oidc).
