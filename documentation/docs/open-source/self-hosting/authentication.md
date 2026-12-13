---
title: Authentication
---

Choose local accounts to manage passwords and invitations in MagicMtn. Choose [OpenID Connect](openid-connect.md) to use your organization’s sign-in, group membership and account recovery. Both options support [service accounts](service-accounts.md) for automation.

## Create the first administrator

For a workspace with local accounts, run this command on the server host as the operating-system user running MagicMtn.

```sh
magic login
```

Open the printed link in a browser within 15 minutes. Only the newest link works. Enter your email address and choose a password of at least 15 characters. You can now [invite people](users-and-permissions.md#invite-a-user) from **Account**.

After setup, the same command opens the workspace sign-in page. Anyone with a workspace account can sign in at the public HTTPS URL.

## Add a passkey

For local accounts, use a server built with passkey support. From the MagicMtn source directory on a host with Rust and OpenSSL development libraries, build the server and use `target/release/magic` for the [server command](index.md#start-the-server).

```sh
cargo build --locked --release -p magicmtn-cli --features passkeys
```

Workstations use the regular CLI. In a browser with WebAuthn JSON support, open **Account**, enter your current password and select **Add a passkey**. Next time, enter your email and select **Sign in with a passkey**.

To remove all registered keys, enter your password and select **Remove all passkeys**. This signs you out of all browser and CLI sessions. For OpenID Connect, manage passkeys through your identity provider.

## Recover a local account

An administrator can select **Reset password** under **Account → Manage access**, enter the account email and select **Continue**. If the administrator has lost access, run the following on the host as the service user, replacing the email address.

```sh
magic --local login --recover admin@example.org
```

Send the one-use link privately to the account owner. It expires in 15 minutes. Completing the reset removes the account’s passkeys and revokes its sessions.

## Sign out

Browser and CLI sessions last seven days. Use **Account → Sign out** in the browser or `magic logout` on your workstation to end that session. On the workspace host, `magic logout` signs out every browser and cancels pending sign-in, invitation and recovery links. To end a user’s CLI sessions, [revoke their sessions](users-and-permissions.md#manage-access).
