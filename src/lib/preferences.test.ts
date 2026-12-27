import { describe, expect, it } from "vitest";

import {
  addIgnoredUpdate,
  ignoredKey,
  isUpdateIgnored,
  normalizeAutoScan,
  normalizeBackgroundChecks,
  parseIgnoredUpdates,
  removeIgnoredUpdate,
} from "./preferences";

describe("startup scan setting", () => {
  it("defaults to on and only an explicit off disables it", () => {
    expect(normalizeAutoScan(null)).toBe(true);
    expect(normalizeAutoScan(undefined)).toBe(true);
    expect(normalizeAutoScan("on")).toBe(true);
    expect(normalizeAutoScan("whatever")).toBe(true);
    expect(normalizeAutoScan("off")).toBe(false);
  });

  it("background checks default to on and only an explicit off disables them", () => {
    expect(normalizeBackgroundChecks(null)).toBe(true);
    expect(normalizeBackgroundChecks("on")).toBe(true);
    expect(normalizeBackgroundChecks("off")).toBe(false);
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
});
