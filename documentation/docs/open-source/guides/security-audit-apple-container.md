---
title: Audit a repository in an isolated container
description: Have Pi review a repository in Apple Container and save its security findings as Markdown.
---

Have Pi clone [Toolz](https://github.com/pytoolz/toolz), briefly review its security, and save Markdown findings. Modal handles inference; Pi and the repository run inside Apple Container on your Mac.

## Start a workspace

Complete the [Modal and Apple Container setup](./modal-apple-container.md), then open Pi:

```sh
pi
```

Run `/magic new` and choose **Apple Container**. Start with a brief review by the model:

> Clone https://github.com/pytoolz/toolz.git into /computer/toolz and read its project instructions. Briefly review production code and CI workflows for major security issues. Save findings under 250 words to /computer/security-findings.md, with the commit, scope, file paths and line numbers, and recommended actions. Distinguish confirmed issues from intentional API behavior. Do not install tools, run scanners, or modify source or tests.

In a verified run at Toolz commit `451af60`, Pi saved the review with this summary:

```text
Confirmed major vulnerabilities: None.
```

The review also described intentional callable-dispatch behavior and recommended keeping CI actions pinned. Use the findings to guide further investigation.

## Review the report

Press **Ctrl+]** to disconnect. On your Mac, find the workspace ID:

```sh
magic --local pi list
```

Set `workspace_id` to that ID, then copy out and read the findings:

```sh
workspace_id=YOUR_WORKSPACE_ID
container exec "magicmtn-session-$workspace_id" \
  cat /computer/security-findings.md > security-findings.md
cat security-findings.md
```

Use `/magic view` to resume the workspace and ask follow-up questions, or choose **Terminate** to delete it after saving the report.
