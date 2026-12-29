import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";

import { mockTauri, type MockTauriOptions } from "./mock";

function scanResult(overrides: Record<string, unknown> = {}) {
  const now = "2026-12-29T12:00:00Z";
  return {
    items: [
      {
        id: "nvidia:gpu",
        kind: "driver",
        source: "nvidia",
        category: "gpu",
        name: "NVIDIA GeForce RTX 4070",
        installedVersion: "560.94",
        availableVersion: "566.36",
        releaseDate: "2026-12-01",
        sizeBytes: 650_000_000,
        detailsUrl: "https://www.nvidia.com/en-us/drivers/details/1/",
        installKind: { type: "vendor_installer", interactive: false },
      },
      {
        id: "winget:7zip.7zip",
        kind: "software",
        source: "winget",
        category: "software",
        name: "7-Zip",
        publisher: "Igor Pavlov",
        installedVersion: "24.08",
        availableVersion: "26.06",
        releaseDate: "2026-11-07",
        sizeBytes: null,
        detailsUrl: "https://github.com/ip7z/7zip/releases/tag/26.06",
        installKind: { type: "winget" },
      },
    ],
    upToDate: [],
    sourceErrors: [],
    hardwareError: null,
    cancelled: false,
    ...overrides,
  };
}

async function openApp(page: Page, options: MockTauriOptions = {}) {
  // Reduced motion disables entry animations (and makes accessibility colour checks stable).
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.addInitScript(mockTauri, options);
  await page.goto("/");
  await expect(page.getByRole("heading", { name: "Drivyn" })).toBeVisible();
}

async function mock(page: Page) {
  return {
    calls: () => page.evaluate(() => (window as unknown as { __mockTauri: { calls: Array<{ cmd: string; args: Record<string, unknown> }> } }).__mockTauri.calls),
    emit: (event: string, payload: unknown) =>
      page.evaluate(
        ([name, data]) =>
          (window as unknown as { __mockTauri: { emit: (event: string, payload: unknown) => void } }).__mockTauri.emit(name, data),
        [event, payload] as const,
      ),
    completeScan: (result: unknown) =>
      page.evaluate(
        (value) =>
          (window as unknown as { __mockTauri: { completeScan: (result: unknown) => void } }).__mockTauri.completeScan(value),
        result,
      ),
    failScan: (error: unknown) =>
      page.evaluate(
        (value) =>
          (window as unknown as { __mockTauri: { failScan: (error: unknown) => void } }).__mockTauri.failScan(value),
        error,
      ),
    completeInstall: (summary: unknown) =>
      page.evaluate(
        (value) =>
          (window as unknown as { __mockTauri: { completeInstall: (summary: unknown) => void } }).__mockTauri.completeInstall(value),
        summary,
      ),
  };
}

test("scans, shows update context, installs with progress, pauses and reports restore point help", async ({
  page,
}) => {
  await openApp(page);
  const backend = await mock(page);

  await page.getByRole("button", { name: "Check for updates" }).click();
  await expect
    .poll(async () => (await backend.calls()).some((call) => call.cmd === "check_updates"))
    .toBe(true);

  await backend.emit("scan-progress", {
    source: "nvidia",
    state: "started",
    error: null,
  });
  await expect(page.getByText(/Checking NVIDIA/)).toBeVisible();
  await backend.emit("scan-progress", {
    source: "nvidia",
    state: "finished",
    error: null,
  });
  await backend.completeScan(scanResult());

  await expect(page.getByText("NVIDIA GeForce RTX 4070")).toBeVisible();
  await page.getByRole("tab", { name: /Software/ }).click();
  await expect(page.getByText("7-Zip")).toBeVisible();
  await expect(page.getByText("Igor Pavlov")).toBeVisible();

  await page.getByRole("button", { name: "Details" }).first().click();
  await expect
    .poll(async () =>
      (await backend.calls()).some(
        (call) =>
          call.cmd === "open_external_url" &&
          call.args.url === "https://github.com/ip7z/7zip/releases/tag/26.06",
      ),
    )
    .toBe(true);

  await page.getByLabel("Select 7-Zip").check();
  await page.getByRole("button", { name: "Install selected (1)" }).click();
  await expect
    .poll(async () => (await backend.calls()).some((call) => call.cmd === "install_items"))
    .toBe(true);
  const installCall = (await backend.calls()).find((call) => call.cmd === "install_items");
  expect(installCall?.args.ids).toEqual(["winget:7zip.7zip"]);

  await backend.emit("job-progress", {
    id: "winget:7zip.7zip",
    phase: "downloading",
    percent: 42,
    error: null,
    messageCode: null,
    messageParam: null,
  });
  await expect(page.getByText(/Downloading · 42%/)).toBeVisible();
  await expect(page.getByRole("progressbar")).toHaveAttribute("aria-valuenow", "42");

  await page.getByRole("button", { name: "Pause" }).click();
  await expect
    .poll(async () =>
      (await backend.calls()).some(
        (call) => call.cmd === "set_job_paused" && call.args.paused === true,
      ),
    )
    .toBe(true);
  await expect(page.getByRole("button", { name: "Resume" })).toBeVisible();
  await page.getByRole("button", { name: "Resume" }).click();
  await expect
    .poll(async () =>
      (await backend.calls()).some(
        (call) => call.cmd === "set_job_paused" && call.args.paused === false,
      ),
    )
    .toBe(true);

  await backend.emit("item-finished", {
    id: "winget:7zip.7zip",
    status: "done",
    error: null,
  });
  await backend.completeInstall({
    results: [{ id: "winget:7zip.7zip", status: "done", error: null }],
    rebootRequired: false,
    safety: {
      backupDir: null,
      backupError: null,
      restorePointError: {
        code: "restore_point_failed",
        detail: "System Protection is disabled",
      },
    },
  });
  await expect(page.getByText(/Updated: 1/)).toBeVisible();
  await expect(page.getByText("System Protection may be disabled")).toBeVisible();
  await page.getByRole("button", { name: "Open System Protection" }).click();
  await expect
    .poll(async () => (await backend.calls()).some((call) => call.cmd === "open_system_protection"))
    .toBe(true);
});

