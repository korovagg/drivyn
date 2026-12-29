import { beforeEach, describe, expect, it } from "vitest";

import {
  addIgnoredUpdate,
  applyLegacySettings,
  BACKGROUND_INTERVAL_OPTIONS,
  BACKUP_RETENTION_OPTIONS,
  DEFAULT_BACKGROUND_INTERVAL_HOURS,
  DEFAULT_SETTINGS,
  eligibleAutoUpdateIds,
  filterIgnoredUpdates,
  ignoredKey,
  isUpdateIgnored,
  normalizeSettings,
  parseIgnoredUpdates,
  parseSettingsImport,
  removeIgnoredUpdate,
} from "./settings";
import type { UpdateItem } from "./ipc";

function item(id: string, version: string): UpdateItem {
  return {
    id,
    kind: "software",
    source: "winget",
    category: "software",
    name: id,
    installedVersion: "1.0",
    availableVersion: version,
    releaseDate: null,
    sizeBytes: null,
    detailsUrl: null,
    installKind: { type: "winget" },
  };
}

describe("defaults and normalization", () => {
  it("has sane defaults", () => {
    expect(DEFAULT_SETTINGS.language).toBe("auto");
    expect(DEFAULT_SETTINGS.theme).toBe("system");
    expect(DEFAULT_SETTINGS.autoScan).toBe(true);
    expect(DEFAULT_SETTINGS.autoAppUpdates).toBe(true);
    expect(DEFAULT_SETTINGS.backgroundChecks).toBe(true);
    expect(DEFAULT_SETTINGS.backgroundIntervalHours).toBe(3);
    expect(DEFAULT_SETTINGS.startMinimized).toBe(true);
    expect(DEFAULT_SETTINGS.autoUpdateSoftware).toBe(false);
    expect(DEFAULT_SETTINGS.autoUpdateSelected).toEqual([]);
    expect(Object.values(DEFAULT_SETTINGS.sources).every(Boolean)).toBe(true);
    expect(DEFAULT_SETTINGS.backupRetention).toBe(3);
    expect(DEFAULT_SETTINGS.ignored).toEqual([]);
  });

  it("validates intervals, backup retention, sources and selected ids", () => {
    expect(BACKGROUND_INTERVAL_OPTIONS).toEqual([1, 3, 6, 12, 24]);
    expect(DEFAULT_BACKGROUND_INTERVAL_HOURS).toBe(3);
    expect(BACKUP_RETENTION_OPTIONS).toEqual([1, 3, 5, 10]);
    const settings = normalizeSettings({
      backgroundIntervalHours: 7,
      backupRetention: 42,
      language: "de-DE",
      theme: "neon",
      autoUpdateSelected: [" winget:A ", "winget:A", "", "winget:B"],
      sources: { catalog: false },
      ignored: [
        { id: "winget:A", version: "2.0" },
        { id: "winget:A", name: "A", version: "2.0" },
        { id: "", version: "1.0" },
      ],
    });
    expect(settings.language).toBe("de");
    expect(settings.theme).toBe("system");
    expect(settings.backgroundIntervalHours).toBe(3);
    expect(settings.backupRetention).toBe(3);
    expect(settings.autoUpdateSelected).toEqual(["winget:A", "winget:B"]);
    expect(settings.sources.catalog).toBe(false);
    expect(settings.sources.windows_update).toBe(true);
    expect(settings.ignored).toEqual([{ id: "winget:A", name: "winget:A", version: "2.0" }]);
  });

  it("tolerates completely invalid input", () => {
    expect(normalizeSettings(null)).toEqual(DEFAULT_SETTINGS);
    expect(normalizeSettings("garbage")).toEqual(DEFAULT_SETTINGS);
    expect(normalizeSettings({})).toEqual(DEFAULT_SETTINGS);
  });
});

