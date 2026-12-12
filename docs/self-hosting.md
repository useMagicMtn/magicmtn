# Run a shared MagicMtn workspace

Run one MagicMtn server behind an HTTPS reverse proxy on a dedicated hostname. Use a dedicated PostgreSQL database for accounts and sessions. Keep the [local data directory](local-server.md) on a persistent disk for sandbox state, images, templates and provider credentials. Back up both stores together and protect the credential key. Run one server process per installation.

All members share the same computers. A member can run commands on a computer another member created, read its files and use its configured services. Use separate installations for teams that need isolation. Creating computers can incur provider charges. Enforce budgets and quotas at the provider.

## Start the server

1. [Install and configure providers](local-server.md) on the host under the operating-system account that runs MagicMtn.
2. Create an empty PostgreSQL database dedicated to this installation. Grant its owner permission to create tables. Put the connection URL in a file readable by the service account. For a remote database, use TLS with certificate verification.
3. Save the following settings in `/etc/magicmtn/auth.toml`. Choose the final HTTPS origin and identity provider before starting. The database binds to the installation, origin and sign-in method.

```toml
origin = "https://magic.example.org"
database_url_file = "/run/secrets/magicmtn-database"
```

4. For company sign-in, add the [OpenID Connect settings](#openid-connect) below. Otherwise use local accounts.
5. Start MagicMtn under your process supervisor.

```sh
magic server start --auth-config /etc/magicmtn/auth.toml
```

Keep both listeners on loopback. Forward only the dashboard port, 1900, from the HTTPS proxy. Port 1924 gives the host operator access to provider configuration, account recovery and shutdown. Keep the installation directory and its connection file private. On AWS, allow inbound HTTPS to the proxy and restrict database access to the server.

## Configure HTTPS

This example uses nginx on the same machine. Put the request zones in the HTTP context. Provide your certificate and private key, preserve the public host, and limit requests to the login and challenge endpoints. Choose rate limits appropriate for clients sharing a network. Omit query strings from access logs to keep OAuth authorization codes private.

```nginx
limit_req_zone $binary_remote_addr zone=signin:10m rate=30r/m;
log_format workspace '$remote_addr $request_method $uri $status';

server {
    listen 443 ssl;
    server_name magic.example.org;
    ssl_certificate /etc/ssl/magic.example.org/fullchain.pem;
    ssl_certificate_key /etc/ssl/magic.example.org/key.pem;
    access_log /var/log/nginx/magic.log workspace;
    proxy_set_header Host magic.example.org;

    location ~ ^/auth/(login|enroll|desktop/start|passkeys/) {
        limit_req zone=signin burst=10 nodelay;
        proxy_pass http://127.0.0.1:1900;
    }
    location / {
        proxy_read_timeout 600s;
        proxy_pass http://127.0.0.1:1900;
    }
}
```

## Local accounts

Run `magic login` on the host as the service account. Open the printed setup link in a browser within 15 minutes, enter your email and choose a password of at least 15 characters. Only the newest setup link works. Once the first administrator signs in, the host command opens the ordinary sign-in page.

Open **Account** to invite people, change roles, revoke sessions, disable accounts and issue password resets. Deliver each one-use link to the intended user through a private channel. Invitations and resets expire after 15 minutes. If the administrator loses access, run `magic --local login --recover admin@example.org` on the host. Completing recovery revokes the account's sessions.

### Passkeys for local accounts

Build the server with `cargo build --locked --release -p magicmtn-cli --features passkeys` on a host with OpenSSL development libraries. Use the resulting `target/release/magic` binary for the server. Workstations use the regular CLI.

Use a browser with WebAuthn JSON support. Open **Account**, confirm your password and choose **Add a passkey**. To sign in, enter your email and choose **Sign in with a passkey**. Removing passkeys or resetting your password revokes existing sessions and removes all registered passkeys.

## OpenID Connect

Configure a confidential authorization-code client in your identity provider, for example Keycloak. Register the exact redirect URI `https://magic.example.org/auth/callback`. Include a verified email and a `groups` array in the signed ID token. Enable passkeys or MFA in your identity provider. Store the client secret in a file readable by the service account.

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

Set `scopes` to the additional scopes your provider requires. For a private certificate authority, set `ca_certificate_file` in the OIDC section to its PEM file. Sign in at the workspace URL. The highest matching group grants access. Users without a mapped group are denied. The issuer and subject identify each account. OpenID Connect owns all human sign-in and recovery. MagicMtn checks group membership at sign-in. Disable the account in **Account** to immediately revoke access between sign-ins. Restart the server after changing group mappings or rotating provider signing keys.

## Access and automation

| Role   | Workspace access                                                           |
| ------ | -------------------------------------------------------------------------- |
| Viewer | Inspect computers, images, providers and templates.                         |
| Member | Also create computers, execute commands and terminate computers.            |
| Admin  | Also edit templates, manage accounts and create service tokens.             |

Use the CLI from a workstation to sign in and approve access in your browser.

```sh
magic --server-url https://magic.example.org login
magic whoami
magic computer list
magic images list
magic logout
```

Browser and CLI sessions expire after seven days. Signing out of one revokes that session. On the server host, `magic logout` revokes all browser sessions and pending sign-in links. Use **Account** to revoke a user's CLI sessions.

For automation, create a viewer or member service token in **Account** and save it in a secret manager. Send it as an HTTP bearer token to the workspace API, for example `GET /v1/sandboxes`. Service tokens expire after 30 days. Rotate by issuing a replacement, switching clients and revoking the old token.

Run provider configuration, image preparation, interactive shell handoff and local Pi sessions on the host. For remote execution use `magic computer exec`. The server applies the host's placement policy and sandbox lifetime to new computers.
