import { useLayoutEffect, useMemo, useRef, useState } from "react";
import { ChevronRight } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { AppSettings, InitialSyncMode } from "../api";
import { storeCountryOptions } from "../store-country";
import { FirstLaunchCountryPicker } from "./FirstLaunchCountryPicker";

type FirstSetupChoices = Pick<AppSettings,
  "startAtLogin" | "startInTray" | "keepRunningInTray" | "steamCountry" | "epicGamesCountry" | "epicGamesStoreEnabled">;
type CountryPickerOrigin = "enableEpic" | "epic" | "steam";

export interface FirstLaunchSelection {
  initialSyncMode: InitialSyncMode;
  setup?: FirstSetupChoices;
}

interface FirstLaunchDialogProps {
  offerStartupChoice: boolean;
  initialSteamCountry: string | null;
  initialEpicCountry: string | null;
  initialEpicEnabled: boolean;
  pending: boolean;
  failed: boolean;
  onStart: (selection: FirstLaunchSelection) => void;
}

export function FirstLaunchDialog({
  offerStartupChoice, initialSteamCountry, initialEpicCountry, initialEpicEnabled, pending, failed, onStart,
}: FirstLaunchDialogProps) {
  const { t, i18n } = useTranslation();
  const dialogRef = useRef<HTMLDialogElement>(null);
  const titleRef = useRef<HTMLHeadingElement>(null);
  const epicEnabledRef = useRef<HTMLInputElement>(null);
  const epicCountryRef = useRef<HTMLButtonElement>(null);
  const steamCountryRef = useRef<HTMLButtonElement>(null);
  const returnFromPicker = useRef<CountryPickerOrigin | null>(null);
  const [startAtLogin, setStartAtLogin] = useState(true);
  const [startInTray, setStartInTray] = useState(false);
  const [keepRunningInTray, setKeepRunningInTray] = useState(true);
  const [steamCountry, setSteamCountry] = useState(initialSteamCountry);
  const [epicGamesCountry, setEpicGamesCountry] = useState(initialEpicCountry);
  const [epicGamesStoreEnabled, setEpicGamesStoreEnabled] = useState(initialEpicEnabled && initialEpicCountry !== null);
  const [countryPicker, setCountryPicker] = useState<CountryPickerOrigin | null>(null);
  const countries = useMemo(() => offerStartupChoice ? storeCountryOptions(i18n.language) : [],
    [offerStartupChoice, i18n.language]);
  const countryName = (country: string | null) =>
    countries.find(({ value }) => value === country)?.label ?? t("storeCountryPlaceholder");

  useLayoutEffect(() => {
    const dialog = dialogRef.current;
    dialog?.showModal();
    titleRef.current?.focus();
    return () => dialog?.close();
  }, []);

  useLayoutEffect(() => {
    if (countryPicker !== null || returnFromPicker.current === null) return;
    const target = { enableEpic: epicEnabledRef, epic: epicCountryRef, steam: steamCountryRef }[returnFromPicker.current];
    returnFromPicker.current = null;
    target.current?.focus();
  }, [countryPicker]);

  function openCountryPicker(origin: CountryPickerOrigin) {
    returnFromPicker.current = origin;
    setCountryPicker(origin);
  }

  function chooseCountry(country: string) {
    if (countryPicker === "steam") setSteamCountry(country);
    else {
      setEpicGamesCountry(country);
      if (countryPicker === "enableEpic") setEpicGamesStoreEnabled(true);
    }
    setCountryPicker(null);
  }

  function start(initialSyncMode: InitialSyncMode) {
    if (offerStartupChoice) {
      onStart({
        initialSyncMode,
        setup: { startAtLogin, startInTray, keepRunningInTray, steamCountry, epicGamesCountry, epicGamesStoreEnabled },
      });
    } else {
      onStart({ initialSyncMode });
    }
  }

  return (
    <dialog
      ref={dialogRef}
      className="settings-dialog first-launch-dialog app-scrollbar"
      aria-labelledby="first-launch-title"
      aria-describedby={countryPicker ? "first-launch-country-hint" : "first-launch-save-hint"}
      data-first-launch-view={countryPicker ? "country" : "setup"}
      onCancel={(event) => {
        event.preventDefault();
        if (countryPicker) setCountryPicker(null);
      }}
    >
      {countryPicker ? (
        <FirstLaunchCountryPicker countries={countries}
          label={t(countryPicker === "steam" ? "steamCountry" : "epicGamesCountry")}
          country={countryPicker === "steam" ? steamCountry : epicGamesCountry}
          onChoose={chooseCountry} onBack={() => setCountryPicker(null)} />
      ) : (
        <>
          <h2 id="first-launch-title" ref={titleRef} tabIndex={-1}>
            {t(offerStartupChoice ? "firstLaunchSetupTitle" : "firstLaunchTitle")}
          </h2>

          {offerStartupChoice && (
            <section className="first-launch-startup" aria-labelledby="first-launch-startup-title">
              <h3 id="first-launch-startup-title">{t("systemBehavior")}</h3>
              <label className="check-setting first-launch-autostart" htmlFor="first-launch-start-at-login">
                <input id="first-launch-start-at-login" type="checkbox" checked={startAtLogin}
                  disabled={pending} onChange={(event) => setStartAtLogin(event.target.checked)} />
                {t("firstLaunchWindowsLogin")}
              </label>
              <div className="first-launch-startup-options">
                <fieldset disabled={pending || !startAtLogin}>
                  <legend>{t("firstLaunchWindowMode")}</legend>
                  <label htmlFor="first-launch-window">
                    <input id="first-launch-window" type="radio" name="first-launch-window-mode"
                      checked={!startInTray} onChange={() => setStartInTray(false)} />
                    {t("firstLaunchOpenWindow")}
                  </label>
                  <label htmlFor="first-launch-tray">
                    <input id="first-launch-tray" type="radio" name="first-launch-window-mode"
                      checked={startInTray} onChange={() => setStartInTray(true)} />
                    {t("firstLaunchStartInTray")}
                  </label>
                </fieldset>
                <fieldset disabled={pending}>
                  <legend>{t("firstLaunchCloseBehavior")}</legend>
                  <label htmlFor="first-launch-close-hide">
                    <input id="first-launch-close-hide" type="radio" name="first-launch-close-behavior"
                      checked={keepRunningInTray} onChange={() => setKeepRunningInTray(true)} />
                    {t("firstLaunchHideInTray")}
                  </label>
                  <label htmlFor="first-launch-close-exit">
                    <input id="first-launch-close-exit" type="radio" name="first-launch-close-behavior"
                      checked={!keepRunningInTray} onChange={() => setKeepRunningInTray(false)} />
                    {t("firstLaunchQuit")}
                  </label>
                </fieldset>
              </div>
            </section>
          )}

          {offerStartupChoice && (
            <section className="first-launch-stores" aria-labelledby="first-launch-stores-title">
              <h3 id="first-launch-stores-title">{t("storeCountries")}</h3>
              <div className="first-launch-store">
                <label id="first-launch-steam-label" htmlFor="first-launch-steam-country">Steam</label>
                <button id="first-launch-steam-country" ref={steamCountryRef} className="secondary-button" type="button"
                  data-value={steamCountry ?? ""} disabled={pending}
                  aria-labelledby="first-launch-steam-label first-launch-steam-country"
                  onClick={() => openCountryPicker("steam")}>
                  <span>{countryName(steamCountry)}</span>
                  <ChevronRight size={15} aria-hidden="true" />
                </button>
              </div>
              <div className="first-launch-store first-launch-epic">
                <label className="check-setting" htmlFor="first-launch-epic-enabled">
                  <input id="first-launch-epic-enabled" ref={epicEnabledRef} type="checkbox" checked={epicGamesStoreEnabled}
                    disabled={pending} data-country={epicGamesCountry ?? ""} aria-describedby="first-launch-epic-country-hint"
                    onChange={(event) => {
                      if (event.target.checked && !epicGamesCountry) openCountryPicker("enableEpic");
                      else setEpicGamesStoreEnabled(event.target.checked);
                    }} />
                  <span id="first-launch-epic-title">{t("firstLaunchEpicEnabled")}</span>
                </label>
                {epicGamesStoreEnabled ? (
                  <button id="first-launch-epic-country" ref={epicCountryRef} className="secondary-button" type="button"
                    data-value={epicGamesCountry ?? ""} data-country={epicGamesCountry ?? ""} disabled={pending}
                    aria-labelledby="first-launch-epic-title first-launch-epic-country"
                    onClick={() => openCountryPicker("epic")}>
                    <span id="first-launch-epic-country-hint">{countryName(epicGamesCountry)}</span>
                    <ChevronRight size={15} aria-hidden="true" />
                  </button>
                ) : <p id="first-launch-epic-country-hint">{t("firstLaunchEpicOff")}</p>}
              </div>
            </section>
          )}

          <section className="first-launch-notifications" aria-labelledby="first-launch-notifications-title">
            <h3 id="first-launch-notifications-title">{t("firstLaunchNotifications")}</h3>
            <p id="first-launch-save-hint">{t("firstLaunchStartHint")}</p>
            <div className="first-launch-actions">
              {(["silent", "notifyCurrent"] as const).map((mode) => (
                <button key={mode} type="button" className={mode === "silent" ? "primary-button" : "secondary-button"}
                  aria-describedby="first-launch-save-hint"
                  data-first-launch-mode={mode} disabled={pending} onClick={() => start(mode)}>
                  <span id={`first-launch-${mode}-name`}>{t(`initialSyncModeName.${mode}`)}</span>
                </button>
              ))}
            </div>
          </section>
          {pending && <p className="first-launch-status" role="status">{t("saving")}</p>}
          {failed && <p className="dialog-error first-launch-status" role="alert">{t("initialSyncModeSaveError")}</p>}
        </>
      )}
    </dialog>
  );
}
