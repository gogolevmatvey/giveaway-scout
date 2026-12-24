import { useCallback, useEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from "react";
import { useMutation } from "@tanstack/react-query";
import { X } from "lucide-react";
import { useTranslation } from "react-i18next";
import { chooseLogDirectory, getDefaultSettings, openLogDirectory, type AppSettings, type SourceCheckIntervals } from "../../api";
import { isStoreCountry } from "../../store-country";
import { sourceCatalog as sources } from "../../history";
import { detectedLanguage, intervalDraft, isIntegerInRange, settingsHaveChanges } from "../../settings-draft";
import { orderedSources, saveSourceOrder } from "../../source-display-order";
import { ApplicationSettings } from "./ApplicationSettings";
import { DiagnosticsSettings, type SettingsLoggingState } from "./DiagnosticsSettings";
import { NetworkSettings } from "./NetworkSettings";
import { NotificationsSettings, type TestNotificationAction } from "./NotificationsSettings";
import { SourcesSettings, editSourceOrderId, epicGamesCountryId } from "./SourcesSettings";
import { UpdatesDataSettings, type SettingsDataActions, type SettingsUpdateActions } from "./UpdatesDataSettings";

const settingsSections = ["sources", "notifications", "application", "network", "diagnostics", "updatesData"] as const;
type SettingsSection = (typeof settingsSections)[number];

interface SettingsDialogProps {
  initialSettings: AppSettings;
  focusEpicCountry: boolean;
  storageReady: boolean;
  isDevelopment: boolean;
  cliAutostartAvailable: boolean;
  fanaticalAvailable: boolean;
  version: string | undefined;
  logging: SettingsLoggingState;
  updates: SettingsUpdateActions;
  savedData: SettingsDataActions;
  testNotification: TestNotificationAction;
  updateConfirmationOpen: boolean;
  onSave: (settings: AppSettings) => Promise<void>;
  onClose: () => void;
}

function normalizedDraft(settings: AppSettings): AppSettings {
  return { ...settings, languageCode: settings.languageCode ?? detectedLanguage() };
}

export function SettingsDialog({
  initialSettings, focusEpicCountry, storageReady, isDevelopment, cliAutostartAvailable, fanaticalAvailable, version, logging, updates,
  savedData, testNotification, updateConfirmationOpen, onSave, onClose,
}: SettingsDialogProps) {
  const { t } = useTranslation();
  const contentRef = useRef<HTMLDivElement>(null);
  const [settingsBaseline] = useState(() => normalizedDraft(initialSettings));
  const [settingsDraft, setSettingsDraft] = useState(settingsBaseline);
  const [settingsSection, setSettingsSection] = useState<SettingsSection>("sources");
  const [editingSourceOrder, setEditingSourceOrder] = useState(false);
  const [technicalDetailsOpen, setTechnicalDetailsOpen] = useState(false);
  const [settingToFocus, setSettingToFocus] = useState<string | null>(focusEpicCountry ? epicGamesCountryId : null);
  const [confirmSettingsClose, setConfirmSettingsClose] = useState(false);
  const [intervalValues, setIntervalValues] = useState(() => intervalDraft(initialSettings.sourceCheckIntervals));
  const [httpTimeoutValue, setHttpTimeoutValue] = useState(() => String(initialSettings.httpTimeoutSeconds));
  const [httpRetryValue, setHttpRetryValue] = useState(() => String(initialSettings.httpRetryCount));
  const [logSizeValue, setLogSizeValue] = useState(() => String(initialSettings.logMaxFileSizeMb));
  const [logFilesValue, setLogFilesValue] = useState(() => String(initialSettings.logFileCount));

  const changeDraft = (changes: Partial<AppSettings>) => {
    setSettingsDraft(draft => ({ ...draft, ...changes }));
  };

  const chooseLogDirectoryMutation = useMutation({
    mutationFn: chooseLogDirectory,
    onSuccess: directory => {
      if (directory !== null) changeDraft({ logDirectory: directory });
    },
  });
  const openLogDirectoryMutation = useMutation({ mutationFn: openLogDirectory });
  const updateSettingsMutation = useMutation({ mutationFn: onSave, onSuccess: onClose });
  const restoreDefaultSettingsMutation = useMutation({
    mutationFn: getDefaultSettings,
    onSuccess: defaults => {
      const draft = normalizedDraft({ ...defaults, initialSyncMode: settingsBaseline.initialSyncMode });
      setSettingsDraft(draft);
      setIntervalValues(intervalDraft(draft.sourceCheckIntervals));
      setHttpTimeoutValue(String(draft.httpTimeoutSeconds));
      setHttpRetryValue(String(draft.httpRetryCount));
      setLogSizeValue(String(draft.logMaxFileSizeMb));
      setLogFilesValue(String(draft.logFileCount));
      setSettingToFocus(null);
      updateSettingsMutation.reset();
    },
  });

  const invalidIntervalSource = orderedSources(settingsDraft.sourceDisplayOrder)
    .find(({ source }) => !isIntegerInRange(intervalValues[source], 5, 1_440));
  const intervalsAreValid = !invalidIntervalSource;
  const epicCountryIsValid = !settingsDraft.epicGamesStoreEnabled || isStoreCountry(settingsDraft.epicGamesCountry);
  const httpTimeoutSeconds = Number(httpTimeoutValue);
  const httpTimeoutIsValid =
    Number.isInteger(httpTimeoutSeconds) &&
    httpTimeoutSeconds >= 5 &&
    httpTimeoutSeconds <= 120;
  const httpRetryCount = Number(httpRetryValue);
  const httpRetryIsValid =
    httpRetryValue.trim() !== "" &&
    Number.isInteger(httpRetryCount) && httpRetryCount >= 0 && httpRetryCount <= 5;
  const logSizeIsValid = isIntegerInRange(logSizeValue, 1, 100);
  const logFilesIsValid = isIntegerInRange(logFilesValue, 1, 10);
  const settingsAreValid = intervalsAreValid && epicCountryIsValid && httpTimeoutIsValid && httpRetryIsValid && logSizeIsValid && logFilesIsValid;
  const settingsDirty = settingsHaveChanges(settingsBaseline, settingsDraft, {
    intervals: intervalValues, timeout: httpTimeoutValue, retries: httpRetryValue,
    logSize: logSizeValue, logFiles: logFilesValue,
  });
  const firstInvalidSetting = invalidIntervalSource ? [`check-interval-${invalidIntervalSource.source}`, "intervalError"] :
    !epicCountryIsValid ? [epicGamesCountryId, "epicGamesCountryRequired"] :
    !httpTimeoutIsValid ? ["http-timeout", "httpTimeoutError"] :
    !httpRetryIsValid ? ["http-retries", "httpRetryError"] :
    !logSizeIsValid ? ["log-file-size", "logFileSizeError"] : ["log-file-count", "logFileCountError"];
  const settingsLocked = updateSettingsMutation.isPending || chooseLogDirectoryMutation.isPending ||
    restoreDefaultSettingsMutation.isPending;
  const selectSettingsSection = (section: SettingsSection) => {
    if (settingsLocked) return;
    if (section !== "sources") setEditingSourceOrder(false);
    setSettingsSection(section);
  };
  const onSettingsNavigationKey = (event: ReactKeyboardEvent<HTMLButtonElement>, section: SettingsSection) => {
    const index = settingsSections.indexOf(section);
    const next = event.key === "Home" ? 0 : event.key === "End" ? settingsSections.length - 1 :
      event.key === "ArrowDown" ? (index + 1) % settingsSections.length :
      event.key === "ArrowUp" ? (index + settingsSections.length - 1) % settingsSections.length : null;
    if (next === null || settingsLocked || event.ctrlKey || event.metaKey || event.altKey) return;
    event.preventDefault();
    selectSettingsSection(settingsSections[next]);
    document.getElementById(`settings-tab-${settingsSections[next]}`)?.focus();
  };
  const focusInvalidSetting = () => {
    if (settingsLocked) return;
    const id = firstInvalidSetting[0];
    const section: SettingsSection = id === epicGamesCountryId || id.startsWith("check-interval-") ? "sources" : id.startsWith("http-") ? "network" : "diagnostics";
    setEditingSourceOrder(false);
    setSettingsSection(section);
    if (section === "diagnostics") setTechnicalDetailsOpen(true);
    setSettingToFocus(id);
  };
  const finishSourceOrder = () => {
    setEditingSourceOrder(false);
    setSettingToFocus(editSourceOrderId);
  };
  const requestCloseSettings = useCallback(() => {
    if (settingsLocked) return;
    if (settingsDirty) setConfirmSettingsClose(true);
    else onClose();
  }, [onClose, settingsDirty, settingsLocked]);

  useEffect(() => {
    if (updateConfirmationOpen) return;
    const closeOnEscape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented) return;
      event.preventDefault();
      if (confirmSettingsClose) setConfirmSettingsClose(false);
      else requestCloseSettings();
    };
    window.addEventListener("keydown", closeOnEscape);
    return () => window.removeEventListener("keydown", closeOnEscape);
  }, [updateConfirmationOpen, confirmSettingsClose, requestCloseSettings]);

  useEffect(() => {
    const content = contentRef.current;
    if (content) content.scrollTop = 0;
  }, [settingsSection]);

  useEffect(() => {
    if (!settingToFocus) return;
    const frame = requestAnimationFrame(() => {
      const input = document.getElementById(settingToFocus);
      input?.focus({ preventScroll: true });
      input?.scrollIntoView({ block: "nearest" });
      setSettingToFocus(null);
    });
    return () => cancelAnimationFrame(frame);
  }, [settingsSection, settingToFocus, technicalDetailsOpen]);

  useEffect(() => {
    if (logging.isError || logging.data?.lastError || chooseLogDirectoryMutation.isPending ||
      chooseLogDirectoryMutation.isError || openLogDirectoryMutation.isError) setTechnicalDetailsOpen(true);
  }, [logging.isError, logging.data?.lastError, chooseLogDirectoryMutation.isPending,
    chooseLogDirectoryMutation.isError, openLogDirectoryMutation.isError]);

  const saveSettings = () => {
    if (!settingsAreValid || !settingsDirty || settingsLocked) return;
    updateSettingsMutation.mutate({
      ...settingsDraft,
      sourceDisplayOrder: saveSourceOrder(settingsDraft.sourceDisplayOrder, settingsBaseline.sourceDisplayOrder),
      sourceCheckIntervals: Object.fromEntries(sources.map(({ source }) => [source, Number(intervalValues[source])])) as SourceCheckIntervals,
      httpTimeoutSeconds,
      httpRetryCount,
      logMaxFileSizeMb: Number(logSizeValue),
      logFileCount: Number(logFilesValue),
    });
  };

  return (
    <div
      className="modal-backdrop settings-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) requestCloseSettings();
      }}
      role="presentation"
    >
      <section
        aria-labelledby="settings-title"
        aria-modal="true"
        aria-busy={settingsLocked}
        className="settings-dialog settings-dialog-scrollable"
        role="dialog"
      >
        <div className="dialog-header">
          <div>
            <h2 id="settings-title">{t("settings")}</h2>
          </div>
          <button
            aria-label={t("closeSettings")}
            className="icon-button"
            disabled={settingsLocked}
            onClick={requestCloseSettings}
            type="button"
          >
            <X size={18} aria-hidden="true" />
          </button>
        </div>

        <div className="settings-body">
          <nav className="settings-navigation" role="tablist" aria-label={t("settingsSectionsLabel")} aria-orientation="vertical">
            {settingsSections.map(section => (
              <button key={section} type="button" role="tab" id={`settings-tab-${section}`}
                data-settings-section={section} aria-selected={settingsSection === section}
                aria-controls={`settings-panel-${section}`} tabIndex={settingsSection === section ? 0 : -1}
                disabled={settingsLocked} onClick={() => selectSettingsSection(section)}
                onKeyDown={event => onSettingsNavigationKey(event, section)}>
                {t(`settingsSections.${section}`)}
              </button>
            ))}
          </nav>
          <div className="settings-content" inert={settingsLocked} ref={contentRef}>
            <SourcesSettings
              fanaticalAvailable={fanaticalAvailable}
              hidden={settingsSection !== "sources"}
              locked={settingsLocked}
              editingOrder={editingSourceOrder}
              onEditOrder={() => setEditingSourceOrder(true)}
              onFinishOrder={finishSourceOrder}
              settingsDraft={settingsDraft}
              intervalValues={intervalValues}
              epicCountryIsValid={epicCountryIsValid}
              onDraftChange={changeDraft}
              onIntervalChange={(source, value) => setIntervalValues(values => ({ ...values, [source]: value }))}
            />
            <NetworkSettings
              hidden={settingsSection !== "network"}
              httpTimeoutValue={httpTimeoutValue}
              httpRetryValue={httpRetryValue}
              httpTimeoutIsValid={httpTimeoutIsValid}
              httpRetryIsValid={httpRetryIsValid}
              onTimeoutChange={setHttpTimeoutValue}
              onRetryChange={setHttpRetryValue}
            />
            <ApplicationSettings
              hidden={settingsSection !== "application"}
              isDevelopment={isDevelopment}
              cliAutostartAvailable={cliAutostartAvailable}
              settingsDraft={settingsDraft}
              onDraftChange={changeDraft}
            />
            <NotificationsSettings
              hidden={settingsSection !== "notifications"}
              settingsDraft={settingsDraft}
              storageReady={storageReady}
              saving={updateSettingsMutation.isPending}
              testNotification={testNotification}
              onDraftChange={changeDraft}
            />
            <DiagnosticsSettings
              hidden={settingsSection !== "diagnostics"}
              settingsDraft={settingsDraft}
              logSizeValue={logSizeValue}
              logFilesValue={logFilesValue}
              logSizeIsValid={logSizeIsValid}
              logFilesIsValid={logFilesIsValid}
              technicalDetailsOpen={technicalDetailsOpen}
              saving={updateSettingsMutation.isPending}
              logging={logging}
              folders={{
                choosing: chooseLogDirectoryMutation.isPending,
                chooseFailed: chooseLogDirectoryMutation.isError,
                opening: openLogDirectoryMutation.isPending,
                openFailed: openLogDirectoryMutation.isError,
                choose: () => chooseLogDirectoryMutation.mutate(),
                open: () => openLogDirectoryMutation.mutate(),
              }}
              onDraftChange={changeDraft}
              onLogSizeChange={setLogSizeValue}
              onLogFilesChange={setLogFilesValue}
              onTechnicalDetailsToggle={setTechnicalDetailsOpen}
            />
            <UpdatesDataSettings
              hidden={settingsSection !== "updatesData"}
              version={version}
              automaticUpdateChecks={settingsDraft.automaticUpdateChecks}
              onAutomaticUpdateChecksChange={automaticUpdateChecks => changeDraft({ automaticUpdateChecks })}
              updates={updates}
              savedData={savedData}
            />
          </div>
        </div>

        <footer className="settings-footer">
          <div className="settings-footer-main">
            <div className="settings-footer-status">
              <p className="settings-draft-status" role="status">
                {t(settingsDirty ? "settingsUnsaved" : "settingsUnchanged")}
              </p>
              {!settingsAreValid && (
                <button className="settings-validation-link" type="button" disabled={settingsLocked} onClick={focusInvalidSetting}>
                  {t(firstInvalidSetting[1])}
                </button>
              )}
            </div>
            <div className="settings-footer-actions">
              <button className="secondary-button dialog-button" type="button"
                data-testid="restore-default-settings" disabled={settingsLocked || confirmSettingsClose}
                onClick={() => restoreDefaultSettingsMutation.mutate()}>{t("restoreDefaultSettings")}</button>
              <div className="dialog-actions">
                <button className="secondary-button dialog-button" type="button"
                  disabled={settingsLocked} onClick={requestCloseSettings}>{t("cancel")}</button>
                <button className="primary-button dialog-button" type="button"
                  disabled={!settingsDirty || !settingsAreValid || settingsLocked} onClick={saveSettings}>
                  {updateSettingsMutation.isPending ? t("saving") : t("save")}
                </button>
              </div>
            </div>
          </div>
          {restoreDefaultSettingsMutation.isError && (
            <p className="dialog-error" role="alert" data-testid="restore-default-settings-error">
              {t("restoreDefaultSettingsError")}
            </p>
          )}
          {updateSettingsMutation.isError && (
            <p className="dialog-error" role="alert">{t("saveSettingsError")}</p>
          )}
          {confirmSettingsClose && (
            <div className="settings-close-prompt" role="alert">
              <p>{t("settingsClosePrompt")}</p>
              <div className="settings-close-actions">
                <button className="secondary-button" type="button"
                  disabled={settingsLocked}
                  onClick={() => setConfirmSettingsClose(false)}>{t("settingsContinueEditing")}</button>
                <button className="secondary-button" type="button"
                  disabled={settingsLocked}
                  onClick={onClose}>{t("settingsDiscard")}</button>
              </div>
            </div>
          )}
        </footer>
      </section>
    </div>
  );
}
