import { useTranslation } from "react-i18next";

import {
  SUPPORTED_LANGUAGES,
  normalizeLanguageSetting,
  type LanguageSetting,
} from "../../i18n";
import type { UpdateItem } from "../../lib/ipc";
import {
  BACKUP_RETENTION_OPTIONS,
  BACKGROUND_INTERVAL_OPTIONS,
  ignoredKey,
  removeIgnoredUpdate,
  type IgnoredUpdate,
  type Settings,
  type SourceKey,
} from "../../lib/settings";
import type { ThemeSetting } from "../../theme";

const THEMES: ThemeSetting[] = ["system", "light", "dark"];
const SOURCE_KEYS: SourceKey[] = [
  "windows_update",
  "nvidia",
  "amd",
  "intel",
  "catalog",
  "winget",
];

export function ToggleSwitch({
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

export function AppearanceSection({
  theme,
  language,
  onThemeChange,
  onLanguageChange,
}: {
  theme: ThemeSetting;
  language: LanguageSetting;
  onThemeChange: (theme: ThemeSetting) => void;
  onLanguageChange: (language: LanguageSetting) => void;
}) {
  const { t } = useTranslation();
  const themeLabels: Record<ThemeSetting, string> = {
    system: t("settings.themeSystem"),
    light: t("settings.themeLight"),
    dark: t("settings.themeDark"),
  };
  return (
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
  );
}

export function UpdatesSection({
  settings,
  autostart,
  onSettingsChange,
  onAutostartChange,
}: {
  settings: Settings;
  autostart: boolean;
  onSettingsChange: (patch: Partial<Settings>) => void;
  onAutostartChange: (enabled: boolean) => void;
}) {
  const { t } = useTranslation();
  const intervalLabels: Record<number, string> = {
    1: t("settings.backgroundInterval1"),
    3: t("settings.backgroundInterval3"),
    6: t("settings.backgroundInterval6"),
    12: t("settings.backgroundInterval12"),
    24: t("settings.backgroundInterval24"),
  };
  return (
    <section className="settings-card" aria-labelledby="settings-updates-title">
      <h3 className="settings-card-title" id="settings-updates-title">
        {t("settings.groupUpdates")}
      </h3>
      <div className="setting-row">
        <label className="setting-row-label" htmlFor="settings-auto-scan">
          {t("settings.autoScan")}
        </label>
        <ToggleSwitch
          id="settings-auto-scan"
          checked={settings.autoScan}
          onChange={(enabled) => onSettingsChange({ autoScan: enabled })}
        />
      </div>
      <div className="setting-row">
        <label className="setting-row-label" htmlFor="settings-auto-app-updates">
          {t("settings.autoAppUpdates")}
        </label>
        <ToggleSwitch
          id="settings-auto-app-updates"
          checked={settings.autoAppUpdates}
          onChange={(enabled) => onSettingsChange({ autoAppUpdates: enabled })}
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
            value={settings.backgroundIntervalHours}
            disabled={!settings.backgroundChecks}
            onChange={(event) =>
              onSettingsChange({ backgroundIntervalHours: Number(event.target.value) })
            }
          >
            {BACKGROUND_INTERVAL_OPTIONS.map((hours) => (
              <option key={hours} value={hours}>
                {intervalLabels[hours]}
              </option>
            ))}
          </select>
          <ToggleSwitch
            id="settings-background-toggle"
            checked={settings.backgroundChecks}
            onChange={(enabled) => onSettingsChange({ backgroundChecks: enabled })}
          />
        </div>
      </div>
      <p className="setting-hint" id="settings-background-hint">
        {t("settings.backgroundHint")}
      </p>
      <div className="setting-row">
        <label className="setting-row-label" htmlFor="settings-autostart">
          {t("settings.autostart")}
        </label>
        <ToggleSwitch
          id="settings-autostart"
          checked={autostart}
          onChange={onAutostartChange}
        />
      </div>
      <div className={`setting-row${autostart ? "" : " setting-row-disabled"}`}>
        <label className="setting-row-label" htmlFor="settings-start-minimized">
          {t("settings.startMinimized")}
        </label>
        <ToggleSwitch
          id="settings-start-minimized"
          checked={settings.startMinimized}
          disabled={!autostart}
          onChange={(enabled) => onSettingsChange({ startMinimized: enabled })}
        />
      </div>
    </section>
  );
}

export function SourcesSection({
  sources,
  onSourceChange,
}: {
  sources: Settings["sources"];
  onSourceChange: (source: SourceKey, enabled: boolean) => void;
}) {
  const { t } = useTranslation();
  return (
    <section className="settings-card" aria-labelledby="settings-sources-title">
      <h3 className="settings-card-title" id="settings-sources-title">
        {t("settings.groupSources")}
      </h3>
      <p className="setting-hint setting-hint-top">{t("settings.sourcesHint")}</p>
      <div className="source-grid">
        {SOURCE_KEYS.map((source) => (
          <div key={source} className="setting-row setting-row-compact">
            <label className="setting-row-label" htmlFor={`settings-source-${source}`}>
              {t(`sources.${source}`)}
            </label>
            <ToggleSwitch
              id={`settings-source-${source}`}
              checked={sources[source]}
              onChange={(enabled) => onSourceChange(source, enabled)}
            />
          </div>
        ))}
      </div>
    </section>
  );
}

export function AutoUpdateSection({
  settings,
  softwareItems,
  onSettingsChange,
}: {
  settings: Settings;
  softwareItems: UpdateItem[];
  onSettingsChange: (patch: Partial<Settings>) => void;
}) {
  const { t } = useTranslation();
  const selected = settings.autoUpdateSelected;
  const toggleSelected = (id: string, checked: boolean) => {
    const next = checked
      ? Array.from(new Set([...selected, id]))
      : selected.filter((entry) => entry !== id);
    onSettingsChange({ autoUpdateSelected: next });
  };
  return (
    <section className="settings-card" aria-labelledby="settings-automation-title">
      <h3 className="settings-card-title" id="settings-automation-title">
        {t("settings.groupAutomation")}
      </h3>
      <div className="setting-row">
        <label className="setting-row-label" htmlFor="settings-auto-update-software">
          {t("settings.autoUpdateSoftware")}
        </label>
        <ToggleSwitch
          id="settings-auto-update-software"
          checked={settings.autoUpdateSoftware}
          onChange={(enabled) => onSettingsChange({ autoUpdateSoftware: enabled })}
        />
      </div>
      <p className="setting-hint">{t("settings.autoUpdateHint")}</p>
      {settings.autoUpdateSoftware ? (
        <div className="auto-update-block">
          <h4 className="settings-subtitle">{t("settings.autoUpdateSelectedTitle")}</h4>
          <p className="setting-hint">{t("settings.autoUpdateSelectedHint")}</p>
          {softwareItems.length === 0 ? (
            <p className="setting-text">{t("settings.autoUpdateSelectedEmpty")}</p>
          ) : (
            <ul className="auto-update-list">
              {softwareItems.map((item) => (
                <li key={item.id} className="auto-update-row">
                  <label className="auto-update-label" htmlFor={`auto-update-${item.id}`}>
                    <span className="auto-update-name">{item.name}</span>
                    <span className="muted">
                      {item.installedVersion ?? t("table.unknown")} → {item.availableVersion}
                    </span>
                  </label>
                  <input
                    id={`auto-update-${item.id}`}
                    type="checkbox"
                    checked={selected.includes(item.id)}
                    aria-label={t("settings.autoUpdateInclude", { name: item.name })}
                    onChange={(event) => toggleSelected(item.id, event.target.checked)}
                  />
                </li>
              ))}
            </ul>
          )}
          {selected.length > 0 ? (
            <button
              type="button"
              className="btn btn-ghost btn-sm settings-clear"
              onClick={() => onSettingsChange({ autoUpdateSelected: [] })}
            >
              {t("settings.autoUpdateClearSelection")}
            </button>
          ) : null}
        </div>
      ) : null}
    </section>
  );
}

export function BackupsSection({
  retention,
  onRetentionChange,
}: {
  retention: number;
  onRetentionChange: (retention: number) => void;
}) {
  const { t } = useTranslation();
  return (
    <section className="settings-card" aria-labelledby="settings-backups-title">
      <h3 className="settings-card-title" id="settings-backups-title">
        {t("settings.groupBackups")}
      </h3>
      <div className="setting-row">
        <label className="setting-row-label" htmlFor="settings-backup-retention">
          {t("settings.backupRetention")}
        </label>
        <select
          id="settings-backup-retention"
          className="settings-select settings-select-sm"
          value={retention}
          onChange={(event) => onRetentionChange(Number(event.target.value))}
        >
          {BACKUP_RETENTION_OPTIONS.map((count) => (
            <option key={count} value={count}>
              {t("settings.backupRetentionCheck", { count })}
            </option>
          ))}
        </select>
      </div>
    </section>
  );
}

export function IgnoredSection({
  ignoredUpdates,
  onRestoreIgnored,
  onClearIgnored,
}: {
  ignoredUpdates: IgnoredUpdate[];
  onRestoreIgnored: (entry: IgnoredUpdate) => void;
  onClearIgnored: () => void;
}) {
  const { t } = useTranslation();
  return (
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
  );
}

export { removeIgnoredUpdate };
