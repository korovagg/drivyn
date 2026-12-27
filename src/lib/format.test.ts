import { describe, expect, it } from "vitest";

import { formatBackupName, formatBytes, formatDate, formatTimestamp, safePercent } from "./format";

describe("formatBytes", () => {
  it("formats bytes, kilobytes, megabytes and gigabytes", () => {
    expect(formatBytes(0, "en")).toBe("0 B");
    expect(formatBytes(512, "en")).toBe("512 B");
    expect(formatBytes(1536, "en")).toBe("1.5 KB");
    expect(formatBytes(66_323_056, "en")).toBe("63.25 MB");
    expect(formatBytes(5 * 1024 ** 3, "en")).toBe("5 GB");
  });

  it("uses the locale number format", () => {
    expect(formatBytes(1536, "ru")).toBe("1,5 KB");
    expect(formatBytes(66_323_056, "ru")).toContain("63,25");
  });

  it("returns a dash for missing or invalid values", () => {
    expect(formatBytes(null, "en")).toBe("—");
    expect(formatBytes(undefined, "en")).toBe("—");
    expect(formatBytes(-1, "en")).toBe("—");
    expect(formatBytes(Number.NaN, "en")).toBe("—");
  });
});

describe("formatDate", () => {
  it("formats ISO dates in the requested locale", () => {
    expect(formatDate("2026-12-03", "en")).toBe("Dec 3, 2026");
    const ru = formatDate("2026-12-03", "ru");
    expect(ru).toContain("2026");
    expect(ru).toContain("дек");
    expect(ru).not.toBe("2026-12-03");
  });

  it("passes through non-ISO values and hides empty ones", () => {
    expect(formatDate(null, "en")).toBe("—");
    expect(formatDate("", "en")).toBe("—");
    expect(formatDate("soon", "en")).toBe("soon");
  });
});

describe("formatBackupName", () => {
  it("formats snapshot directory names and passes other values through", () => {
    expect(formatBackupName("20261227-181332")).toBe("2026-12-27 18:13:32");
    expect(formatBackupName("keep-me")).toBe("keep-me");
  });
});

describe("formatTimestamp", () => {
  it("formats an RFC 3339 timestamp and keeps unparseable values", () => {
    const formatted = formatTimestamp("2026-12-27T17:00:00Z", "en");
    expect(formatted).not.toBe("2026-12-27T17:00:00Z");
    expect(formatted.length).toBeGreaterThan(0);
    expect(formatTimestamp("not a date", "en")).toBe("not a date");
  });
});

describe("safePercent", () => {
  it("computes a clamped percentage when the total is known", () => {
    expect(safePercent(0, 200)).toBe(0);
    expect(safePercent(50, 200)).toBe(25);
    expect(safePercent(199, 200)).toBe(100);
    expect(safePercent(400, 200)).toBe(100);
  });

  it("returns null without a usable total", () => {
    expect(safePercent(50, null)).toBeNull();
    expect(safePercent(50, 0)).toBeNull();
    expect(safePercent(Number.NaN, 100)).toBeNull();
  });
});
