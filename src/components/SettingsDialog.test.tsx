import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import i18n from "../i18n";
import { DEFAULT_SETTINGS, normalizeSettings, type Settings } from "../lib/settings";
import type { UpdateItem } from "../lib/ipc";
import { SettingsDialog, type SettingsDialogProps } from "./SettingsDialog";

const { copyToClipboard } = vi.hoisted(() => ({
  copyToClipboard: vi.fn((_text: string) => Promise.resolve()),
}));
vi.mock("../lib/ipc", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../lib/ipc")>();
  return { ...actual, copyToClipboard };
});

function settingsWith(overrides: Partial<Settings> = {}): Settings {
  return normalizeSettings({ ...DEFAULT_SETTINGS, ...overrides });
}

const SOFTWARE_ITEM: UpdateItem = {
  id: "winget:Vendor.App",
  kind: "software",
  source: "winget",
  category: "software",
  name: "Vendor App",
  publisher: "Vendor",
  installedVersion: "1.0",
  availableVersion: "2.0",
  releaseDate: null,
  sizeBytes: null,
  detailsUrl: null,
  installKind: { type: "winget" },
};

function renderDialog(overrides: Partial<SettingsDialogProps> = {}) {
  const props: SettingsDialogProps = {
    open: true,
    settings: settingsWith({
      ignored: [{ id: "winget:EpicGames.EpicGamesLauncher", name: "Epic Games Launcher", version: "1.3.210.0" }],
    }),
    autostart: false,
    softwareItems: [SOFTWARE_ITEM],
    onSettingsChange: vi.fn(),
    onReplaceSettings: vi.fn(),
    onAutostartChange: vi.fn(),
    onClose: vi.fn(),
    ...overrides,
  };
  const view = render(<SettingsDialog {...props} />);
  return { ...props, container: view.container, rerender: view.rerender };
}

describe("SettingsDialog", () => {
  beforeEach(async () => {
    await i18n.changeLanguage("en");
    copyToClipboard.mockClear();
  });

  afterEach(() => {
    cleanup();
  });

  it("groups settings into cards with switches, sources and backups", () => {
    renderDialog();
    expect(screen.getByText("Appearance")).toBeInTheDocument();
    expect(screen.getByText("Updates and startup")).toBeInTheDocument();
    expect(screen.getByText("Update sources")).toBeInTheDocument();
    expect(screen.getByText("Automatic program updates")).toBeInTheDocument();
    expect(screen.getByText("Driver backups")).toBeInTheDocument();
    expect(screen.getByText("Ignored updates")).toBeInTheDocument();
    expect(screen.getByText("Epic Games Launcher")).toBeInTheDocument();
    expect(
      screen.getByText(/Background checks run while Drivyn is running in the notification area/),
    ).toBeInTheDocument();

    // autoScan, autoAppUpdates, backgroundChecks, autostart, startMinimized,
    // autoUpdateSoftware + 6 sources.
    const switches = screen.getAllByRole("switch");
    expect(switches).toHaveLength(12);
    expect(switches[0]).toBeChecked();
    expect(screen.getByLabelText("Start minimized to the tray")).toBeDisabled();
    expect(screen.getByLabelText("Check interval")).toHaveValue("3");
    expect(screen.getByLabelText("Backups to keep")).toHaveValue("3");
  });

  it("reports setting changes through onSettingsChange", async () => {
    const user = userEvent.setup();
    const onSettingsChange = vi.fn();
    const onAutostartChange = vi.fn();
    renderDialog({ onSettingsChange, onAutostartChange });

    fireEvent.click(screen.getByRole("radio", { name: "Dark" }));
    expect(onSettingsChange).toHaveBeenCalledWith({ theme: "dark" });

    // Clicking the visible switch track (not just the hidden input) must toggle it.
    const input = screen.getByLabelText("Check for updates when Drivyn starts");
    const track = input.nextElementSibling as HTMLElement;
    await user.click(track);
    expect(onSettingsChange).toHaveBeenCalledWith({ autoScan: false });

    fireEvent.change(screen.getByLabelText("Check interval"), { target: { value: "12" } });
    expect(onSettingsChange).toHaveBeenCalledWith({ backgroundIntervalHours: 12 });

    await user.click(screen.getByLabelText("Microsoft Update Catalog"));
    expect(onSettingsChange).toHaveBeenCalledWith({
      sources: { ...DEFAULT_SETTINGS.sources, catalog: false },
    });

    fireEvent.change(screen.getByLabelText("Backups to keep"), { target: { value: "5" } });
    expect(onSettingsChange).toHaveBeenCalledWith({ backupRetention: 5 });

    await user.click(screen.getByLabelText("Start Drivyn when I sign in to Windows"));
    expect(onAutostartChange).toHaveBeenCalledWith(true);

    await user.click(screen.getByRole("button", { name: "Show again" }));
    expect(onSettingsChange).toHaveBeenCalledWith({ ignored: [] });
  });

  it("shows the program allowlist only when automatic updates are enabled", async () => {
    const user = userEvent.setup();
    const onSettingsChange = vi.fn();
    const { rerender, ...props } = renderDialog({ onSettingsChange });
    expect(screen.queryByLabelText("Update Vendor App automatically")).not.toBeInTheDocument();

    rerender(
      <SettingsDialog
        {...props}
        settings={settingsWith({ autoUpdateSoftware: true })}
        onSettingsChange={onSettingsChange}
      />,
    );
    const checkbox = screen.getByLabelText("Update Vendor App automatically");
    expect(checkbox).not.toBeChecked();
    await user.click(checkbox);
    expect(onSettingsChange).toHaveBeenCalledWith({ autoUpdateSelected: ["winget:Vendor.App"] });
  });

  it("copies settings as JSON and imports valid settings", async () => {
    const user = userEvent.setup();
    const onReplaceSettings = vi.fn();
    const { container } = renderDialog({ onReplaceSettings });

    await user.click(screen.getByRole("button", { name: "Copy settings" }));
    expect(copyToClipboard).toHaveBeenCalledWith(expect.stringContaining('"backupRetention": 3'));
    expect(screen.getByText("Settings copied to clipboard.")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Import settings" }));
    const textarea = screen.getByLabelText("Settings JSON");
    // Invalid JSON is rejected with an inline error.
    fireEvent.change(textarea, { target: { value: "not json" } });
    await user.click(screen.getByRole("button", { name: "Apply" }));
    expect(screen.getByRole("alert")).toHaveTextContent("That is not valid Drivyn settings JSON.");
    expect(onReplaceSettings).not.toHaveBeenCalled();

    fireEvent.change(textarea, { target: { value: '{"theme":"light","backupRetention":5}' } });
    await user.click(screen.getByRole("button", { name: "Apply" }));
    expect(onReplaceSettings).toHaveBeenCalledWith({ theme: "light", backupRetention: 5 });
    expect(screen.getByText("Settings imported.")).toBeInTheDocument();
    expect(container.querySelector('textarea[aria-label="Settings JSON"]')).toBeNull();
  });
});
