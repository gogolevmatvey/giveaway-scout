import { useTranslation } from "react-i18next";
import { logLevelKeys, type AppSettings, type LoggingSnapshot } from "../../api";
import { SettingCard } from "../SettingCard";

export interface SettingsLoggingState {
  data: LoggingSnapshot | undefined;
  isPending: boolean;
  isError: boolean;
}

interface LogFolderActions {
  choosing: boolean;
  chooseFailed: boolean;
  opening: boolean;
  openFailed: boolean;
  choose: () => void;
  open: () => void;
}

interface DiagnosticsSettingsProps {
  hidden: boolean;
  settingsDraft: AppSettings;
  logSizeValue: string;
  logFilesValue: string;
  logSizeIsValid: boolean;
  logFilesIsValid: boolean;
  technicalDetailsOpen: boolean;
  saving: boolean;
  logging: SettingsLoggingState;
  folders: LogFolderActions;
  onDraftChange: (changes: Partial<AppSettings>) => void;
  onLogSizeChange: (value: string) => void;
  onLogFilesChange: (value: string) => void;
  onTechnicalDetailsToggle: (open: boolean) => void;
}

export function DiagnosticsSettings({
  hidden, settingsDraft, logSizeValue, logFilesValue, logSizeIsValid, logFilesIsValid,
  technicalDetailsOpen, saving, logging, folders, onDraftChange, onLogSizeChange, onLogFilesChange,
  onTechnicalDetailsToggle,
}: DiagnosticsSettingsProps) {
  const { t } = useTranslation();
  return (
    <section className="settings-panel" role="tabpanel" id="settings-panel-diagnostics"
      aria-labelledby="settings-tab-diagnostics" hidden={hidden}>
      <fieldset className="settings-group logging-settings">
        <legend>{t("diagnostics")}</legend>
        <div className="setting-card-block" role="group" aria-labelledby="log-levels-title" aria-describedby="log-levels-hint">
          <h3 className="setting-card-heading" id="log-levels-title">{t("logLevels")}</h3>
          <div className="log-level-options">
            {logLevelKeys.map(level => (
              <label className="check-setting" key={level}>
                <input
                  id={`log-level-${level}`}
                  type="checkbox"
                  checked={settingsDraft.logLevels[level]}
                  onChange={event => onDraftChange({ logLevels: { ...settingsDraft.logLevels, [level]: event.target.checked } })}
                />
                <strong>{level.toUpperCase()}</strong>
                <span className="setting-hint">{t(`logLevelLabels.${level}`)}</span>
              </label>
            ))}
          </div>
          <small className="setting-hint" id="log-levels-hint" role="status">
            {t(logLevelKeys.some(level => settingsDraft.logLevels[level]) ? "logLevelsHint" : "logLevelsOffHint")}
          </small>
        </div>
        <SettingCard controlId="log-file-size" title={t("logFileSize")}
          description={<small id="log-file-size-hint" className={logSizeIsValid ? "setting-hint" : "setting-error"}>
            {t(logSizeIsValid ? "logFileSizeHint" : "logFileSizeError")}
          </small>}>
          <input id="log-file-size" type="number" inputMode="numeric" min={1} max={100} step={1}
            aria-invalid={!logSizeIsValid} aria-describedby="log-file-size-hint"
            value={logSizeValue} onChange={event => onLogSizeChange(event.target.value)} />
        </SettingCard>
        <SettingCard controlId="log-file-count" title={t("logFileCount")}
          description={<small id="log-file-count-hint" className={logFilesIsValid ? "setting-hint" : "setting-error"}>
            {t(logFilesIsValid ? "logFileCountHint" : "logFileCountError")}
          </small>}>
          <input id="log-file-count" type="number" inputMode="numeric" min={1} max={10} step={1}
            aria-invalid={!logFilesIsValid} aria-describedby="log-file-count-hint"
            value={logFilesValue} onChange={event => onLogFilesChange(event.target.value)} />
        </SettingCard>
        <div className="log-path-setting setting-card-block">
          <strong id="log-directory-label">{t("logDirectory")}</strong>
          <output className="log-path" aria-labelledby="log-directory-label" data-testid="log-directory-draft">
            {settingsDraft.logDirectory ?? t("logDirectoryDefault")}
          </output>
          <div className="log-folder-actions">
            <button className="secondary-button" type="button" data-testid="choose-log-directory"
              disabled={folders.choosing || saving}
              onClick={folders.choose}>{t("browse")}</button>
            <button className="secondary-button" type="button" data-testid="default-log-directory"
              disabled={settingsDraft.logDirectory === null || folders.choosing || saving}
              onClick={() => onDraftChange({ logDirectory: null })}>{t("useDefault")}</button>
          </div>
          <small className="setting-hint">{t("logDirectoryHint")}</small>
          {folders.chooseFailed && <small className="setting-error" role="alert">{t("logChooseDirectoryError")}</small>}
        </div>
        <details className="settings-technical-details" open={technicalDetailsOpen}
          onToggle={event => onTechnicalDetailsToggle(event.currentTarget.open)}>
        <summary>{t("technicalDetails")}</summary>
        <div className="log-path-setting">
          <strong id="active-log-label">{t("logActiveFile")}</strong>
          <output className="log-path" aria-labelledby="active-log-label" data-testid="log-active-file">
            {logging.isPending ? t("logStateLoading") : logging.data?.activeFilePath ?? t("logNoActiveFile")}
          </output>
          <button className="secondary-button" type="button" data-testid="open-log-directory"
            disabled={!logging.data?.effectiveDirectory || folders.opening}
            onClick={folders.open}>{t("openFolder")}</button>
          {folders.openFailed && <small className="setting-error" role="alert">{t("logOpenDirectoryError")}</small>}
          {logging.isError && <small className="setting-error" role="alert">{t("logStateError")}</small>}
        </div>
        </details>
        <small className={logging.data?.restartRequired ? "logging-restart-required" : "setting-hint"}
          role={logging.data?.restartRequired ? "status" : undefined}>
          {t(logging.data?.restartRequired ? "logRestartRequired" : "logRestartHint")}
        </small>
        {logging.data?.lastError && <div className="log-error" role="alert">
          <p>{t(logging.data.usingFallback ? "logFallback" : logging.data.activeFilePath ? "logWriteError" : "logDisabled")}</p>
          <span>{logging.data.lastError}</span>
        </div>}
      </fieldset>
    </section>
  );
}