test("cancels a running check and shows the partial result", async ({ page }) => {
  await openApp(page);
  const backend = await mock(page);

  await page.getByRole("button", { name: "Check for updates" }).click();
  await backend.emit("scan-progress", {
    source: "winget",
    state: "started",
    error: null,
  });
  const cancelButton = page.getByRole("button", { name: "Cancel check" }).first();
  await expect(cancelButton).toBeVisible();
  await cancelButton.click();
  await expect
    .poll(async () => (await backend.calls()).some((call) => call.cmd === "cancel_scan"))
    .toBe(true);

  await backend.completeScan(
    scanResult({
      items: [
        {
          id: "winget:7zip.7zip",
          kind: "software",
          source: "winget",
          category: "software",
          name: "7-Zip",
          publisher: "Igor Pavlov",
          installedVersion: "24.08",
          availableVersion: "26.06",
          releaseDate: null,
          sizeBytes: null,
          detailsUrl: null,
          installKind: { type: "winget" },
        },
      ],
      cancelled: true,
    }),
  );
  await expect(page.getByText("Check cancelled — showing partial results.")).toBeVisible();
  await expect(page.getByText("7-Zip")).toBeVisible();
});

test("cancels a running installation and marks remaining items cancelled", async ({ page }) => {
  await openApp(page);
  const backend = await mock(page);

  await page.getByRole("button", { name: "Check for updates" }).click();
  await backend.completeScan(scanResult());
  await page.getByRole("tab", { name: /Software/ }).click();
  await page.getByLabel("Select 7-Zip").check();
  await page.getByRole("button", { name: "Install selected (1)" }).click();
  await page.getByRole("button", { name: "Cancel installation" }).click();
  await expect
    .poll(async () => (await backend.calls()).some((call) => call.cmd === "cancel_job"))
    .toBe(true);

  await backend.emit("item-finished", {
    id: "winget:7zip.7zip",
    status: "cancelled",
    error: { code: "cancelled" },
  });
  await backend.completeInstall({
    results: [
      { id: "winget:7zip.7zip", status: "cancelled", error: { code: "cancelled" } },
    ],
    rebootRequired: false,
    safety: null,
  });
  await expect(page.getByRole("button", { name: "Install selected" })).toBeVisible();
  await expect(page.getByText("Cancelled", { exact: true })).toBeVisible();
});

test("auto-updates eligible winget programs after a startup scan when enabled", async ({
  page,
}) => {
  await openApp(page, {
    settings: {
      autoScan: true,
      autoUpdateSoftware: true,
      autoUpdateSelected: ["winget:7zip.7zip"],
    },
  });
  const backend = await mock(page);

  await expect
    .poll(async () => (await backend.calls()).some((call) => call.cmd === "check_updates"))
    .toBe(true);
  await backend.completeScan(scanResult());
  await expect
    .poll(async () => (await backend.calls()).some((call) => call.cmd === "install_items"))
    .toBe(true);
  const installCall = (await backend.calls()).find((call) => call.cmd === "install_items");
  // The driver is never installed automatically.
  expect(installCall?.args.ids).toEqual(["winget:7zip.7zip"]);

  await backend.completeInstall({
    results: [{ id: "winget:7zip.7zip", status: "done", error: null }],
    rebootRequired: false,
    safety: null,
  });
  await expect(page.getByText(/Updated: 1/)).toBeVisible();
});

