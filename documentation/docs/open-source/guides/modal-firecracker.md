---
title: Modal inference + Firecracker microVMs
slug: /open-source/guides/modal-firecracker
description: Run MagicMtn-managed Pi in a local Firecracker VM with inference in your own Modal account.
---

Run Pi in a Firecracker microVM on your Linux host and send model requests to your Modal account. If your host lacks KVM, you can run both the sandbox and inference on Modal.

## Check KVM access

You can install the Firecracker provider on Linux without KVM. Starting a microVM requires read/write access to `/dev/kvm`.

Run this check on the Linux host as the user who will start the MagicMtn server.

```sh
if [ ! -c /dev/kvm ]; then
  echo "KVM device missing"
elif [ -r /dev/kvm ] &&
     [ -w /dev/kvm ]; then
  echo "KVM device accessible"
else
  echo "KVM access denied"
fi
```

- **KVM device accessible** — Choose Firecracker when you [start the local server](#start-the-local-server).
- **KVM device missing** — On a cloud VM or CI runner, choose a host that supports nested virtualization and exposes `/dev/kvm`, or choose a Modal sandbox when you [start the local server](#start-the-local-server). On bare metal, check that hardware virtualization and KVM are enabled.
- **KVM access denied** — Ask the host administrator to grant your server user read/write access to `/dev/kvm`. If they add you to the `kvm` group, sign in again and repeat the check.

## Start the local server

[Install the MagicMtn CLI](../../cli-basics.md#install) on the Linux host. If you're signed in to MagicMtn Cloud, run `magic logout` to switch to your local installation.

Choose one setup below. Keep the server running in this terminal.

### Set up Firecracker

```sh
magic provider install modal
magic provider install firecracker
magic --local images list \
  --format json
```

Find the Canonical image for your host architecture. Follow the [Firecracker host and guest setup guide](https://github.com/useMagicMtn/provider-firecracker/blob/main/USAGE.md#host-and-guest-configuration) to configure the host and save `$HOME/.config/magicmtn/firecracker.json`.

- Install Firecracker, Python 3.9 or later, OpenSSH, and `resize2fs` on the host.
- Prepare a kernel and an ext4 root filesystem for the Canonical image. Set `images.canonical.reference` to its repository and digest in the form `REPOSITORY@DIGEST`.
- Configure SSH access and one TAP network interface per concurrent VM. The guest needs Pi, the MagicMtn sandbox agent, and a writable `/computer` directory.

```sh
dir="$HOME/.config/magicmtn"
export MAGICMTN_FIRECRACKER_CONFIG=\
"$dir/firecracker.json"
magic server start
```

Next, [connect your Modal workspace](#configure-modal).

### Use a Modal sandbox

Modal runs the sandbox in your account, so you can skip local VM, image, and network setup.

```sh
magic provider install modal
magic server start
```

## Configure Modal

Open a second terminal on the same host. Create a [Modal workspace API token](https://modal.com/docs/guide/workspaces) with access to manage endpoints and Proxy Tokens. Save its values in `modal-credentials.json`.

```json
{
  "MODAL_TOKEN_ID": "YOUR_TOKEN_ID",
  "MODAL_TOKEN_SECRET": "YOUR_TOKEN_SECRET"
}
```

Connect MagicMtn to your Modal workspace.

```sh
magic provider configure modal \
  --secret-file ./modal-credentials.json
```

## Prepare the Canonical image

Run the command for your chosen sandbox. Canonical is the default Linux image for Pi.

**Firecracker** checks the kernel and root filesystem you prepared and saves the image mapping. Each VM gets a private writable copy of the disk.

```sh
magic images prepare canonical \
  --provider firecracker
```

**Modal** prepares the image in your Modal workspace.

```sh
magic images prepare canonical \
  --provider modal
```

## Run Pi

Install the Pi integration and open Pi.

```sh
magic agents install pi
pi
```

1. Run `/magic default` and select a model with **Modal** as its inference provider.
2. Run `/magic new` and choose the sandbox you prepared, **Firecracker** or **Modal**.

Pi runs commands and edits files in the sandbox's `/computer` directory. Try this prompt.

> Create a Python script in /computer that prints the first 20 Fibonacci numbers, run it, and show me the output.

To go further, [run an isolated test suite](isolated-test-suite.md) for a project on the same computer.

## Disconnect and resume

Press **Ctrl+]** to disconnect while Pi keeps running. Open Pi again, run `/magic view`, select the computer, and choose **Resume** to return to the same conversation.

## Clean up

Save any files you want to keep before choosing **Terminate** in `/magic view`. Termination deletes the computer and its files. For Firecracker, it also releases the network slot.

After terminating your computers, stop the local server.

```sh
magic server stop
```

The selected Modal inference endpoint is reused across computers. Terminating a computer keeps the inference connection available for your next session.
