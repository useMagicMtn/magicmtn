---
title: MagicMtn Web UI
---

The MagicMtn Web UI lets you inspect computers and images and configure the repositories your agents use in new sandboxes. It is included with the MagicMtn CLI.

Start your [local server](./cli-reference/server.md#start) with `magic server start`, then open the sign-in link in the terminal. Each link works once and expires in 60 seconds. Run `magic login` for a fresh link. The browser stays signed in for seven days across restarts. Run `magic logout` while the server is running to revoke all dashboard sessions and unused links.

Keep the server running while you use the Web UI. The dashboard displays the computers, images, and settings stored by that MagicMtn installation.

## Templates

Open **Templates** to edit the `default` template. Add public GitHub repositories as `owner/repo` in the TOML editor and select **Save template**. MagicMtn clones those repositories into `/workspace` inside new computers.

The template supports up to ten repositories and an optional description of up to 160 characters. Use repository names with distinct directory names. Changes apply to computers you create after saving.

## Computers

Open **Computers** to see your sandboxes, their status, creation time, image, and notes. Use this view to check which computers belong to your installation.

Create computers, run commands, open an SSH session, and terminate computers through the [computer commands](./cli-reference/computer.md). Refresh the page to see their latest state.

## Images

Open **Images** to browse the container images registered in your installation. Each image shows its source and preparation status for your providers.

MagicMtn includes Canonical in the image catalog. Use the [image commands](./cli-reference/images.md) to prepare an image for a provider or add your own container image, then create a computer from it.
