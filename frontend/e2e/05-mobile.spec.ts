import { expect, test } from "@playwright/test";

import { createLabeledSession, deleteSessionById, DISMISS_MODAL_SHORTCUT, expectTerminalToContain, gotoApp, openSession, runTerminalCommand } from "./helpers";

test("folds long prompts and opens mobile output in a full-screen reader", async ({ page, request }) => {
  const label = "Mobile reader mock agent";
  const sessionId = await createLabeledSession(request, "atlas", label);
  const prompt = `${"Review the mobile reading layout. ".repeat(30)}End of long prompt.`;
  try {
    await gotoApp(page);
    await page.setViewportSize({ width: 1440, height: 1024 });
    await openSession(page, label);
    await runTerminalCommand(page, "sulion-agent --type claude --mode mock --");
    await expectTerminalToContain(page, "Type a prompt and press Enter.");
    await runTerminalCommand(page, prompt);
    await expect(page.getByTestId("turn-row").first()).toBeVisible({ timeout: 20_000 });
    await page.setViewportSize({ width: 390, height: 844 });
    await page.getByTestId("turn-row").first().click();
    const preview = page.locator(".td__prompt-preview");
    await expect(preview).toHaveText(`${prompt.slice(0, 240).trimEnd()}…`);
    await page.getByRole("button", { name: "Show full prompt" }).click();
    await expect(page.getByLabel("Prompt actions")).toContainText("End of long prompt.");
    await page.getByRole("button", { name: "Show less" }).click();
    expect(await page.getByTestId("turn-detail").evaluate((element) => element.clientHeight)).toBeGreaterThan(100);

    const output = page.locator(".td__text").first();
    await expect(output).toContainText("Claude mock assistant processed:");
    const reload = page.getByRole("button", { name: "Reload timeline" });
    await expect(reload).toBeInViewport({ ratio: 1 });
    expect(await reload.evaluate((button) => Math.min(button.clientWidth, button.clientHeight))).toBeGreaterThanOrEqual(44);
    const summary = page.waitForResponse((response) =>
      new URL(response.url()).pathname === `/api/sessions/${sessionId}/timeline` && response.ok());
    const detail = page.waitForResponse((response) =>
      response.url().endsWith("/stream") && response.ok());
    const pageStart = await page.evaluate(() => performance.timeOrigin);
    await reload.tap();
    await Promise.all([summary, detail]);
    await expect(reload).toHaveAttribute("aria-busy", "false");
    await expect(output).toContainText("Claude mock assistant processed:");
    expect(await page.evaluate(() => performance.timeOrigin)).toBe(pageStart);
    const fontSize = await output.evaluate((element) => getComputedStyle(element.querySelector(".md")!).fontSize);
    await output.tap();
    const reader = page.getByRole("dialog", { name: "Turn output" });
    await expect(reader).toBeVisible();
    expect(await reader.evaluate((element) => {
      const rect = element.getBoundingClientRect();
      return { x: rect.x, y: rect.y, width: rect.width, height: rect.height };
    })).toEqual({ x: 0, y: 0, width: 390, height: 844 });
    await expect(reader.getByLabel("Prompt actions")).toBeHidden();
    expect(await reader.locator(".td__text .md").first().evaluate((element) => getComputedStyle(element).fontSize)).toBe(fontSize);
    await page.keyboard.press("Shift+Tab");
    expect(await reader.evaluate((element) => element.contains(document.activeElement))).toBe(true);
    await reader.getByRole("button", { name: "Close", exact: true }).click();
    await expect(reader).toBeHidden();
    await expect(page.getByRole("button", { name: "Full screen" })).toBeFocused();

    await output.evaluate((element) => {
      const range = document.createRange();
      range.selectNodeContents(element);
      window.getSelection()!.removeAllRanges();
      window.getSelection()!.addRange(range);
    });
    await output.dispatchEvent("click");
    await expect(reader).toBeHidden();
    await page.evaluate(() => window.getSelection()!.removeAllRanges());

    const box = await output.boundingBox();
    if (!box) throw new Error("Assistant output has no bounds");
    const cdp = await page.context().newCDPSession(page);
    await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x: box.x + 10, y: box.y + 10 }] });
    await expect(reader).toBeVisible();
    await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
    await cdp.detach();
    await page.keyboard.press("Escape");
    await expect(reader).toBeVisible();
    await page.keyboard.press(DISMISS_MODAL_SHORTCUT);
    await expect(reader).toBeHidden();
    await expect(page.getByRole("button", { name: "Back to timeline" })).toBeVisible();

    await page.getByRole("button", { name: "Timeline settings" }).click();
    const settings = page.getByRole("dialog", { name: "timeline settings" });
    await expect(settings).toBeVisible();
    await page.keyboard.press("Control+k");
    const palette = page.getByPlaceholder("Type a command or jump to…");
    await expect(palette).toBeVisible();
    await page.keyboard.press(DISMISS_MODAL_SHORTCUT);
    await expect(palette).toBeHidden();
    await expect(settings).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(settings).toBeVisible();
    await page.keyboard.press(DISMISS_MODAL_SHORTCUT);
    await expect(settings).toBeHidden();
  } finally {
    await deleteSessionById(request, sessionId);
  }
});

