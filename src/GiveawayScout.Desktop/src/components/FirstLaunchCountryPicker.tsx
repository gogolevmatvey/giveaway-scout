import { useLayoutEffect, useRef, useState, type KeyboardEvent } from "react";
import { useTranslation } from "react-i18next";
import type { SelectOption } from "./Select";

interface FirstLaunchCountryPickerProps {
  countries: readonly SelectOption[];
  country: string | null;
  onChoose: (country: string) => void;
  onBack: () => void;
}

export function FirstLaunchCountryPicker({ countries, country, onChoose, onBack }: FirstLaunchCountryPickerProps) {
  const { t, i18n } = useTranslation();
  const searchRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const previousQuery = useRef<string | null>(null);
  const [query, setQuery] = useState("");
  const [activeCountry, setActiveCountry] = useState<string | null>(null);
  const locale = i18n.language.startsWith("ru") ? "ru" : "en";
  const search = query.trim().toLocaleLowerCase(locale);
  const exactCode = countries.find(({ value }) => value.toLowerCase() === search);
  const matches = exactCode ? [exactCode] : countries.filter(({ label, value }) =>
    label.toLocaleLowerCase(locale).includes(search) || value.toLowerCase().includes(search));
  const selectedIndex = matches.findIndex(({ value }) => value === country);
  const navigatedIndex = matches.findIndex(({ value }) => value === activeCountry);
  const activeIndex = navigatedIndex === -1 && search && matches.length > 0 ? 0 : navigatedIndex;
  const active = matches[activeIndex];

  useLayoutEffect(() => {
    searchRef.current?.focus();
  }, []);

  useLayoutEffect(() => {
    const list = listRef.current;
    const resetScroll = previousQuery.current !== query;
    previousQuery.current = query;
    if (!list) return;
    if (!list.firstElementChild) {
      list.scrollTop = 0;
      return;
    }

    const rowHeight = list.firstElementChild.getBoundingClientRect().height;
    const gap = Number.parseFloat(getComputedStyle(list).rowGap);
    const rowStride = rowHeight + gap;
    const viewportHeight = list.clientHeight;
    const visibleRows = Math.max(1, Math.floor((viewportHeight + gap) / rowStride));
    if (resetScroll) {
      const contextRows = Math.floor((visibleRows - 1) / 2);
      const startIndex = search ? 0 : selectedIndex;
      list.scrollTop = Math.max(0, startIndex - contextRows) * rowStride;
      return;
    }

    if (activeIndex === -1) return;
    const activeTop = activeIndex * rowStride;
    if (activeTop < list.scrollTop) list.scrollTop = activeTop;
    else if (activeTop + rowHeight > list.scrollTop + viewportHeight) {
      list.scrollTop = Math.max(0, activeIndex - visibleRows + 1) * rowStride;
    }
  }, [activeIndex, matches.length, query, search, selectedIndex]);

  function navigate(event: KeyboardEvent<HTMLInputElement>) {
    if (event.nativeEvent.isComposing) return;
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      if (matches.length === 0) return;
      const step = event.key === "ArrowDown" ? 1 : -1;
      let next = (activeIndex + step + matches.length) % matches.length;
      if (activeIndex === -1) {
        next = selectedIndex !== -1 ? selectedIndex : step === 1 ? 0 : matches.length - 1;
      }
      setActiveCountry(matches[next].value);
    } else if (event.key === "Enter") {
      event.preventDefault();
      if (active) onChoose(active.value);
    }
  }

  return (
    <div className="first-launch-country-picker" onKeyDown={(event) => {
      if (event.key === "Escape" && !event.nativeEvent.isComposing) {
        event.preventDefault();
        event.stopPropagation();
        onBack();
      }
    }}>
      <h2 id="first-launch-title">{t("epicGamesCountry")}</h2>
      <p id="first-launch-country-hint" className="first-launch-country-hint">{t("firstLaunchEpicCountryHint")}</p>
      <label htmlFor="first-launch-country-search">{t("firstLaunchCountrySearch")}</label>
      <input id="first-launch-country-search" ref={searchRef} type="search" role="combobox"
        className="first-launch-country-search"
        autoComplete="off" aria-autocomplete="list" aria-expanded="true" aria-controls="first-launch-country-list"
        aria-activedescendant={active ? `first-launch-country-option-${active.value}` : undefined}
        value={query} onChange={(event) => {
          setQuery(event.target.value);
          setActiveCountry(null);
        }}
        onKeyDown={navigate} />
      <div className="first-launch-country-list-frame">
        <div id="first-launch-country-list" ref={listRef} role="listbox" aria-label={t("epicGamesCountry")}
          className="first-launch-country-list app-scrollbar">
          {matches.map(({ label, value }) => (
            <button key={value} id={`first-launch-country-option-${value}`}
              className="first-launch-country-option" type="button" role="option" tabIndex={-1}
              aria-label={label} aria-selected={value === country}
              data-country={value} data-active={active?.value === value}
              onMouseDown={(event) => event.preventDefault()} onClick={() => onChoose(value)}>
              <span className="first-launch-country-option-name">{label}</span>
              <small className="first-launch-country-option-code">{value}</small>
            </button>
          ))}
        </div>
      </div>
      {matches.length === 0 && <p className="first-launch-country-empty" role="status">{t("firstLaunchCountryNoResults")}</p>}
      <button id="first-launch-country-back" type="button" className="secondary-button first-launch-country-back" onClick={onBack}>
        {t("firstLaunchBack")}
      </button>
    </div>
  );
}
