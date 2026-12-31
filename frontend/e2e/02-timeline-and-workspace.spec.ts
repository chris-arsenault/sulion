import { expect, test } from "@playwright/test";

import { gotoApp, openSession, openTreeFile, tab, visibleTimelinePane } from "./helpers";

test("walks timeline details, filters, hover cards, and file trace links", async ({ page }) => {
  await gotoApp(page);
  await openSession(page, "Atlas Claude");

  const timelinePane = visibleTimelinePane(page);
  const firstTurn = timelinePane.getByTestId("turn-row").first();
  const follow = timelinePane.getByRole("button", { name: "Follow latest turn" });
  await follow.click();
  await expect(follow).toHaveAttribute("aria-pressed", "true");
  await expect(firstTurn).toHaveAttribute("aria-pressed", "true");
  await firstTurn.click();
  await expect(follow).toHaveAttribute("aria-pressed", "false");
  await expect(page.getByLabel("Prompt actions")).toContainText("PROMPT_TIMELINE_SENTINEL");

  const output = timelinePane.getByTestId("turn-detail").locator(".td__text");
  const timing = timelinePane.locator(".td__timing");
  await expect(timing).toContainText("Duration 8.0s");
  await expect(timing.locator("time").last()).toHaveAttribute("datetime", "2026-04-20T01:00:06Z");
  const clocks = output.getByRole("button", { name: "Message details" });
  const preview = page.locator(".td__message-details");
  const message = output.first().locator(".md");
  const layout = () => message.evaluate((el: HTMLElement) => [
    el.offsetLeft, el.offsetTop, el.offsetWidth, el.offsetHeight,
  ]);
  const bounds = await layout();
  await clocks.first().hover();
  await expect(preview.locator("time")).toHaveAttribute("datetime", "2026-04-20T01:00:01Z");
  await expect(preview).toContainText("1.0s");
  await clocks.first().click();
  await clocks.nth(1).hover();
  await expect(preview.locator("time")).toHaveAttribute("datetime", "2026-04-20T01:00:01Z");
  await timing.hover();
  await expect(preview).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(preview).toBeHidden();
  await clocks.nth(1).focus();
  await page.keyboard.press("Enter");
  await expect(preview).toContainText("Since previous message2.0s");
  await timing.click();
  await expect(preview).toBeHidden();
  expect(await layout()).toEqual(bounds);
  await expect(output.nth(0).locator(".md")).toHaveText("Inspecting src/lib.rs before editing.");
  await expect(output.nth(1)).toHaveText("Need to confirm the old implementation first.");

  // The filters live in the timeline settings flyout.
  await page.getByRole("button", { name: "Timeline settings" }).click();
  const detailRequests: string[] = [];
  page.on("request", (request) => {
    if (new URL(request.url()).pathname.endsWith("/stream")) detailRequests.push(request.url());
  });
  const timestamps = page.getByTestId("filter-chips").getByRole("button", { name: "timestamps" });
  await timestamps.click();
  await expect(clocks).toHaveCount(0);
  expect(await layout()).toEqual(bounds);
  await expect(timing).toContainText("Last reply");
  await expect(output.nth(0)).toHaveText("Inspecting src/lib.rs before editing.");
  await timestamps.click();
  await expect(clocks.first()).toBeVisible();
  const assistant = page.getByTestId("filter-chips").getByRole("button", { name: "assistant", exact: true });
  const planRow = page.locator('[data-testid="tool-pair-row"][data-tool-type="sulion_plan"]');
  await expect(planRow).toContainText("phase set · phase 2 · completed");
  await expect(planRow).toContainText("Timeline checks passed");
  await expect(planRow).toHaveClass(/td__tool--plan/);
  await expect(firstTurn).toContainText("plan");
  const plans = page.getByTestId("filter-chips").getByRole("button", { name: "plans", exact: true });
  await plans.click();
  await expect(planRow).toHaveCount(0);
  await expect(page.locator('[data-testid="tool-pair-row"][data-tool-type="read"]')).toBeVisible();
  await plans.click();
  await expect(planRow).toBeVisible();
  await assistant.click();
  await expect(page.getByTestId("tool-pair-row")).toHaveCount(0);
  await expect(page.getByTestId("turn-detail")).toBeVisible();
  await assistant.click();
  await expect(page.getByTestId("tool-pair-row").first()).toBeVisible();
  expect(detailRequests).toEqual([]);
  const fileFilter = page.getByLabel("Filter to turns referencing file path");
  await fileFilter.fill("missing.txt");
  await expect(page.getByText("No turns match current filters.")).toBeVisible();
  await page.getByRole("button", { name: "Show all" }).click();
  await page.getByRole("button", { name: "Close timeline settings" }).click();
  await expect(firstTurn).toBeVisible();

  const readTool = page.locator('[data-testid="tool-pair-row"][data-tool-type="read"]');
  await readTool.hover();
  await expect(page.getByTestId("tool-hover-card")).toContainText("src/lib.rs");
  await expect(page.getByTestId("tool-hover-card")).toContainText('"old"');

  await openTreeFile(page, "atlas", "src/lib.rs");
  await expect(page.getByTestId("file-tab")).toBeVisible();
  // The trace section renders collapsed; expand it before asserting on its
  // entries.
  await page
    .getByLabel("Related timeline turns")
    .getByRole("button", { name: "Related timeline turns" })
    .click();
  await expect(page.getByLabel("Related timeline turns")).toContainText("inspect");
  await page.locator(".ft__trace-button").filter({ hasText: "inspect" }).first().click();
  const focusedTimelinePane = visibleTimelinePane(page);
  await expect(focusedTimelinePane).toBeVisible();
  await expect(
    focusedTimelinePane.locator('[data-testid="turn-row"][aria-pressed="true"]').first(),
  ).toBeVisible();

  await openTreeFile(page, "atlas", "data/config.json");
  await expect(tab(page, "file", "config.json")).toBeVisible();
  const activeFileTab = page.locator('[data-testid="file-tab"]:visible');
  await expect(activeFileTab).toContainText("mode");
  await activeFileTab.getByRole("button", { name: "raw" }).click();
  await expect(activeFileTab).toContainText('"seeded"');
});
