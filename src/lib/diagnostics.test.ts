import { describe, expect, it } from "vitest";

import { DIAGNOSTICS_LOG_LINES, buildDiagnostics } from "./diagnostics";

describe("buildDiagnostics", () => {
  it("includes version, language, platform and only the recent log tail", () => {
    const logs = Array.from({ length: DIAGNOSTICS_LOG_LINES + 10 }, (_, index) => `line ${index}`);
    const text = buildDiagnostics({
      appVersion: "0.2.0",
      language: "ru",
      platform: "Windows",
      logs,
    });
    expect(text).toContain("Drivyn 0.2.0");
    expect(text).toContain("Language: ru");
    expect(text).toContain("Platform: Windows");
    expect(text).toContain(`--- Last ${DIAGNOSTICS_LOG_LINES} log line(s) ---`);
    expect(text).not.toContain("line 0\n");
    expect(text).toContain(`line ${DIAGNOSTICS_LOG_LINES + 9}`);
  });
});
