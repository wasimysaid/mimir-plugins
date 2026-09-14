// Run with playwright-cli run-code --filename=tools/plugin-live/acp-native-scene.js
// Precondition: a fresh real session connected to acp-evidence.py's agent command.
// This only uses the client's DOM/composer. It never injects protocol/UI events.
async page => {
  const inspector = await page.evaluate(() => Boolean(window.api?.setConfigOption));
  const client = inspector ? "inspector" : "openhands";
  const input = inspector
    ? page.getByRole("textbox", { name: "Type a prompt or a /slash command" })
    : page.locator("[contenteditable=true]").first();
  await input.waitFor();
  await input.fill("[acp-evidence:native]");
  if (inspector) {
    await page.getByRole("button", { name: "Send", exact: true }).click();
  } else {
    await input.press("Enter");
  }
  const answer = page.getByText("Native scene complete: read, full-file diff, and shell.", { exact: true });
  await answer.waitFor({ timeout: 30000 });
  if (await answer.count() !== 1) throw new Error("duplicate committed answer");
  if (inspector) {
    await page.waitForFunction(() => {
      const cancel = [...document.querySelectorAll("button")].find(button => button.textContent.trim() === "Cancel");
      return cancel?.disabled;
    });
  }
  const details = page.getByRole("button", { name: inspector ? "Raw Input" : "Expand", exact: true });
  if (await details.count() !== 3) throw new Error("expected exactly three native tool cards in a fresh session");
  const prefix = `.playwright-cli/acp-evidence/${client}-native-${Date.now()}`;
  for (const [label, width, height] of [["wide", 1440, 1000], ["narrow", 720, 900]]) {
    await page.setViewportSize({ width, height });
    await answer.scrollIntoViewIfNeeded();
    await page.screenshot({ path: `${prefix}-${label}.png`, scale: "css" });
  }
  await page.setViewportSize({ width: 1440, height: 1000 });
  await details.first().click();
  await page.screenshot({ path: `${prefix}-expanded-wide.png`, scale: "css" });
  return { client, renderedToolCards: 3, committedAnswers: 1, screenshotPrefix: prefix,
    limitation: "Check protocol counts and binary metadata separately; DOM counts do not prove successful tools." };
}
