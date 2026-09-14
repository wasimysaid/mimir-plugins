// DOM-only scene; precondition: fresh real Mimir session, prepared with --rich-tools.
// Protocol assertions are separate: check --scenarios compression,retry,plugin,mcp,proposal.
async page => {
  const inspector = await page.evaluate(() => Boolean(window.api?.setConfigOption));
  const client = inspector ? "inspector" : "openhands";
  const prefix = `.playwright-cli/acp-evidence/${client}-workflow-${Date.now()}`;
  const input = inspector ? page.getByRole("textbox", { name: "Type a prompt or a /slash command" })
    : page.locator("[contenteditable=true]").first();
  const transcript = inspector ? page.getByText("Output", { exact: true }).locator("../..") : page.locator("body");
  async function submit(text) {
    await input.fill(text);
    if (inspector) await page.getByRole("button", { name: "Send", exact: true }).click();
    else await input.press("Enter");
  }
  async function settled() {
    if (inspector) await page.waitForFunction(() => [...document.querySelectorAll("button")]
      .find(button => button.textContent.trim() === "Cancel")?.disabled);
  }
  async function capture(scene, anchor) {
    for (const [size, width, height] of [["wide", 1440, 1000], ["narrow", 720, 900]]) {
      await page.setViewportSize({ width, height });
      await anchor.scrollIntoViewIfNeeded();
      await page.screenshot({ path: `${prefix}-${scene}-${size}.png`, scale: "css" });
    }
  }
  const seed = "Verified independent fixture result; preserve this public history. ".repeat(300).trim();
  for (let n = 0; n < 7; n++) {
    await submit(`[acp-evidence:compression-seed] task ${n}`);
    await page.waitForFunction(({ seed, count }) => [...document.querySelectorAll("*")]
      .filter(el => el.children.length === 0 && el.textContent.trim() === seed).length >= count,
      { seed, count: n + 1 }, { timeout: 30000 });
    await settled();
  }
  await submit("/compress");
  const compressed = transcript.getByText(/Compressing context…\s+Context compressed\./).last();
  await compressed.waitFor();
  await settled();
  await capture("compression", compressed);
  for (const [scene, answer] of [["compression-check", "Checkpoint continuation complete."],
    ["retry", "Retry scene committed answer."], ["plugin", "Authored plugin tool completed."],
    ["mcp", "Rich MCP fixture completed."]]) {
    await submit(`[acp-evidence:${scene}]`);
    // ACP chunks in the same turn may be one renderer message (retry notice + answer).
    const result = transcript.getByText(answer, { exact: false });
    await result.waitFor({ timeout: 30000 });
    if (await result.count() !== 1) throw new Error(`duplicate ${scene} answer`);
    await settled();
    await capture(scene, result);
  }
  await submit("/plan");
  await page.getByText("Plan mode enabled.", { exact: true }).last().waitFor();
  await settled();
  await submit("[acp-evidence:proposal]");
  // Inspector displays native Plan as JSON rather than an execution checklist widget.
  const plan = transcript.getByText("Implement and verify", { exact: false }).last();
  await plan.waitFor({ timeout: 30000 });
  await settled();
  await capture("proposal", plan);
  return { client, screenshotPrefix: prefix, limitation: "Inspect renderer content and correlate actual protocol facts separately." };
}
