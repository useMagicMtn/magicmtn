---
title: Config
---

MagicMtn reads preferences from `~/.config/magicmtn/config`, a TOML file on macOS and Linux.

Create the directory:

```sh
mkdir -p ~/.config/magicmtn
```

To place Cloud-managed sandboxes on your computer, [set up a local runner](sandbox-backends/local.md), then create `~/.config/magicmtn/config` with:

```toml
local-sandbox = true
```

Both settings take Boolean values.

- `local-sandbox` defaults to `false`. Set it to `true` to create coding sandboxes on this machine with Apple Container on macOS or Firecracker on Linux.
- `error-reporting` defaults to `true` and sends Pi session errors to Sentry in the background.

If the file or option is missing, MagicMtn uses cloud placement.

The setting applies to `magic computer new` and Pi's `/magic new`. Existing sandboxes keep their backend. Selecting an image and provider explicitly overrides this preference.

Set `local-sandbox = false` to use automatic cloud placement for new coding sandboxes. The local runner preserves the selected placement. Your inference settings are independent of sandbox placement.

The `local-sandbox` preference controls placement within Cloud. To use a local installation instead, run `magic server start`. While it runs, `magic login` opens its dashboard. See [server selection](../cli-reference.md#select-a-server) to switch deployments.

## Pi error reporting

Pi session errors are reported in the background. To turn reporting off, add this setting to `~/.config/magicmtn/config` on the computer you use to launch Pi:

```toml
error-reporting = false
```

The preference applies when you start Pi on a new computer or reconnect to an existing one. It suppresses Pi model, tool, compaction, startup, and unexpected exit reports. Other applications inside the sandbox keep their own error reporting settings.

Reports contain failure categories and session identifiers. They exclude prompts, transcripts, tool arguments and output, credentials, and raw error messages.
