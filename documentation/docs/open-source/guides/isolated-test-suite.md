---
title: Run a test suite in an isolated container
slug: /open-source/guides/isolated-test-suite
description: Ask Pi to run a project's test suite in an isolated MagicMtn container, or run the tests directly from the CLI.
---

Run a test suite for a project in an isolated container.

This example asks Pi to clone, install, and test [Toolz](https://github.com/pytoolz/toolz) in a MagicMtn container, then copies the results to your computer. It then runs the same tests directly with the CLI for comparison.

## Before you start

Set up Pi and create a computer by following one of these guides through **Run MagicMtn-managed Pi**:

- [Modal inference + Apple Container VMs](modal-apple-container.md)
- [Modal inference + Firecracker microVMs](modal-firecracker.md)
- [Modal sandboxes](modal-apple-container.md#try-modal-sandboxes)

Keep the local server running. In another terminal, find the computer ID. Look for `Pi` in the notes column.

```sh
magic --local computer list
computer=<COMPUTER_ID>
```

## Run the tests with Pi

This example uses this prompt:

```text
Clone https://github.com/pytoolz/toolz into /computer/toolz and check out commit 451af60. Create a .venv and install the checkout with pytest. Run the tests, including doctests, without modifying source or tests or running benchmarks. Save the commit, test log, exit code, and JUnit XML in /computer/toolz-results, then report the totals.
```

Connect to Pi on the computer and paste the prompt.

```sh
magic --local pi attach "$computer"
```

Alternatively, send the prompt from the CLI:

```sh
magic --local computer exec "$computer" -- /bin/sh -lc 'cd /computer && nohup pi -p --no-session "Clone https://github.com/pytoolz/toolz into /computer/toolz and check out commit 451af60. Create a .venv and install the checkout with pytest. Run the tests, including doctests, without modifying source or tests or running benchmarks. Save the commit, test log, exit code, and JUnit XML in /computer/toolz-results, then report the totals." > /computer/toolz-pi.log 2>&1 &'
```

Pi reports the totals when it finishes:

```text
Totals (doctests included, no source/test/benchmark changes):
- 269 passed, 1 skipped, 0 failures, 0 errors
- Exit code: 0
```

`/computer/toolz-results` holds the tested commit, the full pytest output, the exit code, and a JUnit XML report for CI tools and test viewers.

## Copy the results to your computer

List the results in the container:

```sh
magic --local computer exec "$computer" -- ls -lah /computer/toolz-results | jq -r .stdout
```

Download the results folder as a compressed archive and unpack it:

```sh
magic --local computer exec "$computer" -- /bin/sh -lc 'tar czf - -C /computer toolz-results | base64' \
  | jq -r .stdout | base64 -d | tar xzf -
```

Open the files in `./toolz-results` with your editor or test viewer.

## Alternative: run the commands directly

Instead of prompting Pi, you can run the commands yourself with `computer exec`. The container doesn't need Pi for this workflow.

Clone, install, and test. Each `computer exec` call must finish within 30 seconds:

```sh
magic --local computer exec "$computer" -- /bin/sh -lc 'git clone https://github.com/pytoolz/toolz.git /computer/toolz && cd /computer/toolz && git checkout 451af60'
magic --local computer exec "$computer" -- /bin/sh -lc 'cd /computer/toolz && python3 -m venv .venv && .venv/bin/pip install -q -e . pytest'
magic --local computer exec "$computer" -- /bin/sh -lc 'cd /computer/toolz && .venv/bin/python -m pytest -q --doctest-modules toolz/ | tail -n 1' | jq -r .stdout
```

```text
269 passed, 1 skipped in 0.85s
```

## Clean up

Delete the computer and stop the server.

```sh
magic --local computer terminate "$computer" --yes
magic server stop
```

The example output comes from Pi using **Thinking Machines: Inkling NVFP4** through Modal inference, in an Apple Container VM.