describe("ignored updates", () => {
  it("parses valid entries and drops invalid or duplicate ones", () => {
    const raw = JSON.stringify([
      { id: "winget:A", name: "App A", version: "2.0" },
      { id: "winget:A", name: "App A", version: "2.0" },
      { id: "winget:B", name: "App B" },
      "nonsense",
      null,
      { id: 5, name: "X", version: "1" },
    ]);
    expect(parseIgnoredUpdates(raw)).toEqual([{ id: "winget:A", name: "App A", version: "2.0" }]);
    expect(parseIgnoredUpdates(null)).toEqual([]);
    expect(parseIgnoredUpdates("not json")).toEqual([]);
    expect(parseIgnoredUpdates('{"not":"array"}')).toEqual([]);
  });

  it("matches by id and version, so a newer version is offered again", () => {
    const list = [{ id: "winget:A", name: "App A", version: "2.0" }];
    expect(isUpdateIgnored(list, "winget:A", "2.0")).toBe(true);
    expect(isUpdateIgnored(list, "winget:A", "2.1")).toBe(false);
    expect(isUpdateIgnored(list, "winget:B", "2.0")).toBe(false);
    expect(ignoredKey("winget:A", "2.0")).toBe("winget:A@2.0");
  });

  it("adds once and removes entries", () => {
    const entry = { id: "winget:A", name: "App A", version: "2.0" };
    const once = addIgnoredUpdate([], entry);
    expect(once).toEqual([entry]);
    expect(addIgnoredUpdate(once, entry)).toBe(once);
    expect(removeIgnoredUpdate(once, entry)).toEqual([]);
  });

  it("filters ignored updates out of the active list", () => {
    const items = [
      { id: "winget:A", availableVersion: "2.0" },
      { id: "winget:B", availableVersion: "3.0" },
      { id: "winget:A", availableVersion: "2.1" },
    ];
    const ignored = [{ id: "winget:A", name: "App A", version: "2.0" }];
    expect(filterIgnoredUpdates(items, ignored)).toEqual([
      { id: "winget:B", availableVersion: "3.0" },
      { id: "winget:A", availableVersion: "2.1" },
    ]);
    expect(filterIgnoredUpdates(items, [])).toBe(items);
  });
});

describe("legacy localStorage migration", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("maps old localStorage values over base settings", () => {
    localStorage.setItem("drivyn.lang", "ru");
    localStorage.setItem("drivyn.theme", "dark");
    localStorage.setItem("drivyn.autoScan", "off");
    localStorage.setItem("drivyn.backgroundChecks", "off");
    localStorage.setItem("drivyn.backgroundIntervalHours", "12");
    localStorage.setItem("drivyn.startMinimized", "off");
    localStorage.setItem(
      "drivyn.ignoredUpdates",
      JSON.stringify([{ id: "winget:A", name: "App A", version: "2.0" }]),
    );
    const { settings, hadLegacy } = applyLegacySettings(DEFAULT_SETTINGS);
    expect(hadLegacy).toBe(true);
    expect(settings.language).toBe("ru");
    expect(settings.theme).toBe("dark");
    expect(settings.autoScan).toBe(false);
    expect(settings.backgroundChecks).toBe(false);
    expect(settings.backgroundIntervalHours).toBe(12);
    expect(settings.startMinimized).toBe(false);
    expect(settings.ignored).toEqual([{ id: "winget:A", name: "App A", version: "2.0" }]);
  });

  it("reports no legacy data when storage is empty", () => {
    const { settings, hadLegacy } = applyLegacySettings(DEFAULT_SETTINGS);
    expect(hadLegacy).toBe(false);
    expect(settings).toEqual(DEFAULT_SETTINGS);
  });
});

describe("automatic update selection", () => {
  it("selects only winget programs when enabled and respects ignored and allowlist", () => {
    const items = [item("winget:A", "2.0"), item("winget:B", "3.0")];
    const settings = normalizeSettings({
      autoUpdateSoftware: true,
      ignored: [{ id: "winget:A", version: "2.0" }],
    });
    expect(eligibleAutoUpdateIds(items, settings)).toEqual(["winget:B"]);
    expect(eligibleAutoUpdateIds(items, normalizeSettings({ autoUpdateSoftware: false }))).toEqual(
      [],
    );
    expect(
      eligibleAutoUpdateIds(
        items,
        normalizeSettings({ autoUpdateSoftware: true, autoUpdateSelected: ["winget:A"] }),
      ),
    ).toEqual(["winget:A"]);
  });
});

describe("settings import validation", () => {
  it("accepts Drivyn settings objects and rejects everything else", () => {
    expect(parseSettingsImport('{"theme":"dark"}')).toEqual({ theme: "dark" });
    expect(parseSettingsImport('{"sources":{"winget":false}}')).toEqual({
      sources: { winget: false },
    });
    expect(parseSettingsImport("not json")).toBeNull();
    expect(parseSettingsImport("[]")).toBeNull();
    expect(parseSettingsImport('{"unrelated":true}')).toBeNull();
    expect(parseSettingsImport('{"sources":"bad"}')).toBeNull();
    expect(parseSettingsImport('{"ignored":"bad"}')).toBeNull();
  });
});
