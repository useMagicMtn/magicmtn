import assert from "node:assert/strict";
import test from "node:test";
import { stripTerminalSequences, visibleWidth } from "@earendil-works/pi-tui";
import { modelFooter } from "../workspace.js";

for (const percent of [0, 75, 95]) {
  test(`footer keeps Pi's dim model color and right alignment at ${percent}% context`, () => {
    let factory;
    const label = "MagicMtn · local tools · Gemini 4 Carbon (Vertex AI)";
    const ctx = {
      model: { contextWindow: 65536 },
      getContextUsage: () => ({ percent, contextWindow: 65536 }),
      sessionManager: {
        getLeafId: () => "leaf", getSessionId: () => "session", getEntries: () => [],
        getCwd: () => "/computer", getSessionName: () => undefined,
      },
      ui: { setStatus() {}, setFooter(value) { factory = value; } },
    };
    modelFooter(ctx, () => label, {});
    const theme = { fg: (color, text) => `\x1b[${{ dim: 90, warning: 33, error: 31 }[color]}m${text}\x1b[0m` };
    const footer = factory({ requestRender() {} }, theme, {
      onBranchChange: () => () => {}, getGitBranch: () => null,
      getExtensionStatuses: () => new Map(),
    });
    for (const width of [80, 120, 160]) {
      const lines = footer.render(width);
      const line = lines[1];
      assert.equal(lines.length, 2);
      assert.equal(visibleWidth(line), width);
      assert.ok(stripTerminalSequences(line).endsWith(label));
      // The native footer reapplies dim after the stats' closing color reset.
      assert.match(line, /\x1b\[0m\x1b\[90m +MagicMtn/);
      assert.ok(line.endsWith(`${label}\x1b[0m`));
      assert.doesNotMatch(line, /\x1b\[(?:1|22|3|4)m/);
    }
  });
}
