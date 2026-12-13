---
title: logout
---

Run `magic logout` on the computer where you signed in. The effect depends on which server the command targets.

## Cloud or shared workspace

```sh
magic logout
```

On a workstation without a running local server, this revokes the selected server’s CLI session and removes its saved credentials. Your browser session stays active. To sign out of a specific workspace, supply its URL.

```sh
magic --server-url https://magic.example.org logout
```

## Server host

When a server is running locally, `magic logout` acts on that installation. The host CLI keeps its private API access.

- On a single-user server, it revokes all dashboard sessions and unused sign-in links.
- On a shared workspace host, it signs out **every browser** and cancels pending sign-in, invitation and recovery links. Remote CLI sessions remain active.

To sign out just your workspace browser, choose **Account → Sign out**. Administrators can [revoke one account’s sessions](../open-source/self-hosting/users-and-permissions.md#manage-access).
