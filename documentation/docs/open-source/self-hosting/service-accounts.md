---
title: Service accounts
---

Give automated clients access to a shared workspace with a bearer token. Create a separate service account for each client so you can revoke its access independently.

## Issue a token

1. Sign in as a workspace administrator and open **Account → Manage access**.
2. Select **Create a service token** and enter an email address that identifies the client.
3. Choose `viewer` to list computers and images, or `member` to run commands on [shared computers](users-and-permissions.md#choose-a-role) and to create or terminate them.
4. Select **Continue** and save the token in your secret manager.

Service tokens expire after 30 days. Administrative actions require a human administrator signed in through the browser.

## Verify access

Have your secret manager supply a file containing the header `Authorization: Bearer TOKEN` with the issued token in place of `TOKEN`. Replace the hostname and file path in this example.

```sh
curl --fail --show-error \
  --header @/run/secrets/magicmtn-authorization \
  https://magic.example.org/v1/sandboxes
```

A successful request returns the workspace’s computer list. An empty list is a valid result.

## Rotate or revoke a token

Before expiry, issue a replacement with a distinct account email so you can identify both entries. Switch the client to the new token and verify access. In **Account → Manage access**, select **Revoke sessions** beside the old service account.

If a token is exposed, disable the affected service account immediately.
