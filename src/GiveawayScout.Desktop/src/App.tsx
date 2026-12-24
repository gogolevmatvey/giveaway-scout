import { useCallback, useEffect, useLayoutEffect, useMemo, useState } from "react";
import { useInfiniteQuery, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { listen } from "@tauri-apps/api/event";
import {
  AlertTriangle,
  Bell,
  Check,
  History,
  LoaderCircle,
  RadioTower,
  Settings,
  X,
} from "lucide-react";
import { useTranslation } from "react-i18next";
import {
  type AppSettings,
  type UpdateCandidate,
  checkNow,
  checkForUpdates,
  clearGiveawayData,
  dismissUpdate,
  getAppState,
  getLoggingState,
  getNotificationHistoryPage,
  getStorageSnapshot,
  getUpdateState,
  installUpdate,
  markAllNotificationsRead,
  markNotificationRead,
  openNotification,
  sendTestNotification,
  updateSettings,
} from "./api";
import "./App.css";
import { sourceFailureText } from "./source-errors";
import { FirstLaunchDialog, type FirstLaunchSelection } from "./components/FirstLaunchDialog";
import { InstallUpdateDialog } from "./components/InstallUpdateDialog";
import { SettingsDialog } from "./components/settings/SettingsDialog";
import { VirtualHistoryList } from "./components/VirtualHistoryList";
import { notificationDetectorNames, notificationStoreAndOrigin, sourceCatalog as sources } from "./history";
import { detectedLanguage } from "./settings-draft";
import { orderedSources } from "./source-display-order";
import { isStoreCountry } from "./store-country";
import { formatBytes } from "./format-bytes";
import { formatDateTime } from "./format-date-time";
import { previewDiagnostic, previewDiagnosticsActive } from "./preview-diagnostics";
import { useWindowsTaskbarPreview } from "./windows-taskbar-preview";

interface SettingsSession {
  settings: AppSettings;
  focusEpicCountry: boolean;
}

function App() {
  const { t, i18n } = useTranslation();
  const queryClient = useQueryClient();
  const [settingsSession, setSettingsSession] = useState<SettingsSession | null>(null);
  const [historySubscribed, setHistorySubscribed] = useState(false);
  const [updateConfirmation, setUpdateConfirmation] = useState<Pick<UpdateCandidate, "token" | "version"> | null>(null);
  const appState = useQuery({
    queryKey: ["app-state"],
    queryFn: getAppState,
  });
  const storageState = useQuery({
    queryKey: ["storage-snapshot"],
    queryFn: getStorageSnapshot,
    refetchInterval: 3_000,
  });
  const notificationHistory = useInfiniteQuery({
    queryKey: ["notification-history-pages"],
    queryFn: ({ pageParam }) => getNotificationHistoryPage(pageParam),
    initialPageParam: null as string | null,
    enabled: historySubscribed,
    getNextPageParam: (lastPage, _pages, _pageParam, pageParams) =>
      lastPage.nextCursor && !pageParams.includes(lastPage.nextCursor) ? lastPage.nextCursor : undefined,
    staleTime: Infinity,
    refetchOnWindowFocus: false,
    refetchOnReconnect: false,
  });
  useWindowsTaskbarPreview(notificationHistory.data?.pages[0]?.items);
  const updates = useQuery({ queryKey: ["updates"], queryFn: getUpdateState, refetchInterval: 1_000 });
  const logging = useQuery({
    queryKey: ["logging"], queryFn: getLoggingState,
    refetchInterval: 3_000,
  });
  const checkUpdatesMutation = useMutation({ mutationFn: checkForUpdates, onSettled: () => updates.refetch() });
  const installUpdateMutation = useMutation({ mutationFn: installUpdate, onSettled: () => updates.refetch() });
  const dismissUpdateMutation = useMutation({
    mutationFn: dismissUpdate,
    onSuccess: snapshot => queryClient.setQueryData(["updates"], snapshot),
    onSettled: () => updates.refetch(),
  });
  const updatePhase = updates.data?.phase;
  const updateInstalling = updatePhase === "downloading" || updatePhase === "installing" || installUpdateMutation.isPending;
  const updateBusy = updateInstalling || updatePhase === "checking" || checkUpdatesMutation.isPending || dismissUpdateMutation.isPending;
  const storageReady = storageState.isSuccess && !storageState.data.initialSyncChoiceRequired;
  const checkMutation = useMutation({
    mutationFn: checkNow,
    onSuccess: async () => {
      await storageState.refetch();
    },
  });
  const openNotificationMutation = useMutation({
    mutationFn: openNotification,
    onSuccess: async () => {
      await Promise.all([notificationHistory.refetch(), storageState.refetch()]);
    },
  });
  const markReadMutation = useMutation({
    mutationFn: markNotificationRead,
    onSuccess: async () => {
      await Promise.all([notificationHistory.refetch(), storageState.refetch()]);
    },
  });
  const markAllReadMutation = useMutation({
    mutationFn: markAllNotificationsRead,
    onSuccess: async () => {
      await Promise.all([notificationHistory.refetch(), storageState.refetch()]);
    },
  });
  const testNotificationMutation = useMutation({
    mutationFn: sendTestNotification,
  });
  const sourceSettingsMutation = useMutation({
    mutationFn: updateSettings,
    onSuccess: async () => {
      await storageState.refetch();
    },
  });
  const firstLaunchMutation = useMutation({
    mutationFn: ({ initialSyncMode, setup }: FirstLaunchSelection) => {
      const storage = storageState.data;
      if (!storage) return Promise.reject(new Error("Storage is not ready"));
      if (storage.offerStartupChoice && setup) {
        const { epicGamesCountry, epicGamesStoreEnabled, ...startup } = setup;
        const validCountry = isStoreCountry(epicGamesCountry);
        return updateSettings({
          ...storage.settings,
          ...startup,
          autostartTarget: "gui",
          initialSyncMode,
          epicGamesStoreEnabled: epicGamesStoreEnabled && validCountry,
          epicGamesCountry: validCountry ? epicGamesCountry : storage.settings.epicGamesCountry,
        });
      }
      return updateSettings({ ...storage.settings, initialSyncMode });
    },
    onSuccess: async () => {
      await storageState.refetch();
    },
  });
  const clearDataMutation = useMutation({
    mutationFn: clearGiveawayData,
    onSuccess: async () => {
      await Promise.all([queryClient.resetQueries({ queryKey: ["notification-history-pages"] }), storageState.refetch()]);
    },
  });
  const sourceStates = storageState.data?.monitor.sourceStates ?? [];
  const formats = storageState.data?.settings;
  const sourceFailures = sourceStates.length
    ? sourceStates.filter(state => state.phase !== "disabled" && state.lastError).flatMap(state => state.lastError ? [state.lastError] : [])
    : storageState.data?.monitor.sourceFailures ?? [];
  const hasStatusError = appState.isError || storageState.isError || sourceFailures.length > 0 ||
    (!sourceStates.length && Boolean(storageState.data?.monitor.lastError));
  const history = useMemo(() => {
    const seen = new Set<string>();
    return (notificationHistory.data?.pages ?? []).flatMap(page => page.items).filter(record => {
      if (seen.has(record.id)) return false;
      seen.add(record.id); return true;
    });
  }, [notificationHistory.data]);
  const loadMoreHistory = useCallback(() => notificationHistory.fetchNextPage({ cancelRefetch: false }), [notificationHistory.fetchNextPage]);
  const retryHistory = useCallback(() => notificationHistory.isFetchNextPageError ? loadMoreHistory() : notificationHistory.refetch(),
    [notificationHistory.isFetchNextPageError, loadMoreHistory, notificationHistory.refetch]);
  const isChecking = Boolean(storageState.data?.monitor.isChecking);
  const clearDataBlocked = checkMutation.isPending || updateInstalling;
  const updateActionBlocked = updateBusy || isChecking || clearDataBlocked || clearDataMutation.isPending;
  const canConfirmUpdate = !updateActionBlocked && updateConfirmation !== null &&
    updates.data?.mode === "enabled" && updates.data.candidate?.token === updateConfirmation.token;
  const isDevelopment = Boolean(appState.data?.isDevelopment);
  const fanaticalAvailable = appState.data?.platform === "windows";

  useLayoutEffect(() => {
    if (!notificationHistory.data || !previewDiagnosticsActive()) return;
    previewDiagnostic("frontend-history-committed", {
      count: history.length,
      firstId: history[0]?.id ?? null,
      firstTitle: history[0]?.title ?? null,
      domFirstId: document.querySelector<HTMLElement>("[data-notification-id]")?.dataset.notificationId ?? null,
    });
  }, [history, notificationHistory.data]);

  useEffect(() => {
    const language = storageState.data?.settings.languageCode;
    if (language && !i18n.language.startsWith(language)) {
      void i18n.changeLanguage(language);
      document.documentElement.lang = language;
    }
  }, [i18n, storageState.data?.settings.languageCode]);

  useEffect(() => {
    let disposed = false;
    const unlisteners: (() => void)[] = [];
    let historyTimer: ReturnType<typeof setTimeout> | null = null;
    const refresh = (event: string) => {
      void queryClient.invalidateQueries({ queryKey: ["storage-snapshot"] });
      if (event !== "history-changed") return;
      previewDiagnostic("frontend-history-refresh-scheduled");
      if (historyTimer !== null) clearTimeout(historyTimer);
      historyTimer = setTimeout(() => {
        previewDiagnostic("frontend-history-refresh-timer-fired");
        historyTimer = null;
        void (async () => {
          const queryKey = ["notification-history-pages"];
          // A first request has no cached data, so invalidation alone would reuse
          // its promise and could commit a page read before this change event.
          if (queryClient.getQueryState(queryKey)?.data === undefined) {
            await queryClient.cancelQueries({ queryKey, exact: true });
          }
          if (!disposed) await queryClient.invalidateQueries({ queryKey, exact: true });
        })();
      }, 80);
    };
    for (const event of ["history-changed", "monitor-changed"]) {
      void listen(event, () => {
        previewDiagnostic(event === "history-changed" ? "frontend-history-event" : "frontend-monitor-event");
        refresh(event);
      }).then(stopListening => {
        if (disposed) stopListening();
        else {
          unlisteners.push(stopListening);
          // Start the first page read after its change listener is already active.
          if (event === "history-changed") setHistorySubscribed(true);
        }
      });
    }
    return () => { disposed = true; if (historyTimer !== null) clearTimeout(historyTimer); unlisteners.forEach(stop => stop()); };
  }, [queryClient]);

  const openSettings = (focusEpicCountry = false) => {
    const settings = storageState.data?.settings;
    if (!settings || settingsSession) return;
    if (!testNotificationMutation.isPending) testNotificationMutation.reset();
    if (!clearDataMutation.isPending) clearDataMutation.reset();
    void logging.refetch();
    setSettingsSession({ settings, focusEpicCountry });
  };

  const closeSettings = useCallback(() => setSettingsSession(null), []);

  const saveSettings = async (settings: AppSettings) => {
    await updateSettings(settings);
    await i18n.changeLanguage(settings.languageCode ?? detectedLanguage());
    document.documentElement.lang = i18n.language;
    await Promise.all([storageState.refetch(), logging.refetch()]);
  };

  const confirmClearData = () => {
    if (clearDataBlocked || clearDataMutation.isPending) return;
    if (window.confirm(t("clearDataConfirm"))) clearDataMutation.mutate();
  };

  const toggleSource = (settingKey: (typeof sources)[number]["settingKey"]) => {
    const settings = storageState.data?.settings;
    if (!settings) return;
    if (settingKey === "epicGamesStoreEnabled" && !settings.epicGamesStoreEnabled && !isStoreCountry(settings.epicGamesCountry)) {
      openSettings(true);
      return;
    }
    sourceSettingsMutation.mutate({
      ...settings,
      [settingKey]: !settings[settingKey],
    });
  };

  const requestInstallUpdate = () => {
    const candidate = updates.data?.candidate;
    if (candidate && !updateActionBlocked) {
      setUpdateConfirmation({ token: candidate.token, version: candidate.version });
    }
  };

  const installConfirmedUpdate = () => {
    if (!canConfirmUpdate || !updateConfirmation) return;
    setUpdateConfirmation(null);
    installUpdateMutation.mutate(updateConfirmation.token);
  };

  const dismissUpdateBanner = () => {
    const candidate = updates.data?.candidate;
    if (candidate && !updateInstalling && !dismissUpdateMutation.isPending) dismissUpdateMutation.mutate(candidate.token);
  };

  return (
    <main className="app-shell" data-app="giveaway-scout">
      {updates.data?.mode === "enabled" && updates.data.candidate && !updates.data.bannerDismissed && (
        <section className="update-banner" role="status" aria-busy={dismissUpdateMutation.isPending}>
          <Bell size={20} aria-hidden="true" />
          <div className="update-banner-message">
            <strong>{t("updateAvailable", { version: updates.data.candidate.version })}</strong>
            {updatePhase === "downloading" && <span>{t("downloadingUpdate", {
              progress: `${formatBytes(updates.data.downloadedBytes, i18n.language)}${updates.data.totalBytes === null ? "" : ` / ${formatBytes(updates.data.totalBytes, i18n.language)}`}`,
            })}</span>}
            {updatePhase === "installing" && <span>{t("installingUpdate")}</span>}
            {(updates.data.lastError || installUpdateMutation.isError) && (
              <span className="setting-error" role="alert">{t("updateFailed")}</span>
            )}
            {dismissUpdateMutation.isPending && <span>{t("dismissingUpdateNotification")}</span>}
            {dismissUpdateMutation.isError && dismissUpdateMutation.variables === updates.data.candidate.token && (
              <span className="setting-error" role="alert">{t("dismissUpdateNotificationFailed")}</span>
            )}
          </div>
          <button
            className="primary-button update-banner-action"
            type="button"
            aria-haspopup="dialog"
            disabled={updateActionBlocked}
            onClick={requestInstallUpdate}
          >
            {updateInstalling && <LoaderCircle className="spinner" size={16} aria-hidden="true" />}
            {t(updateInstalling ? "updating" : "updateNow")}
          </button>
          <button className="update-banner-dismiss" type="button"
            aria-label={t("dismissUpdateNotification")} title={t("dismissUpdateNotification")}
            disabled={updateInstalling || dismissUpdateMutation.isPending}
            onClick={dismissUpdateBanner}>
            <X size={18} aria-hidden="true" />
          </button>
        </section>
      )}

      <section className="status-panel" aria-live="polite">
        <div className={`connection-dot ${hasStatusError ? "error" : ""}`} />
        <div>
          <strong>
            {appState.isPending || storageState.isPending
              ? t("statusStarting")
              : appState.isError || storageState.isError
                ? t("statusUnavailable")
                : storageState.data?.initialSyncChoiceRequired
                  ? t("statusWaitingInitialMode")
                  : isChecking
                    ? t("statusChecking")
                    : t(sourceFailures.length ? "statusPartial" : "statusActive")}
          </strong>
          {storageState.data?.monitor.lastSuccessfulCheckUtc && (
            <span>
              {t("lastSuccessfulCheck")}: {formatDateTime(storageState.data.monitor.lastSuccessfulCheckUtc, formats)}
            </span>
          )}
          {sourceFailures.length > 0 && <span className="status-error">{t("sourceProblemCount", { count: sourceFailures.length })}</span>}
          {!sourceStates.length && storageState.data?.monitor.lastError && sourceFailures.length === 0 && (
            <span className="status-error">{t("lastCheckError")}: {t("checkFailed")}</span>
          )}
          {logging.data?.restartRequired && <span className="logging-status" role="status">{t("logRestartRequired")}</span>}
          {logging.data?.lastError && <span className="logging-status setting-error" role="alert">{t(
            logging.data.usingFallback ? "logFallbackStatus" : logging.data.activeFilePath ? "logWriteErrorStatus" : "logDisabledStatus",
          )}</span>}
        </div>
        <div className="status-actions">
          {(appState.isPending || storageState.isPending || isChecking) && (
            <LoaderCircle className="spinner" size={19} aria-hidden="true" />
          )}
          <button
            className="header-button"
            disabled={!storageReady}
            onClick={() => openSettings()}
            type="button"
          >
            <Settings size={17} aria-hidden="true" />
            {t("settings")}
          </button>
        </div>
      </section>

      {storageState.data?.databaseRecovery && (
        <section className="recovery-panel" role="alert">
          <AlertTriangle size={21} aria-hidden="true" />
          <div>
            <strong>{t("databaseRecoveryTitle")}</strong>
            <p>{t("databaseRecoveryDescription")}</p>
            <span>{t("databaseRecoveryBackup")}</span>
            <code>{storageState.data.databaseRecovery.backupPath}</code>
            <small>{t("databaseRecoveryAction")}</small>
          </div>
        </section>
      )}

      <div className="content-grid">
        <section className="card sources-card">
          <div className="section-heading">
            <div>
              <h2>{t("sources")}</h2>
            </div>
            <RadioTower size={20} aria-hidden="true" />
          </div>

          <div className="source-list">
            {orderedSources(storageState.data?.settings.sourceDisplayOrder).map((source) => {
              const unavailable = source.source === "fanatical" && !fanaticalAvailable;
              const enabled = !unavailable && Boolean(storageState.data?.settings[source.settingKey]);
              const state = sourceStates.find(state => state.source === source.source);
              const phase = enabled ? (state?.phase ?? "waiting") : "disabled";
              return (
                <div className="source-entry" key={source.source} data-source={source.source}>
                  <button
                    role="checkbox"
                    aria-checked={enabled}
                    aria-label={source.name}
                    className="source-row"
                    disabled={unavailable || !storageReady || sourceSettingsMutation.isPending}
                    onClick={() => toggleSource(source.settingKey)}
                    type="button"
                  >
                    <span className={`source-check ${enabled ? "" : "disabled"}`} aria-hidden="true">
                      {enabled && <Check size={15} />}
                    </span>
                    <div>
                      <strong>{source.name}</strong>
                      <span>{t(unavailable ? "fanaticalUnavailable" : source.descriptionKey)}</span>
                    </div>
                    <span className={`source-phase phase-${phase}`}>{t(`sourcePhase.${phase}`)}</span>
                  </button>
                  {(state?.lastError || Boolean(state?.unresolvedLinks)) && (
                    <div className="source-health">
                      <details
                        className="source-details"
                        onToggle={({ currentTarget }) => {
                          if (currentTarget.open) {
                            currentTarget.closest(".source-entry")?.scrollIntoView({ block: "nearest" });
                          }
                        }}
                      >
                        <summary>{t("sourceDetails")}</summary>
                        {state?.lastError && <p className="setting-error">{sourceFailureText(state.lastError, t)}</p>}
                        {Boolean(state?.unresolvedLinks) && <p>{t("sourceUnresolvedLinks", { count: state?.unresolvedLinks })}</p>}
                      </details>
                    </div>
                  )}
                </div>
              );
            })}
          </div>
          {sourceSettingsMutation.isError && (
            <p className="monitor-message error">{t("sourceUpdateError")}</p>
          )}

          <div className="source-actions">
            <button
              className="primary-button"
              disabled={
                !storageReady ||
                checkMutation.isPending ||
                clearDataMutation.isPending ||
                updateInstalling
              }
              onClick={() => checkMutation.mutate()}
              title={!storageReady ? t("checkUnavailable") : undefined}
              type="button"
            >
              {checkMutation.isPending ? t("checkingNow") : t("checkNow")}
            </button>
          </div>
          {checkMutation.isError && (
            <p className="monitor-message error">{t("checkFailed")}</p>
          )}
          {checkMutation.data && (
            <p className="monitor-message" role="status">
              {t("checkStarted", { count: checkMutation.data.startedSources.length, running: checkMutation.data.alreadyRunningSources.length })}
            </p>
          )}
        </section>

        <section className="card history-card">
          <div className="section-heading">
            <div>
              <h2>{t("history")}</h2>
            </div>
            <History size={20} aria-hidden="true" />
          </div>

          <div className="history-toolbar">
            <span>
              {t("unreadCount", {
                count: storageState.data?.counts.unreadNotifications ?? 0,
              })}
            </span>
            <button
              className="secondary-button"
              disabled={
                markAllReadMutation.isPending ||
                (storageState.data?.counts.unreadNotifications ?? 0) === 0
              }
              onClick={() => markAllReadMutation.mutate()}
              type="button"
            >
              {t("markAllRead")}
            </button>
          </div>

          {notificationHistory.isPending ? (
            <div className="empty-state"><LoaderCircle className="spinner" size={25} aria-hidden="true" /><p>{t("historyLoading")}</p></div>
          ) : notificationHistory.isError && history.length === 0 ? (
            <div className="empty-state error-state"><History size={28} aria-hidden="true" /><p>{t("historyUnavailable")}</p>
              <button className="secondary-button history-retry" type="button" onClick={() => void notificationHistory.refetch()}>{t("historyRetry")}</button>
            </div>
          ) : history.length === 0 ? (
            <div className="empty-state"><History size={28} aria-hidden="true" /><p>{t("emptyHistory")}</p></div>
          ) : (
            <VirtualHistoryList records={history} totalCount={storageState.data?.counts.notificationHistory ?? history.length}
              label={t("history")} layoutKey={`${i18n.language}:${formats?.dateFormat}:${formats?.timeFormat}`}
              hasMore={Boolean(notificationHistory.hasNextPage)}
              fetching={notificationHistory.isFetching} loadingMore={notificationHistory.isFetchingNextPage}
              error={notificationHistory.isFetchNextPageError || notificationHistory.isRefetchError}
              loadingText={t("historyLoadingMore")} errorText={t("historyPageUnavailable")} retryText={t("historyRetry")}
              onLoadMore={loadMoreHistory} onRetry={retryHistory}
              renderRow={(notification, rowProps) => {
                const detectors = notificationDetectorNames(notification);
                const storeAndOrigin = notificationStoreAndOrigin(
                  notification, t("unknownPlatform"), t("unknownSource"), t("mobilePlatform"),
                );
                const hiddenAdult = notification.trackingKey?.startsWith("GamesForFarm:hidden18:");
                const title = hiddenAdult
                  ? t(notification.kind === "raffle" ? "hiddenAdultRaffle" : "hiddenAdultGiveaway")
                  : notification.title;
                const openLabel = t(hiddenAdult ? "openGiveawayList" : "openNotification");
                return (
                  <article {...rowProps} className={`history-item ${notification.readAtUtc ? "" : "unread"}`} key={notification.id} data-notification-id={notification.id}>
                    <div className="history-item-layout">
                    <button
                      className="history-open"
                      disabled={openNotificationMutation.isPending && openNotificationMutation.variables === notification.id}
                      onClick={event => { event.currentTarget.blur(); openNotificationMutation.mutate(notification.id); }}
                      title={openLabel}
                      type="button"
                    >
                      <span className="history-item-main">
                        <span className="history-item-title">
                          {!notification.readAtUtc && <span className="unread-dot" aria-label={t("unread")} />}
                          <strong>{title}</strong>
                        </span>
                        <small>
                          {storeAndOrigin}{detectors ? ` · ${t("foundVia", { sources: detectors })}` : ""} · {hiddenAdult ? openLabel : t(`kind.${notification.kind}`)}
                        </small>
                        {notification.claimPageTitle && <small className="history-claim-page">
                          {t("claimOnPage", { title: notification.claimPageTitle })}
                        </small>}
                        {notification.expiresAtUtc && <time className="history-expiry" dateTime={notification.expiresAtUtc}>
                          {t("giveawayExpiresAt", { date: formatDateTime(notification.expiresAtUtc, formats) })}
                        </time>}
                      </span>
                    </button>
                    <div className="history-item-actions">
                      <time dateTime={notification.receivedAtUtc}>{formatDateTime(notification.receivedAtUtc, formats)}</time>
                      {!notification.readAtUtc && <button className="mark-read-button secondary-button" type="button" disabled={markReadMutation.isPending && markReadMutation.variables === notification.id} onClick={() => markReadMutation.mutate(notification.id)}>{t("markRead")}</button>}
                    </div>
                    </div>
                  </article>
                );
              }} />
          )}
          {markReadMutation.isError && <p className="monitor-message error">{t("markReadError")}</p>}
          {openNotificationMutation.isError && (
            <p className="monitor-message error">{t("openNotificationError")}</p>
          )}
        </section>
      </div>

      {settingsSession && (
        <SettingsDialog
          initialSettings={settingsSession.settings}
          focusEpicCountry={settingsSession.focusEpicCountry}
          storageReady={storageReady}
          isDevelopment={isDevelopment}
          cliAutostartAvailable={appState.data?.cliAutostartAvailable === true}
          fanaticalAvailable={fanaticalAvailable}
          version={appState.data?.version}
          logging={{ data: logging.data, isPending: logging.isPending, isError: logging.isError }}
          updates={{
            snapshot: updates.data,
            busy: updateBusy,
            installing: updateInstalling,
            actionBlocked: updateActionBlocked,
            requestFailed: checkUpdatesMutation.isError || installUpdateMutation.isError,
            check: () => checkUpdatesMutation.mutate(),
            requestInstall: requestInstallUpdate,
          }}
          savedData={{
            sizeBytes: storageState.data?.dataSizeBytes ?? 0,
            trackedGiveaways: storageState.data?.counts.trackedGiveaways ?? 0,
            blocked: clearDataBlocked,
            clearing: clearDataMutation.isPending,
            cleared: clearDataMutation.isSuccess,
            failed: clearDataMutation.isError,
            error: clearDataMutation.error,
            confirmClear: confirmClearData,
          }}
          testNotification={{
            pending: testNotificationMutation.isPending,
            sent: testNotificationMutation.isSuccess,
            failed: testNotificationMutation.isError,
            error: testNotificationMutation.error,
            send: () => testNotificationMutation.mutate(),
          }}
          updateConfirmationOpen={updateConfirmation !== null}
          onSave={saveSettings}
          onClose={closeSettings}
        />
      )}

      {updateConfirmation && (
        <InstallUpdateDialog
          version={updateConfirmation.version}
          canInstall={canConfirmUpdate}
          onCancel={() => setUpdateConfirmation(null)}
          onInstall={installConfirmedUpdate}
        />
      )}

      {storageState.data?.initialSyncChoiceRequired && (
        <FirstLaunchDialog
          offerStartupChoice={storageState.data.offerStartupChoice === true}
          initialSteamCountry={isStoreCountry(storageState.data.settings.steamCountry)
            ? storageState.data.settings.steamCountry
            : null}
          initialEpicCountry={isStoreCountry(storageState.data.settings.epicGamesCountry)
            ? storageState.data.settings.epicGamesCountry
            : null}
          initialEpicEnabled={storageState.data.settings.epicGamesStoreEnabled}
          pending={firstLaunchMutation.isPending}
          failed={firstLaunchMutation.isError}
          onStart={(selection) => firstLaunchMutation.mutate(selection)}
        />
      )}
    </main>
  );
}

export default App;
