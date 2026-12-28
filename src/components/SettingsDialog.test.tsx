import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import i18n from "../i18n";
import { SettingsDialog } from "./SettingsDialog";

function renderDialog(overrides: Partial<Parameters<typeof SettingsDialog>[0]> = {}) {
  const props: Parameters<typeof SettingsDialog>[0] = {
    open: true,
    theme: "system",
    language: "auto",
    autoScan: true,
    autoAppUpdates: true,
    backgroundChecks: true,
    backgroundIntervalHours: 3,
    autostart: false,
    startMinimized: true,
    ignoredUpdates: [{ id: "winget:EpicGames.EpicGamesLauncher", name: "Epic Games Launcher", version: "1.3.210.0" }],
    onThemeChange: vi.fn(),
    onLanguageChange: vi.fn(),
    onAutoScanChange: vi.fn(),
    onAutoAppUpdatesChange: vi.fn(),
    onBackgroundChecksChange: vi.fn(),
    onBackgroundIntervalChange: vi.fn(),
    onAutostartChange: vi.fn(),
    onStartMinimizedChange: vi.fn(),
    onRestoreIgnored: vi.fn(),
    onClearIgnored: vi.fn(),
    onClose: vi.fn(),
    ...overrides,
  };
  const view = render(<SettingsDialog {...props} />);
  return { ...props, container: view.container };
}

describe("SettingsDialog", () => {
  beforeEach(async () => {
    await i18n.changeLanguage("en");
  });

  afterEach(() => {
    cleanup();
  });

  it("groups settings into appearance, updates/startup and ignored cards with switches", () => {
    renderDialog();
    expect(screen.getByText("Appearance")).toBeInTheDocument();
    expect(screen.getByText("Updates and startup")).toBeInTheDocument();
    expect(screen.getByText("Ignored updates")).toBeInTheDocument();
    expect(screen.getByText("Epic Games Launcher")).toBeInTheDocument();

    const switches = screen.getAllByRole("switch");
    expect(switches).toHaveLength(5);
    expect(switches[0]).toBeChecked();
    expect(screen.getByLabelText("Start minimized to the tray")).toBeDisabled();
    expect(screen.getByLabelText("Check interval")).toHaveValue("3");
  });

  it("calls handlers for switches, theme segments and interval changes", async () => {
    const user = userEvent.setup();
    const onThemeChange = vi.fn();
    const onAutoScanChange = vi.fn();
    const onBackgroundIntervalChange = vi.fn();
    renderDialog({ onThemeChange, onAutoScanChange, onBackgroundIntervalChange });

    fireEvent.click(screen.getByRole("radio", { name: "Dark" }));
    expect(onThemeChange).toHaveBeenCalledWith("dark");

    // Clicking the visible switch track (not just the hidden input) must toggle it.
    const input = screen.getByLabelText("Check for updates when Drivyn starts");
    const track = input.nextElementSibling as HTMLElement;
    await user.click(track);
    expect(onAutoScanChange).toHaveBeenCalledWith(false);

    fireEvent.change(screen.getByLabelText("Check interval"), { target: { value: "12" } });
    expect(onBackgroundIntervalChange).toHaveBeenCalledWith(12);
  });
});
