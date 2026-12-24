import { useMemo } from "react";
import { useTranslation } from "react-i18next";
import type { AppSettings, GiveawaySource } from "../../api";
import { storeCountryOptions } from "../../store-country";
import { orderedSources } from "../../source-display-order";
import { isIntegerInRange, type SourceIntervalDraft } from "../../settings-draft";
import { Select } from "../Select";
import { SourceOrderEditor } from "./SourceOrderEditor";

export const epicGamesCountryId = "epic-games-country";
export const editSourceOrderId = "edit-source-order";

interface SourcesSettingsProps {
  hidden: boolean;
  fanaticalAvailable: boolean;
  locked: boolean;
  editingOrder: boolean;
  onEditOrder: () => void;
  onFinishOrder: () => void;
  settingsDraft: AppSettings;
  intervalValues: SourceIntervalDraft;
  epicCountryIsValid: boolean;
  onDraftChange: (changes: Partial<AppSettings>) => void;
  onIntervalChange: (source: GiveawaySource, value: string) => void;
}

export function SourcesSettings({
  hidden, locked, editingOrder, onEditOrder, onFinishOrder, fanaticalAvailable,
  settingsDraft, intervalValues, epicCountryIsValid, onDraftChange, onIntervalChange,
}: SourcesSettingsProps) {
  const { t, i18n } = useTranslation();
  const countries = useMemo(() => [
    { value: "", label: t("storeCountryPlaceholder") }, ...storeCountryOptions(i18n.language),
  ], [t, i18n.language]);
  return (
    <section className="settings-panel" role="tabpanel" id="settings-panel-sources"
      aria-labelledby="settings-tab-sources" hidden={hidden}>
      {!editingOrder && (
        <div className="settings-group setting-card-block" role="group" aria-labelledby="store-countries-heading">
          <h3 id="store-countries-heading" className="setting-card-heading">{t("storeCountries")}</h3>
          <div className="store-countries">
            <div>
              <label htmlFor="steam-country">Steam</label>
              <Select id="steam-country" label={t("steamCountry")} options={countries}
                value={settingsDraft.steamCountry ?? ""}
                onValueChange={country => onDraftChange({ steamCountry: country || null })} />
            </div>
            <div>
              <label htmlFor={epicGamesCountryId}>Epic Games Store</label>
              <Select id={epicGamesCountryId} label={t("epicGamesCountry")} options={countries}
                value={settingsDraft.epicGamesCountry ?? ""}
                onValueChange={country => onDraftChange({ epicGamesCountry: country || null })}
                invalid={!epicCountryIsValid}
                describedBy={!epicCountryIsValid ? "epic-country-required" : undefined} />
              {!epicCountryIsValid && <p id="epic-country-required" className="setting-error">{t("epicGamesCountryRequired")}</p>}
            </div>
          </div>
        </div>
      )}
      <fieldset className="settings-group source-interval-settings">
        <legend>{t("sourcesAndIntervals")}</legend>
        {editingOrder ? (
          <SourceOrderEditor
            order={settingsDraft.sourceDisplayOrder}
            locked={locked}
            onChange={sourceDisplayOrder => onDraftChange({ sourceDisplayOrder })}
            onDone={onFinishOrder}
          />
        ) : (
          <>
            <div className="source-order-toolbar">
              <p className="setting-hint" id="source-interval-range">{t("intervalHint")}</p>
              <button id={editSourceOrderId} className="secondary-button" type="button"
                data-testid="edit-source-order" disabled={locked} onClick={onEditOrder}>{t("sourceOrderEdit")}</button>
            </div>
            {orderedSources(settingsDraft.sourceDisplayOrder).map(({ source, name, settingKey }) => {
              const valid = isIntegerInRange(intervalValues[source], 5, 1_440);
              const unavailable = source === "fanatical" && !fanaticalAvailable;
              return (
                <div className="source-setting setting-card" key={source} data-source-setting={source}>
                  <div className="source-setting-row">
                    <div className="setting-card-copy">
                    <label className="check-setting" htmlFor={`source-enabled-${source}`}>
                      <input id={`source-enabled-${source}`} type="checkbox" checked={!unavailable && settingsDraft[settingKey]}
                        disabled={unavailable} aria-describedby={unavailable ? "fanatical-hint" : undefined}
                        onChange={event => onDraftChange({ [settingKey]: event.target.checked })} />
                      <span>{name}</span>
                    </label>
                    {unavailable && <div className="source-setting-note">
                      <span className="setting-hint" id="fanatical-hint">{t("fanaticalUnavailable")}</span>
                    </div>}
                    {source === "gamerPower" && <div className="source-setting-note">
                      <a className="setting-hint" href="https://www.gamerpower.com/" target="_blank" rel="noopener noreferrer">
                        {t("gamerPowerAttribution")}
                      </a>
                    </div>}
                    <small id={`check-interval-${source}-hint`} className="setting-error" hidden={valid}>
                      {t("intervalError")}
                    </small>
                    </div>
                    <div className="source-setting-interval">
                      <input aria-label={t("sourceIntervalLabel", { source: name })}
                      aria-describedby={`source-interval-range${valid ? "" : ` check-interval-${source}-hint`}`}
                      aria-invalid={!valid}
                      disabled={unavailable}
                      id={`check-interval-${source}`}
                      inputMode="numeric"
                      max={1_440}
                      min={5}
                      onChange={(event) => onIntervalChange(source, event.target.value)}
                      type="number"
                      value={intervalValues[source]}
                    />
                      <span aria-hidden="true">{t("minutesUnit")}</span>
                    </div>
                  </div>
                </div>
              );
            })}
          </>
        )}
      </fieldset>
    </section>
  );
}
