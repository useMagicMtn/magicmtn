---
title: Audit a repository in an isolated container
slug: /open-source/guides/security-audit-apple-container
description: Have Pi audit a repository and save security findings in a report.
---

Audit a repository for security issues in an isolated container.

This example asks Pi to clone [Toolz](https://github.com/pytoolz/toolz), briefly review its security, and save Markdown findings, then copies the findings to your computer. Modal handles inference; Pi and the repository run inside Apple Container on your Mac.

## Start a computer

Complete the [Modal and Apple Container setup](modal-apple-container.md), then open Pi:

```sh
pi
```

Run `/magic new` and choose **Apple Container**.

## Review the repository with Pi

This example uses this prompt:

```text
Clone https://github.com/pytoolz/toolz.git into /computer/toolz and read its project instructions. Briefly review production code and CI workflows for major security issues. Save findings under 250 words to /computer/security-findings.md, with the commit, scope, file paths and line numbers, and recommended actions. Distinguish confirmed issues from intentional API behavior. Do not install tools, run scanners, or modify source or tests.
```

For Toolz commit `451af60`, the audit returned:

```text
Confirmed major vulnerabilities: None.
```

Other minor findings may exist, depending on the LLM used, the project state, etc.

## Copy the findings to your computer

Press **Ctrl+]** to disconnect. On your Mac, find the computer ID. Look for `Pi` in the notes column.

```sh
magic --local computer list
computer=<COMPUTER_ID>
```

Copy the findings and read them:

```sh
magic --local computer exec "$computer" -- cat /computer/security-findings.md | jq -r .stdout > security-findings.md
cat security-findings.md
```

## Clean up

Use `/magic view` to reconnect to the computer and ask follow-up questions, or choose **Terminate** to delete it after saving the report.

The example output comes from Pi using **Thinking Machines: Inkling NVFP4** through Modal inference, in an Apple Container VM.
