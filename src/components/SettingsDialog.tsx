import { useEffect, useRef } from "react";
import { useTranslation } from "react-i18next";

import { SUPPORTED_LANGUAGES, normalizeLanguageSetting, type LanguageSetting } from "../i18n";
import type { ThemeSetting } from "../theme";

interface SettingsDialogProps {
  open: boolean;
  theme: ThemeSetting;
  language: LanguageSetting;
  onThemeChange: (theme: ThemeSetting) => void;
  onLanguageChange: (language: LanguageSetting) => void;
  onClose: () => void;
}

const THEMES: ThemeSetting[] = ["system", "light", "dark"];

/** Modal settings dialog with the theme and language choices (applied immediately). */
export function SettingsDialog({
  open,
  theme,
  language,
  onThemeChange,
  onLanguageChange,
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

  return (
    <div
      className="modal-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) {
          onClose();
        }
      }}
    >
      <div className="modal" role="dialog" aria-modal="true" aria-labelledby="settings-title">
        <div className="modal-head">
          <h2 id="settings-title">{t("settings.title")}</h2>
          <button
            ref={closeRef}
            type="button"
            className="modal-close"
            onClick={onClose}
            aria-label={t("settings.close")}
            title={t("settings.close")}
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
          <p className="setting-hint">{t("settings.themeHint")}</p>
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
          <p className="setting-hint">{t("settings.languageHint")}</p>
        </section>
      </div>
    </div>
  );
}
