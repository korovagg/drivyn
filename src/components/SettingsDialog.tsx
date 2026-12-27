import { useEffect, useRef } from "react";
import { useTranslation } from "react-i18next";

import { SUPPORTED_LANGUAGES, normalizeLanguageSetting, type LanguageSetting } from "../i18n";
import {
  BACKGROUND_INTERVAL_OPTIONS,
  ignoredKey,
  type IgnoredUpdate,
} from "../lib/preferences";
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

/** Modal settings dialog: theme, language, startup checks and ignored updates. */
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

  if (!open) {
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
      className="modal-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) {
          onClose();
        }
      }}
    >
      <div className="modal settings-modal" role="dialog" aria-modal="true" aria-labelledby="settings-title">
        <div className="modal-head">
          <h2 id="settings-title">{t("settings.title")}</h2>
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

        <section className="setting-group">
          <div className="setting-label" id="settings-theme-label">
            {t("settings.theme")}
          </div>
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
        </section>

        <section className="setting-group">
          <label className="setting-label" htmlFor="settings-language">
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
        </section>

        <section className="setting-group">
          <label className="setting-toggle">
            <input
              type="checkbox"
              checked={autoScan}
              onChange={(event) => onAutoScanChange(event.target.checked)}
            />
            <span>{t("settings.autoScan")}</span>
          </label>
          <label className="setting-toggle setting-toggle-spaced">
            <input
              type="checkbox"
              checked={autoAppUpdates}
              onChange={(event) => onAutoAppUpdatesChange(event.target.checked)}
            />
            <span>{t("settings.autoAppUpdates")}</span>
          </label>
          <label className="setting-toggle setting-toggle-spaced">
            <input
              type="checkbox"
              checked={backgroundChecks}
              onChange={(event) => onBackgroundChecksChange(event.target.checked)}
            />
            <span>{t("settings.backgroundChecks")}</span>
          </label>
          <div className="setting-field setting-sub">
            <label className="setting-sublabel" htmlFor="settings-background-interval">
              {t("settings.backgroundInterval")}
            </label>
            <select
              id="settings-background-interval"
              className="settings-select"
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
          </div>
        </section>

        <section className="setting-group">
          <label className="setting-toggle">
            <input
              type="checkbox"
              checked={autostart}
              onChange={(event) => onAutostartChange(event.target.checked)}
            />
            <span>{t("settings.autostart")}</span>
          </label>
          <label className="setting-toggle setting-toggle-spaced">
            <input
              type="checkbox"
              checked={startMinimized}
              disabled={!autostart}
              onChange={(event) => onStartMinimizedChange(event.target.checked)}
            />
            <span>{t("settings.startMinimized")}</span>
          </label>
        </section>

        <section className="setting-group">
          <div className="setting-label">{t("settings.ignoredTitle")}</div>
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
                      className="btn btn-ghost btn-sm"
                      onClick={() => onRestoreIgnored(entry)}
                    >
                      {t("settings.showAgain")}
                    </button>
                  </li>
                ))}
              </ul>
              <button type="button" className="btn btn-ghost btn-sm" onClick={onClearIgnored}>
                {t("settings.clearIgnored")}
              </button>
            </>
          )}
        </section>
      </div>
    </div>
  );
}
