---
title: Run a shared workspace
sidebar_label: Getting started
slug: /open-source/self-hosting
---

Run one MagicMtn server on a persistent host and let your team sign in over HTTPS. For personal use, follow the [single-user setup](../../cli-reference/server.md#start).

Everyone with the member role can run commands on other members’ computers and read their files. Use separate installations for teams that need isolation. Set budgets and quotas with your providers.

## Prepare the host

1. Choose a dedicated hostname such as `magic.example.org`. Point it at your HTTPS proxy and obtain a TLS certificate.
2. [Install the CLI](../../cli-basics.md#install) and [install providers](../../providers.md#install-a-provider) as the operating-system user that will run the server. You can [use private providers](../../providers.md#use-private-providers) from a local archive or your organization’s registry. Use the same account and home directory for setup and restarts.
3. Create an empty PostgreSQL database for this installation. Give the database user permission to create tables. Save the connection URL in `/run/secrets/magicmtn-database` and restrict access to the service user. For a remote database, use TLS with certificate verification.

If the service user has a saved remote CLI session, run `magic logout` before starting the server.

Keep the [local data directory](../../cli-reference/server.md#local-storage) on persistent storage. PostgreSQL holds accounts and sessions. The host stores sandbox records, images, templates and provider credentials. Back up both stores together and protect the credential key.

## Choose how people sign in

Save the following in `/etc/magicmtn/auth.toml`. Replace the example origin with your public HTTPS URL, without a trailing slash.

```toml
origin = "https://magic.example.org"
database_url_file = "/run/secrets/magicmtn-database"
```

For local accounts, these settings are sufficient. For company sign-in, [add OpenID Connect settings](openid-connect.md) before the first start. MagicMtn binds the database to the installation, origin and sign-in method.

## Configure HTTPS

Forward only the dashboard listener on port 1900. The private operator API on port 1924 controls provider configuration, account recovery and shutdown. Keep both listeners on loopback. On AWS, allow inbound HTTPS to the proxy and restrict database access to the server.

The following nginx example runs on the same host. Put the directives in the `http` context, replace the hostname and certificate paths, and adjust the sign-in rate limit for clients sharing an IP address. The log format omits query strings to keep sign-in codes out of access logs.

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

## Start the server

Run this command under your process supervisor. Use one server process per installation and supply the authentication configuration on every restart.

```sh
magic server start --auth-config /etc/magicmtn/auth.toml
```

From a second terminal on the host, configure each provider and [prepare its images](../../cli-reference/images.md#prepare-an-image) before creating computers.

For local accounts, [create the first administrator](authentication.md#create-the-first-administrator) on the host. For OpenID Connect, open your workspace URL and sign in as a member of the mapped administrator group.

## Connect from a workstation

[Install the CLI](../../cli-basics.md#install) on your workstation. If you run a local server there, stop it with `magic server stop` first. Replace the example URL with your workspace origin.

```sh
magic --server-url https://magic.example.org login
```

Sign in and approve the CLI request in your browser. Verify the selected account and list the computers and images available to it.

```sh
magic whoami
magic computer list
magic images list
```

Use [`magic computer exec`](../../cli-reference/computer.md) to run commands remotely. Configure providers, prepare images, open interactive shells and run local Pi sessions on the host. New computers use the host’s placement and lifetime settings.

Next, [give your team access](users-and-permissions.md) or [connect an automated client](service-accounts.md).

## Run a PostgreSQL sandbox control plane

For a sandbox service with a replaceable host, point `database_url_file` at a dedicated PostgreSQL database and add a `postgres_sandboxes` table to the authentication configuration. Start the server in a fresh local directory. This mode serves the sandbox API and workspace account management. It keeps installation identity, accounts, service sessions, provider connection settings, image mappings, and sandbox lifecycle records in the database.

```toml
origin = "https://magic.example.org"
database_url_file = "/run/secrets/magicmtn-database"

[postgres_sandboxes]
default_image = "example/runner@sha256:YOUR_PLATFORM_DIGEST"

[postgres_sandboxes.providers.aws]
credential_file = "/run/secrets/aws-provider.json"

[postgres_sandboxes.providers.aws.options]
region = "us-east-2"
microvm_egress_connectors = '["arn:aws:lambda:us-east-2:aws:network-connector:aws-network-connector:INTERNET_EGRESS"]'
microvm_images = '{"example/runner@sha256:YOUR_PLATFORM_DIGEST":"arn:aws:lambda:us-east-2:123456789012:microvm-image:runner@1.0"}'
```

Install each declared provider package before starting the service. Mount its JSON credential file from your deployment's secret store. First startup applies the declared setup options. Subsequent starts verify the mounted credentials against the saved account and reuse the stored configuration. Changing the provider release or its declared options reapplies setup. To apply additional provider options, use `magic provider configure NAME --secret-file PATH --option KEY=VALUE` with the mounted credential. To rotate it, update the mounted secret and run configure again or restart the service. Use a provider-native pinned image mapping and its OCI reference for sandbox creation.

For host replacement, restore the deployment configuration, mounted secrets, and pinned provider packages, including versions used by active machines. Start the service with the same PostgreSQL database and HTTPS origin. Existing service tokens and sandbox IDs continue to address the same installation.
