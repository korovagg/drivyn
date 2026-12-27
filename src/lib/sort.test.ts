import { describe, expect, it } from "vitest";

import { compareVersions, nextSort, sortItems, type SortableItem } from "./sort";

const items: SortableItem[] = [
  { name: "Zeta", installedVersion: "1.9", availableVersion: "1.10" },
  { name: "alpha", installedVersion: null, availableVersion: "2.0" },
  { name: "Beta", installedVersion: "10.0.0", availableVersion: "10.0.1" },
];

describe("compareVersions", () => {
  it("compares dotted versions numerically", () => {
    expect(compareVersions("1.10", "1.9")).toBeGreaterThan(0);
    expect(compareVersions("10.0.0", "9.99.99")).toBeGreaterThan(0);
    expect(compareVersions("8.11.26.148", "8.11.26.148")).toBe(0);
    expect(compareVersions("582.78", "621.47")).toBeLessThan(0);
  });

  it("sorts missing versions first in ascending order", () => {
    expect(compareVersions(null, "1.0")).toBeLessThan(0);
    expect(compareVersions("1.0", null)).toBeGreaterThan(0);
    expect(compareVersions(null, null)).toBe(0);
  });

  it("falls back to natural comparison for non-numeric text", () => {
    expect(compareVersions("unknown", "1.0")).toBeGreaterThan(0);
    expect(compareVersions("a2", "a10")).toBeLessThan(0);
  });
});

describe("sortItems", () => {
  it("returns the original array when no sort is set", () => {
    expect(sortItems(items, null)).toBe(items);
  });

  it("sorts by name case-insensitively and keeps the input untouched", () => {
    const sorted = sortItems(items, { key: "name", direction: "asc" });
    expect(sorted.map((item) => item.name)).toEqual(["alpha", "Beta", "Zeta"]);
    expect(items.map((item) => item.name)).toEqual(["Zeta", "alpha", "Beta"]);
  });

  it("sorts by versions numerically in both directions", () => {
    expect(
      sortItems(items, { key: "available", direction: "desc" }).map((item) => item.availableVersion),
    ).toEqual(["10.0.1", "2.0", "1.10"]);
    expect(
      sortItems(items, { key: "installed", direction: "asc" }).map((item) => item.installedVersion),
    ).toEqual([null, "1.9", "10.0.0"]);
  });

  it("toggles direction for the same column and starts ascending for a new one", () => {
    expect(nextSort(null, "name")).toEqual({ key: "name", direction: "asc" });
    expect(nextSort({ key: "name", direction: "asc" }, "name")).toEqual({
      key: "name",
      direction: "desc",
    });
    expect(nextSort({ key: "name", direction: "desc" }, "available")).toEqual({
      key: "available",
      direction: "asc",
    });
  });
});