test("uses compact mobile navigation and starts sessions through the repository picker", async ({
  page,
  request,
}, testInfo) => {
  await page.addInitScript(() => {
    if (!localStorage.getItem("sulion.sidebar.view.desktop.v1"))
      localStorage.setItem("sulion.sidebar.view.desktop.v1", "full");
  });
  await gotoApp(page);
  await page.getByRole("button", { name: "Open sessions drawer" }).click();
  const drawer = page.getByRole("complementary", { name: "Sessions" });
  const views = drawer.getByRole("group", { name: "Sidebar view" });
  await expect(
    views.getByRole("button", { name: "Open", exact: true }),
  ).toHaveAttribute("aria-pressed", "true");
  await expect(drawer.locator("[data-repo-name]")).toHaveCount(0);
  await expect
    .poll(() => drawer.evaluate((element) => element.getBoundingClientRect().x))
    .toBe(0);
  await page.screenshot({ path: testInfo.outputPath("mobile-open.png") });
  await drawer
    .getByRole("searchbox", { name: "Search sessions" })
    .fill("Atlas Claude");
  await expect(drawer.locator("[data-session-name]")).toHaveCount(1);
  await drawer
    .getByRole("button", { name: "Actions for Atlas Claude" })
    .click();
  await expect(
    page.getByRole("menuitem", { name: "Open timeline", exact: true }),
  ).toBeVisible();
  await expect(
    page.getByRole("menuitem", { name: "Open terminal", exact: true }),
  ).toHaveCount(0);
  await page
    .getByRole("button", { name: "Dismiss context menu" })
    .click({ position: { x: 2, y: 2 } });
  expect(
    await drawer
      .getByRole("button", { name: "Actions for Atlas Claude" })
      .evaluate((button) => button.getBoundingClientRect().height),
  ).toBeGreaterThanOrEqual(44);
  expect(
    await drawer.evaluate(
      (element) => element.getBoundingClientRect().width / window.innerWidth,
    ),
  ).toBeGreaterThan(0.9);
  await drawer
    .getByRole("button", { name: "New session", exact: true })
    .click();
  const dialog = page.getByRole("dialog", { name: "New session" });
  await dialog
    .getByRole("searchbox", { name: "Search repositories" })
    .fill("zephyr");
  await dialog.getByRole("button", { name: "zephyr Repository" }).click();
  await expect(
    dialog.getByRole("checkbox", { name: "Isolated worktree" }),
  ).not.toBeChecked();
  await expect(
    dialog.getByRole("radio", { name: "Antigravity" }),
  ).toBeChecked();
  await dialog.getByRole("radio", { name: "Shell" }).check();
  await page.screenshot({
    path: testInfo.outputPath("mobile-new-session.png"),
  });
  const createdResponse = page.waitForResponse(
    (response) =>
      response.url().endsWith("/api/sessions") &&
      response.request().method() === "POST",
  );
  await dialog.getByRole("button", { name: "Spawn" }).click();
  const response = await createdResponse;
  expect(response.ok()).toBeTruthy();
  const { id } = (await response.json()) as { id: string };
  try {
    await expect(drawer).toBeHidden();
    await expect(page.getByRole("tab", { name: /· time/i })).toBeVisible();
    await expect(page.getByRole("tab", { name: /· term/i })).toHaveCount(0);
    await page.getByRole("button", { name: "Open sessions drawer" }).click();
    await views.getByRole("button", { name: "Sessions", exact: true }).click();
    await page.reload();
    await page.getByRole("button", { name: "Open sessions drawer" }).click();
    await expect(
      views.getByRole("button", { name: "Sessions", exact: true }),
    ).toHaveAttribute("aria-pressed", "true");
    await page.setViewportSize({ width: 1440, height: 1024 });
    await expect(
      page
        .getByRole("group", { name: "Sidebar view" })
        .getByRole("button", { name: "Full", exact: true }),
    ).toHaveAttribute("aria-pressed", "true");
  } finally {
    await deleteSessionById(request, id);
  }
});