test("settings dialog edits settings, copies/imports JSON, traps focus and restores it on close", async ({
  page,
}) => {
  await openApp(page);
  const backend = await mock(page);

  const settingsButton = page.getByRole("button", { name: "Settings" });
  await settingsButton.click();
  const dialog = page.getByRole("dialog");
  await expect(dialog).toBeVisible();
  await expect(page.getByText(/Background checks run while Drivyn is running/)).toBeVisible();

  // Regression: a disabled toggle must keep its native checkbox invisible (no naked checkbox on
  // top of the switch when autostart is off).
  const minimizedToggle = page.getByLabel("Start minimized to the tray");
  await expect(minimizedToggle).toBeDisabled();
  expect(await minimizedToggle.evaluate((element) => getComputedStyle(element).opacity)).toBe("0");

  await page.getByLabel("Microsoft Update Catalog").click();
  await expect
    .poll(async () => {
      const calls = await backend.calls();
      const saved = calls.filter((call) => call.cmd === "save_settings").at(-1);
      return (saved?.args.settings as { sources?: { catalog?: boolean } } | undefined)?.sources
        ?.catalog;
    })
    .toBe(false);

  await page.getByLabel("Install program updates automatically").click();
  await expect(page.getByText(/When none is selected/)).toBeVisible();
  await page.getByLabel("Backups to keep").selectOption("5");
  await expect
    .poll(async () => {
      const calls = await backend.calls();
      const saved = calls.filter((call) => call.cmd === "save_settings").at(-1);
      return (saved?.args.settings as { backupRetention?: number } | undefined)
        ?.backupRetention;
    })
    .toBe(5);

  await page.getByRole("button", { name: "Copy settings" }).click();
  await expect
    .poll(async () => (await backend.calls()).some((call) => call.cmd === "copy_to_clipboard"))
    .toBe(true);
  await expect(page.getByText("Settings copied to clipboard.")).toBeVisible();

  await page.getByRole("button", { name: "Import settings" }).click();
  const textarea = page.getByLabel("Settings JSON");
  await textarea.fill("not json");
  await page.getByRole("button", { name: "Apply" }).click();
  await expect(page.getByRole("alert")).toHaveText("That is not valid Drivyn settings JSON.");
  await textarea.fill('{"theme":"dark","backupRetention":10}');
  await page.getByRole("button", { name: "Apply" }).click();
  await expect(page.getByText("Settings imported.")).toBeVisible();
  await expect(page.getByRole("dialog")).toBeVisible();

  // Tab repeatedly: focus must stay inside the dialog.
  for (let index = 0; index < 25; index += 1) {
    await page.keyboard.press("Tab");
    const inside = await page.evaluate(() => {
      const active = document.activeElement;
      const dialogElement = document.querySelector('[role="dialog"]');
      return Boolean(active && dialogElement && dialogElement.contains(active));
    });
    expect(inside).toBe(true);
  }

  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog")).toBeHidden();
  await expect(settingsButton).toBeFocused();
});

test("driver backups expand a snapshot and restore one driver or all drivers", async ({
  page,
}) => {
  await openApp(page, {
    backups: [{ name: "20261227-181332", driverCount: 2, sizeBytes: 2048 }],
    backupDrivers: [
      {
        inf: "oem12.inf",
        name: "Realtek PCIe GbE Family Controller",
        provider: "Realtek Semiconductor Corp.",
        version: "10.79.50.1003",
        date: "2026-11-07",
        class: "Net",
        hardwareIds: [String.raw`PCI\VEN_10EC&DEV_8168`],
      },
    ],
  });
  const backend = await mock(page);

  await page.getByRole("button", { name: "Driver backups" }).click();
  await expect(page.getByText("Up to 3 are kept.")).toBeVisible();
  await page.getByRole("button", { name: "Show drivers" }).click();
  await expect(page.getByText("Realtek PCIe GbE Family Controller")).toBeVisible();
  await expect(page.getByText("oem12.inf")).toBeVisible();

  await page.getByRole("button", { name: "Restore", exact: true }).click();
  await page.getByRole("button", { name: "Restore this driver" }).click();
  await expect
    .poll(async () => {
      const calls = (await backend.calls()).filter((call) => call.cmd === "restore_driver_backup");
      return calls.at(-1)?.args;
    })
    .toEqual({ name: "20261227-181332", inf: "oem12.inf" });
  await expect(page.getByText(/Driver “Realtek PCIe GbE Family Controller” was restored/)).toBeVisible();

  await page.getByRole("button", { name: "Restore all" }).click();
  await page.getByRole("button", { name: "Restore all now" }).click();
  await expect
    .poll(async () => {
      const calls = (await backend.calls()).filter((call) => call.cmd === "restore_driver_backup");
      return calls.at(-1)?.args;
    })
    .toEqual({ name: "20261227-181332", inf: null });
});

