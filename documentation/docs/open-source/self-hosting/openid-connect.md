---
title: OpenID Connect
---

Use your identity provider to sign people in and assign [workspace roles](users-and-permissions.md). Configure the provider before you [start the workspace](index.md#start-the-server) for the first time.

## Register the workspace

1. Create a confidential client using the authorization code flow. Register the exact redirect URI `https://magic.example.org/auth/callback`, replacing the hostname with yours.
2. Configure the signed ID token to include `email`, `email_verified` set to `true`, and a `groups` array of group names. Assign yourself to a group that will have administrator access.
3. Store the client secret in `/run/secrets/magicmtn-oidc` on the server. Restrict access to the service user.

## Map groups to roles

Append these sections to `/etc/magicmtn/auth.toml`. Replace the issuer, client ID and group names with your provider’s values. Map at least one group to `admin`.

```toml
[oidc]
issuer = "https://identity.example.org/realms/engineering"
client_id = "magicmtn"
client_secret_file = "/run/secrets/magicmtn-oidc"
scopes = ["groups"]

[oidc.groups]
platform = "admin"
developers = "member"
observers = "viewer"
```

Set `scopes` to the additional scopes your provider requires to return groups. If your issuer uses a private certificate authority, set `ca_certificate_file` in `[oidc]` to the path of its PEM file.

## Verify access

Start the server, open the workspace URL and sign in. Open **Account** to check your role. In this example, someone in both `developers` and `observers` receives the higher role, `member`. Users without a mapped group cannot sign in.

MagicMtn identifies users by issuer and subject and checks groups at sign-in. To block an existing session immediately, [disable the account](users-and-permissions.md#manage-access). Restart the server after changing group mappings or rotating provider signing keys.

Manage passwords, passkeys, multifactor authentication and account recovery through the identity provider.
