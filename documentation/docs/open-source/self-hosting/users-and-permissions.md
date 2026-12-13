---
title: Users and permissions
---

Workspace administrators manage people and [service accounts](service-accounts.md) under **Account → Manage access**. Choose the lowest role that lets each person do their work.

## Choose a role

| Role     | Access                                                         |
| -------- | -------------------------------------------------------------- |
| `viewer` | Inspect computers, images, providers and templates.            |
| `member` | Also create computers, run commands and terminate computers.   |
| `admin`  | Also edit templates, manage accounts and issue service tokens. |

Computers belong to the workspace. A member can run commands on another member’s computer, read its files and use the services configured there. Use separate installations when teams need isolation.

The host operator controls provider configuration and image preparation. Keep the host’s private CLI credentials with the operator.

## Invite a user

For local accounts, select **Invite a user**, enter the email address, choose a role and select **Continue**. Send the resulting link privately to the recipient. They have 15 minutes to open it and choose a password. Issuing a new invitation for that address replaces the previous link.

For [OpenID Connect](openid-connect.md), add the person to a mapped group in your identity provider and send them the workspace URL. Their account appears after they sign in.

## Manage access

Open **Account → Manage access** and find the person by email.

- **Change a role** by choosing the new role beside a local account and confirming. This revokes the user’s sessions. For OpenID Connect, change group membership at the provider and revoke sessions to require a fresh sign-in.
- **Revoke sessions** signs the person out of the browser and CLI. They can sign back in.
- **Disable** revokes sessions and blocks sign-in until an administrator enables the account again.

Ask another administrator to change your own role or disable your account. For a lost password, follow [account recovery](authentication.md#recover-a-local-account).
