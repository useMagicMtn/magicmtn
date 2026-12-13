---
title: Security
slug: /open-source/security
---

When you run MagicMtn on your own infrastructure, you control the host, provider accounts, and data your agents can access. Protect the host and choose providers with permissions appropriate for your workloads.

## Shared workspaces

Keep the operator API and its credentials private to the host. Only the [HTTPS proxy](self-hosting/index.md#configure-https) should expose the shared dashboard and workspace API. Protect the local data directory and PostgreSQL backups together.

Grant [viewer access](self-hosting/users-and-permissions.md) for inspection. Members can run commands on every workspace computer, use its configured services and incur provider charges. Separate teams into different installations when they need isolation.

Use a [service account](self-hosting/service-accounts.md) for each automated client. Revoke its token when you retire the client.

## Provider credential broker

The provider credential broker lets you save service credentials with MagicMtn and use them across workloads. Agents can use a configured service without receiving its API keys or other account secrets.

MagicMtn encrypts saved credentials and supplies them to the provider when needed. Credentials stay on the host rather than being copied into agent sandboxes. Nonsecret connection settings, such as a region, are stored separately.

Provider executables receive credentials to access your accounts, so install providers you trust and grant each account only the permissions it needs. Rotate credentials through [provider configuration](../cli-reference/provider.md#configure), then revoke the old credentials with the service.

## Protect your host and backups

Keep access to the MagicMtn host and its data directory restricted. Someone who can read both the saved credentials and their encryption key can decrypt them. Protect backups with the same care as the running installation.

The local API and Web UI listen on loopback. Use [SSH forwarding](./index.md#run-on-an-internal-host) when accessing an installation on another host.

## Control what agents can access

An agent can read and use files and secrets you place in its workspace. Share only what the task needs, and use the credential broker to keep provider credentials out of that workspace.

Model requests and tool calls send information to the services you select. Choose providers and accounts appropriate for the data your agents will handle.