test("opens sessions directly into the timeline-only mobile workspace", async ({
  page,
}) => {
  await page.addInitScript(() => {
    localStorage.setItem("sulion.display.mode.v1", "terminal");
  });
  await gotoApp(page);

  const sessionsDrawer = page.getByRole("complementary", { name: "Sessions" });
  await expect(
    page.getByRole("button", { name: "Open sessions drawer" }),
  ).toBeVisible();
  await page.getByRole("button", { name: "Open sessions drawer" }).click();
  await expect(sessionsDrawer).toBeVisible();

  await page.locator('[data-session-name="Atlas Claude"]').click();
  await expect(sessionsDrawer).toBeHidden();
  await expect(
    page.getByRole("tab", { name: /Atlas Claude · time/i }),
  ).toHaveAttribute("aria-selected", "true");
  await expect(
    page.getByRole("tab", { name: /Atlas Claude · term/i }),
  ).toHaveCount(0);
  await expect(page.getByTestId("terminal-pane")).toHaveCount(0);
  await expect(page.getByTestId("timeline-pane")).toBeVisible();
  await expect(page.getByLabel("Agent prompt controls")).toBeVisible();
  const firstTurn = page
    .getByTestId("timeline-pane")
    .getByTestId("turn-row")
    .first();
  await expect(firstTurn).toBeVisible();
  expect(
    await page
      .locator(".wa--single > .wa__pane")
      .evaluate((pane) => pane.getBoundingClientRect().height),
  ).toBeGreaterThan(200);

  await firstTurn.click();
  await expect(
    page.getByRole("button", { name: "Back to timeline" }),
  ).toBeVisible();
  await expect(page.getByTestId("inspector-pane")).toBeVisible();
  await expect(page.getByTestId("inspector-overlay")).toHaveCount(0);
  await expect(page.getByLabel("Agent prompt controls")).toBeVisible();

  const toolRows = page.getByTestId("tool-pair-row");
  expect(await toolRows.count()).toBeGreaterThan(0);
  await expect(toolRows.locator(".td__tool-body")).toHaveCount(0);
  const readTool = page.locator(
    '[data-testid="tool-pair-row"][data-tool-type="read"]',
  );
  const firstTool = toolRows.first();
  await ((await readTool.count()) > 0 ? readTool.first() : firstTool).hover();
  await page.waitForTimeout(600);
  await expect(page.getByTestId("tool-hover-card")).toHaveCount(0);

  await firstTool.getByRole("button", { name: "Expand tool details" }).click();
  await expect(firstTool.locator(".td__tool-body")).toBeVisible();

  expect(
    await page.evaluate(() => {
      const detail = document
        .querySelector(".timeline-pane__mobile-detail")
        ?.getBoundingClientRect();
      const prompt = document
        .querySelector(".timeline-prompt")
        ?.getBoundingClientRect();
      return {
        detailHeight: detail?.height ?? 0,
        detailAbovePrompt: Boolean(
          detail && prompt && detail.bottom <= prompt.top + 1,
        ),
        promptFitsViewport:
          (prompt?.bottom ?? Number.POSITIVE_INFINITY) <= window.innerHeight,
      };
    }),
  ).toMatchObject({
    detailAbovePrompt: true,
    promptFitsViewport: true,
  });

  await page.getByRole("button", { name: "Back to timeline" }).click();
  await expect(page.getByTestId("turn-row").first()).toBeVisible();

  await page.keyboard.press("Control+Shift+D");
  await page.keyboard.press("Control+Shift+E");
  await expect(page.getByRole("dialog", { name: /terminal/i })).toHaveCount(0);
  expect(
    await page.evaluate(() => localStorage.getItem("sulion.display.mode.v1")),
  ).toBe("terminal");

  expect(
    await page.evaluate(() => ({
      noHorizontalOverflow: document.body.scrollWidth <= window.innerWidth,
      layoutFitsViewport:
        (document.querySelector(".layout")?.getBoundingClientRect().bottom ??
          Number.POSITIVE_INFINITY) <= window.innerHeight,
      promptFitsViewport:
        (document.querySelector(".timeline-prompt")?.getBoundingClientRect()
          .bottom ?? Number.POSITIVE_INFINITY) <= window.innerHeight,
    })),
  ).toMatchObject({
    noHorizontalOverflow: true,
    layoutFitsViewport: true,
    promptFitsViewport: true,
  });
});

test("keeps large timestamps clear of the reader button on narrow screens", async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 844 });
  await page.addInitScript(() => localStorage.setItem("sulion.timeline.font-scale.v1", "1.5"));
  await gotoApp(page);
  await page.getByRole("button", { name: "Open sessions drawer" }).tap();
  await page.locator('[data-session-name="Atlas Claude"]').tap();
  await page.getByTestId("turn-row").first().tap();
  const timing = page.locator(".td__timing");
  await expect(timing).toContainText("Last reply");
  expect(await timing.evaluate((el) => el.scrollWidth <= el.clientWidth)).toBe(true);
  const fullScreen = page.getByRole("button", { name: "Full screen" });
  await fullScreen.tap();
  const reader = page.getByRole("dialog", { name: "Turn output" });
  const clock = reader.getByRole("button", { name: "Message details" }).first();
  const preview = page.locator(".td__message-details");
  await clock.tap();
  await expect(preview).toContainText("Since turn started1.0s");
  await expect(preview).toBeInViewport({ ratio: 0.999 });
  await clock.tap();
  await expect(preview).toBeHidden();
  await expect(reader).toBeVisible();
});