test("migrates legacy localStorage settings once into the Rust settings store", async ({
  page,
}) => {
  await openApp(page, {
    settings: { autoScan: true },
    legacyLocalStorage: {
      "drivyn.theme": "dark",
      "drivyn.lang": "en",
      "drivyn.autoScan": "off",
      "drivyn.backgroundIntervalHours": "12",
      "drivyn.ignoredUpdates": JSON.stringify([
        { id: "winget:7zip.7zip", name: "7-Zip", version: "26.06" },
      ]),
    },
  });
  const backend = await mock(page);

  await expect
    .poll(async () => (await backend.calls()).some((call) => call.cmd === "save_settings"))
    .toBe(true);
  const saved = (await backend.calls()).find((call) => call.cmd === "save_settings")?.args
    .settings as Record<string, unknown>;
  expect(saved.theme).toBe("dark");
  expect(saved.language).toBe("en");
  expect(saved.autoScan).toBe(false);
  expect(saved.backgroundIntervalHours).toBe(12);
  expect(saved.ignored).toEqual([{ id: "winget:7zip.7zip", name: "7-Zip", version: "26.06" }]);

  await expect
    .poll(async () => page.evaluate(() => document.documentElement.dataset.theme))
    .toBe("dark");
  const storage = await page.evaluate(() => ({
    legacy: localStorage.getItem("drivyn.theme"),
    interval: localStorage.getItem("drivyn.backgroundIntervalHours"),
    marker: localStorage.getItem("drivyn.settingsMigrated"),
  }));
  expect(storage.legacy).toBeNull();
  expect(storage.interval).toBeNull();
  expect(storage.marker).toBe("1");
  // autoScan was migrated to off, so no startup scan was triggered.
  expect((await backend.calls()).some((call) => call.cmd === "check_updates")).toBe(false);
});

test("consumes a pending notification click and checks for a Drivyn update", async ({ page }) => {
  await openApp(page, { pendingNotificationAction: "updater" });
  const backend = await mock(page);
  await expect
    .poll(async () =>
      (await backend.calls()).some((call) => call.cmd === "plugin:updater|check"),
    )
    .toBe(true);
  await expect
    .poll(async () =>
      (await backend.calls()).some((call) => call.cmd === "take_pending_notification_action"),
    )
    .toBe(true);
});

test("has no serious or critical accessibility violations on the main screen and settings", async ({
  page,
}) => {
  await openApp(page, { settings: { autoScan: true } });
  const backend = await mock(page);
  await backend.completeScan(scanResult());
  await expect(page.getByRole("button", { name: "Check for updates" })).toBeVisible();
  await expect(page.getByText("NVIDIA GeForce RTX 4070")).toBeVisible();

  const mainResults = await new AxeBuilder({ page }).withTags(["wcag2a", "wcag2aa"]).analyze();
  const seriousMain = mainResults.violations.filter(
    (violation) => violation.impact === "serious" || violation.impact === "critical",
  );
  expect(
    seriousMain.map((violation) => ({
      id: violation.id,
      nodes: violation.nodes.map(
        (node) => `${node.target.join(" ")}: ${node.failureSummary ?? ""}`,
      ),
    })),
  ).toEqual([]);

  await page.getByRole("button", { name: "Settings" }).click();
  await expect(page.getByRole("dialog")).toBeVisible();
  const dialogResults = await new AxeBuilder({ page }).withTags(["wcag2a", "wcag2aa"]).analyze();
  const seriousDialog = dialogResults.violations.filter(
    (violation) => violation.impact === "serious" || violation.impact === "critical",
  );
  expect(
    seriousDialog.map((violation) => ({
      id: violation.id,
      nodes: violation.nodes.map((node) => node.target.join(" ")),
    })),
  ).toEqual([]);
});
