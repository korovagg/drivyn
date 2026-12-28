import { useEffect, useRef } from "react";
import { useTranslation } from "react-i18next";

import { SUPPORTED_LANGUAGES, normalizeLanguageSetting, type LanguageSetting } from "../i18n";
import {
  BACKGROUND_INTERVAL_OPTIONS,
  ignoredKey,
  type IgnoredUpdate,
} from "../lib/preferences";
import { usePresence } from "../lib/usePresence";
import type { ThemeSetting } from "../theme";

interface SettingsDialogProps {
  open: boolean;
  theme: ThemeSetting;
  language: LanguageSetting;
  autoScan: boolean;
  autoAppUpdates: boolean;
  backgroundChecks: boolean;
  backgroundIntervalHours: number;
  autostart: boolean;
  startMinimized: boolean;
  ignoredUpdates: IgnoredUpdate[];
  onThemeChange: (theme: ThemeSetting) => void;
  onLanguageChange: (language: LanguageSetting) => void;
  onAutoScanChange: (enabled: boolean) => void;
  onAutoAppUpdatesChange: (enabled: boolean) => void;
  onBackgroundChecksChange: (enabled: boolean) => void;
  onBackgroundIntervalChange: (hours: number) => void;
  onAutostartChange: (enabled: boolean) => void;
  onStartMinimizedChange: (enabled: boolean) => void;
  onRestoreIgnored: (entry: IgnoredUpdate) => void;
  onClearIgnored: () => void;
  onClose: () => void;
}

const THEMES: ThemeSetting[] = ["system", "light", "dark"];

function ToggleSwitch({
  id,
  checked,
  disabled = false,
  onChange,
}: {
  id: string;
  checked: boolean;
  disabled?: boolean;
  onChange: (checked: boolean) => void;
}) {
  return (
    <label className="toggle">
      <input
        id={id}
        type="checkbox"
        role="switch"
        checked={checked}
        disabled={disabled}
        onChange={(event) => onChange(event.target.checked)}
      />
      <span className="toggle-track" aria-hidden="true">
        <span className="toggle-thumb" />
      </span>
    </label>
  );
}

