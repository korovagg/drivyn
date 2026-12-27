import { useTranslation } from "react-i18next";

import type { AppError } from "../lib/ipc";

interface ErrorTextProps {
  error: AppError;
  /** Extra interpolation params, e.g. `{ source: "NVIDIA" }` for `vendor_unavailable`. */
  extraParams?: Record<string, string>;
  showDetail?: boolean;
}

/** Renders a localized message for a structured backend error. Raw `detail` is never translated. */
export function ErrorText({ error, extraParams, showDetail = false }: ErrorTextProps) {
  const { t } = useTranslation();
  const params = { ...(extraParams ?? {}), ...(error.params ?? {}) };
  const message = t(`errors.${error.code}`, { ...params, defaultValue: t("errors.internal") });
  return (
    <span className="error-text">
      <span>{message}</span>
      {showDetail && error.detail ? (
        <span className="error-detail" title={error.detail}>
          {" "}
          {t("errors.details", { detail: error.detail })}
        </span>
      ) : null}
    </span>
  );
}
