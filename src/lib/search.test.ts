import { describe, expect, it } from "vitest";

import { matchesQuery } from "./search";

describe("matchesQuery", () => {
  const fields = ["NVIDIA GeForce GTX 1060 6GB", "582.78", "nvidia", "Graphics"];

  it("matches everything when the query is empty", () => {
    expect(matchesQuery(fields, "")).toBe(true);
    expect(matchesQuery(fields, "   ")).toBe(true);
    expect(matchesQuery([null, undefined], "")).toBe(true);
  });

  it("matches by name case-insensitively", () => {
    expect(matchesQuery(fields, "gtx 1060")).toBe(true);
    expect(matchesQuery(fields, "NVIDIA")).toBe(true);
    expect(matchesQuery(fields, "  geForce  ")).toBe(true);
  });

  it("matches versions, sources and categories", () => {
    expect(matchesQuery(fields, "582.78")).toBe(true);
    expect(matchesQuery(fields, "nvidia")).toBe(true);
    expect(matchesQuery(fields, "graphics")).toBe(true);
  });

  it("is case-insensitive for Cyrillic text", () => {
    expect(matchesQuery(["Яндекс Браузер", "Программа"], "ЯНДЕКС")).toBe(true);
    expect(matchesQuery(["Realtek High Definition Audio", "Звук"], "звук")).toBe(true);
  });

  it("returns false when nothing matches and ignores empty fields", () => {
    expect(matchesQuery(fields, "realtek")).toBe(false);
    expect(matchesQuery([null, undefined, "Realtek"], "realtek")).toBe(true);
    expect(matchesQuery([null, undefined], "realtek")).toBe(false);
  });
});