/** Modal settings dialog: appearance, updates and startup, ignored updates. */
export function SettingsDialog({
  open,
  theme,
  language,
  autoScan,
  autoAppUpdates,
  backgroundChecks,
  backgroundIntervalHours,
  autostart,
  startMinimized,
  ignoredUpdates,
  onThemeChange,
  onLanguageChange,
  onAutoScanChange,
  onAutoAppUpdatesChange,
  onBackgroundChecksChange,
  onBackgroundIntervalChange,
  onAutostartChange,
  onStartMinimizedChange,
  onRestoreIgnored,
  onClearIgnored,
  onClose,
}: SettingsDialogProps) {
  const { t } = useTranslation();
  const closeRef = useRef<HTMLButtonElement>(null);
  const { mounted, closing } = usePresence(open);

  useEffect(() => {
    if (!open) {
      return;
    }
    closeRef.current?.focus();
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, onClose]);

  if (!mounted) {
    return null;
  }

  const themeLabels: Record<ThemeSetting, string> = {
    system: t("settings.themeSystem"),
    light: t("settings.themeLight"),
    dark: t("settings.themeDark"),
  };

  const intervalLabels: Record<number, string> = {
    1: t("settings.backgroundInterval1"),
    3: t("settings.backgroundInterval3"),
    6: t("settings.backgroundInterval6"),
    12: t("settings.backgroundInterval12"),
    24: t("settings.backgroundInterval24"),
  };

  return (
    <div
      className={closing ? "modal-backdrop modal-closing" : "modal-backdrop"}
      onMouseDown={(event) => {
        if (event.target === event.currentTarget && !closing) {
          onClose();
        }
      }}
    >
      <div
        className="modal settings-modal"
        role="dialog"
        aria-modal="true"
        aria-labelledby="settings-title"
      >
        <div className="modal-head">
          <h2 id="settings-title">
            <span className="modal-title-icon" aria-hidden="true">
              <svg
                viewBox="0 0 24 24"
                width="17"
                height="17"
                fill="none"
                stroke="currentColor"
                strokeWidth="2"
                strokeLinecap="round"
                strokeLinejoin="round"
              >
                <circle cx="12" cy="12" r="3" />
                <path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z" />
              </svg>
            </span>
            {t("settings.title")}
          </h2>
          <button
            ref={closeRef}
            type="button"
            className="modal-close"
            onClick={onClose}
            aria-label={t("actions.close")}
            title={t("actions.close")}
          >
            ✕
          </button>
        </div>

        <div className="modal-body">
        <section className="settings-card" aria-labelledby="settings-appearance-title">
          <h3 className="settings-card-title" id="settings-appearance-title">
            {t("settings.groupAppearance")}
          </h3>
          <div className="setting-row">
            <span className="setting-row-label" id="settings-theme-label">
              {t("settings.theme")}
            </span>
            <div className="segmented" role="radiogroup" aria-labelledby="settings-theme-label">
              {THEMES.map((value) => (
                <button
                  key={value}
                  type="button"
                  role="radio"
                  aria-checked={theme === value}
                  className={theme === value ? "segment segment-active" : "segment"}
                  onClick={() => onThemeChange(value)}
                >
                  {themeLabels[value]}
                </button>
              ))}
            </div>
          </div>
          <div className="setting-row">
            <label className="setting-row-label" htmlFor="settings-language">
              {t("settings.language")}
            </label>
            <select
              id="settings-language"
              className="settings-select"
              value={language}
              onChange={(event) => onLanguageChange(normalizeLanguageSetting(event.target.value))}
            >
              <option value="auto">{t("settings.languageAuto")}</option>
              {SUPPORTED_LANGUAGES.map((item) => (
                <option key={item.code} value={item.code}>
                  {item.label}
                </option>
              ))}
            </select>
          </div>
        </section>

        <section className="settings-card" aria-labelledby="settings-updates-title">
          <h3 className="settings-card-title" id="settings-updates-title">
            {t("settings.groupUpdates")}
          </h3>
          <div className="setting-row">
            <label className="setting-row-label" htmlFor="settings-auto-scan">
              {t("settings.autoScan")}
            </label>
            <ToggleSwitch id="settings-auto-scan" checked={autoScan} onChange={onAutoScanChange} />
          </div>
          <div className="setting-row">
            <label className="setting-row-label" htmlFor="settings-auto-app-updates">
              {t("settings.autoAppUpdates")}
            </label>
            <ToggleSwitch
              id="settings-auto-app-updates"
              checked={autoAppUpdates}
              onChange={onAutoAppUpdatesChange}
            />
          </div>
          <div className="setting-row">
            <label className="setting-row-label" htmlFor="settings-background-toggle">
              {t("settings.backgroundChecks")}
            </label>
            <div className="setting-row-controls">
              <select
                id="settings-background-interval"
                className="settings-select settings-select-sm"
                aria-label={t("settings.backgroundInterval")}
                title={t("settings.backgroundInterval")}
                value={backgroundIntervalHours}
                disabled={!backgroundChecks}
                onChange={(event) => onBackgroundIntervalChange(Number(event.target.value))}
              >
                {BACKGROUND_INTERVAL_OPTIONS.map((hours) => (
                  <option key={hours} value={hours}>
                    {intervalLabels[hours]}
                  </option>
                ))}
              </select>
              <ToggleSwitch
                id="settings-background-toggle"
                checked={backgroundChecks}
                onChange={onBackgroundChecksChange}
              />
            </div>
          </div>
          <div className="setting-row">
            <label className="setting-row-label" htmlFor="settings-autostart">
              {t("settings.autostart")}
            </label>
            <ToggleSwitch id="settings-autostart" checked={autostart} onChange={onAutostartChange} />
          </div>
          <div className={`setting-row${autostart ? "" : " setting-row-disabled"}`}>
            <label className="setting-row-label" htmlFor="settings-start-minimized">
              {t("settings.startMinimized")}
            </label>
            <ToggleSwitch
              id="settings-start-minimized"
              checked={startMinimized}
              disabled={!autostart}
              onChange={onStartMinimizedChange}
            />
          </div>
        </section>

        <section className="settings-card" aria-labelledby="settings-ignored-title">
          <h3 className="settings-card-title" id="settings-ignored-title">
            {t("settings.ignoredTitle")}
          </h3>
          {ignoredUpdates.length === 0 ? (
            <p className="setting-text">{t("settings.ignoredEmpty")}</p>
          ) : (
            <>
              <ul className="ignored-list">
                {ignoredUpdates.map((entry) => (
                  <li key={ignoredKey(entry.id, entry.version)} className="ignored-row">
                    <span className="ignored-name">
                      {entry.name} <span className="muted">{entry.version}</span>
                    </span>
                    <button
                      type="button"
                      className="btn btn-secondary btn-sm"
                      onClick={() => onRestoreIgnored(entry)}
                    >
                      <svg
                        viewBox="0 0 24 24"
                        width="13"
                        height="13"
                        fill="none"
                        stroke="currentColor"
                        strokeWidth="2"
                        strokeLinecap="round"
                        strokeLinejoin="round"
                        aria-hidden="true"
                      >
                        <path d="M3 12a9 9 0 1 0 2.64-6.36" />
                        <path d="M3 4v6h6" />
                      </svg>
                      {t("settings.showAgain")}
                    </button>
                  </li>
                ))}
              </ul>
              <button
                type="button"
                className="btn btn-ghost btn-sm settings-clear"
                onClick={onClearIgnored}
              >
                {t("settings.clearIgnored")}
              </button>
            </>
          )}
        </section>
        </div>
      </div>
    </div>
  );
}
