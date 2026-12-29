import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";

import { Modal } from "./Modal";
import {
  AppearanceSection,
  AutoUpdateSection,
  BackupsSection,
  IgnoredSection,
  SourcesSection,
  UpdatesSection,
} from "./settings/Sections";
import { ErrorText } from "./ErrorText";
import { asAppError } from "../lib/errors";
import { copyToClipboard, type AppError, type UpdateItem } from "../lib/ipc";
import {
  parseSettingsImport,
  removeIgnoredUpdate,
  type IgnoredUpdate,
  type Settings,
  type SourceKey,
} from "../lib/settings";
import { usePresence } from "../lib/usePresence";

export interface SettingsDialogProps {
  open: boolean;
  settings: Settings;
  autostart: boolean;
  /** Current software updates shown for the optional "only selected programs" allowlist. */
  softwareItems: UpdateItem[];
  onSettingsChange: (patch: Partial<Settings>) => void;
  onReplaceSettings: (value: unknown) => void;
  onAutostartChange: (enabled: boolean) => void;
  onClose: () => void;
}

type Notice = { tone: "ok" | "bad"; text?: string; error?: AppError };

/** Modal settings dialog: appearance, updates/startup, sources, automation, backups, ignored. */
export function SettingsDialog({
  open,
  settings,
  autostart,
  softwareItems,
  onSettingsChange,
  onReplaceSettings,
  onAutostartChange,
  onClose,
}: SettingsDialogProps) {
  const { t } = useTranslation();
  const { mounted, closing } = usePresence(open);
  const [notice, setNotice] = useState<Notice | null>(null);
  const [importOpen, setImportOpen] = useState(false);
  const [importText, setImportText] = useState("");
  const [importInvalid, setImportInvalid] = useState(false);

  useEffect(() => {
    if (open) {
      setNotice(null);
      setImportOpen(false);
      setImportText("");
      setImportInvalid(false);
    }
  }, [open]);

  if (!mounted) {
    return null;
  }

  const copySettings = async () => {
    setNotice(null);
    try {
      await copyToClipboard(JSON.stringify(settings, null, 2));
      setNotice({ tone: "ok", text: t("settings.exported") });
    } catch (error) {
      setNotice({ tone: "bad", error: asAppError(error) });
    }
  };

  const applyImport = () => {
    const parsed = parseSettingsImport(importText);
    if (!parsed) {
      setImportInvalid(true);
      return;
    }
    onReplaceSettings(parsed);
    setImportInvalid(false);
    setImportOpen(false);
    setImportText("");
    setNotice({ tone: "ok", text: t("settings.imported") });
  };

  const restoreIgnored = (entry: IgnoredUpdate) => {
    onSettingsChange({ ignored: removeIgnoredUpdate(settings.ignored, entry) });
  };

  return (
    <Modal
      titleId="settings-title"
      title={t("settings.title")}
      onClose={onClose}
      closing={closing}
      className="settings-modal"
    >
      <AppearanceSection
        theme={settings.theme}
        language={settings.language}
        onThemeChange={(theme) => onSettingsChange({ theme })}
        onLanguageChange={(language) => onSettingsChange({ language })}
      />
      <UpdatesSection
        settings={settings}
        autostart={autostart}
        onSettingsChange={onSettingsChange}
        onAutostartChange={onAutostartChange}
      />
      <SourcesSection
        sources={settings.sources}
        onSourceChange={(source: SourceKey, enabled) =>
          onSettingsChange({ sources: { ...settings.sources, [source]: enabled } })
        }
      />
      <AutoUpdateSection
        settings={settings}
        softwareItems={softwareItems}
        onSettingsChange={onSettingsChange}
      />
      <BackupsSection
        retention={settings.backupRetention}
        onRetentionChange={(backupRetention) => onSettingsChange({ backupRetention })}
      />
      <IgnoredSection
        ignoredUpdates={settings.ignored}
        onRestoreIgnored={restoreIgnored}
        onClearIgnored={() => onSettingsChange({ ignored: [] })}
      />

      {importOpen ? (
        <section className="settings-card settings-import-card" aria-labelledby="settings-import-title">
          <h3 className="settings-card-title" id="settings-import-title">
            {t("settings.importTitle")}
          </h3>
          <p className="setting-hint setting-hint-top">{t("settings.importHint")}</p>
          <textarea
            className="settings-import-text"
            aria-label={t("settings.importTextLabel")}
            value={importText}
            rows={6}
            spellCheck={false}
            onChange={(event) => {
              setImportText(event.target.value);
              setImportInvalid(false);
            }}
          />
          {importInvalid ? (
            <p className="settings-import-error" role="alert">
              {t("settings.importInvalid")}
            </p>
          ) : null}
          <div className="settings-import-actions">
            <button
              type="button"
              className="btn btn-primary btn-sm"
              disabled={!importText.trim()}
              onClick={applyImport}
            >
              {t("actions.apply")}
            </button>
            <button
              type="button"
              className="btn btn-ghost btn-sm"
              onClick={() => setImportOpen(false)}
            >
              {t("actions.cancel")}
            </button>
          </div>
        </section>
      ) : null}

      {notice ? (
        <div
          className={notice.tone === "ok" ? "settings-notice" : "settings-notice settings-notice-bad"}
          role="status"
        >
          {notice.error ? <ErrorText error={notice.error} showDetail /> : notice.text}
        </div>
      ) : null}

      <div className="settings-footer">
        <button
          type="button"
          className="btn btn-secondary btn-sm"
          onClick={() => void copySettings()}
        >
          {t("actions.copySettings")}
        </button>
        <button
          type="button"
          className="btn btn-secondary btn-sm"
          onClick={() => {
            setImportOpen((value) => !value);
            setImportInvalid(false);
            setNotice(null);
          }}
          aria-expanded={importOpen}
        >
          {t("actions.importSettings")}
        </button>
      </div>
    </Modal>
  );
}
