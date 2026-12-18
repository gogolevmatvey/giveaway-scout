import { lazy, Suspense } from "react";
import { HardDrive, Trash2 } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { UpdateSnapshot } from "../../api";
import { formatBytes } from "../../format-bytes";
import { releaseNotesForLanguage } from "../../update-notes";

const ReleaseNotes = lazy(() => import("../ReleaseNotes"));

export interface SettingsUpdateActions {
  snapshot: UpdateSnapshot | undefined;
  busy: boolean;
  installing: boolean;
  actionBlocked: boolean;
  requestFailed: boolean;
  check: () => void;
  requestInstall: () => void;
}

export interface SettingsDataActions {
  sizeBytes: number;
  trackedGiveaways: number;
  blocked: boolean;
  clearing: boolean;
  cleared: boolean;
  failed: boolean;
  error: unknown;
  confirmClear: () => void;
}

interface UpdatesDataSettingsProps {
  hidden: boolean;
  version: string | undefined;
  automaticUpdateChecks: boolean;
  onAutomaticUpdateChecksChange: (enabled: boolean) => void;
  updates: SettingsUpdateActions;
  savedData: SettingsDataActions;
}

export function UpdatesDataSettings({
  hidden, version, automaticUpdateChecks, onAutomaticUpdateChecksChange, updates, savedData,
}: UpdatesDataSettingsProps) {
  const { t, i18n } = useTranslation();
  const update = updates.snapshot;
  const updatePhase = update?.phase;
  const notes = update?.candidate
    ? releaseNotesForLanguage(update.candidate, i18n.resolvedLanguage ?? i18n.language)
    : "";
  return (
    <section className="settings-panel" role="tabpanel" id="settings-panel-updatesData"
      aria-labelledby="settings-tab-updatesData" hidden={hidden}>
      <label className="setting-card check-setting check-setting-details">
        <input id="automatic-update-checks" type="checkbox"
          checked={automaticUpdateChecks}
          onChange={event => onAutomaticUpdateChecksChange(event.target.checked)} />
        <span>
          <strong>{t("automaticUpdateChecks")}</strong>
          <small>{t("automaticUpdateChecksDescription")}</small>
        </span>
      </label>
      <div className="settings-group setting-card-block app-updates" role="group" aria-labelledby="app-updates-heading">
        <h3 id="app-updates-heading" className="setting-card-heading">{t("appUpdates")}</h3>
        <p>{t("installedVersion", { version: update?.currentVersion ?? version ?? "—" })}</p>
        {update?.mode !== "enabled" && <p className="setting-hint">{t(
          update?.mode === "development" ? "updatesDevelopment" :
          update?.mode === "manual" ? "updatesManual" :
          update?.mode === "packageManager" ? "updatesPackageManager" :
          update?.mode === "invalidConfiguration" ? "updatesInvalidConfiguration" : "updatesNotConfigured")}</p>}
        {update?.mode === "enabled" && <>
          <button className="secondary-button" disabled={updates.busy} type="button" onClick={updates.check}>
            {t(updatePhase === "checking" ? "checkingUpdates" : "checkUpdates")}
          </button>
          {update.lastCheckedAtUtc && !update.candidate && updatePhase === "idle" && <p role="status">{t("updatesUpToDate")}</p>}
          {update.candidate && <div className="update-candidate">
            <strong id="update-candidate-version">{t("updateAvailable", { version: update.candidate.version })}</strong>
            {notes && (
              <Suspense fallback={null}>
                <ReleaseNotes notes={notes} labelId="update-candidate-version" />
              </Suspense>
            )}
            <button className="primary-button" type="button" aria-haspopup="dialog" disabled={updates.actionBlocked}
              onClick={updates.requestInstall}>{t("installUpdate")}</button>
          </div>}
          {updatePhase === "downloading" && <p role="status">{t("downloadingUpdate", {
            progress: `${formatBytes(update.downloadedBytes, i18n.language)}${update.totalBytes === null ? "" : ` / ${formatBytes(update.totalBytes, i18n.language)}`}`,
          })}</p>}
          {updatePhase === "installing" && <p role="status">{t("installingUpdate")}</p>}
          {(update.lastError || updates.requestFailed) && <p className="setting-error" role="alert">{t("updateFailed")}</p>}
        </>}
      </div>

      <div className="settings-group setting-card-block data-settings">
        <div className="data-summary">
          <HardDrive size={19} aria-hidden="true" />
          <div>
            <strong>{t("savedData")}</strong>
            <span>
              {formatBytes(savedData.sizeBytes, i18n.language)} · {t(
                "savedGiveawaysCount",
                { count: savedData.trackedGiveaways },
              )}
            </span>
          </div>
        </div>
        <p>{t("clearDataDescription")}</p>
        <button
          className="danger-button"
          disabled={savedData.clearing || savedData.blocked}
          aria-describedby={savedData.blocked ? "clear-data-busy-hint" : undefined}
          onClick={savedData.confirmClear}
          type="button"
        >
          <Trash2 size={16} aria-hidden="true" />
          {savedData.clearing ? t("clearingData") : t("clearData")}
        </button>
        {savedData.blocked && (
          <small className="setting-hint" id="clear-data-busy-hint">
            {t(updates.installing ? "updateDataBusy" : "clearDataBusy")}
          </small>
        )}
        {savedData.cleared && (
          <small className="success-message">{t("clearDataSuccess")}</small>
        )}
        {savedData.failed && (
          <small className="setting-error">
            {t(String(savedData.error) === "data operation is already running"
              ? "clearDataBusy"
              : "clearDataError")}
          </small>
        )}
      </div>
    </section>
  );
}
