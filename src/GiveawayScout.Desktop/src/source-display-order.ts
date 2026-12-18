import type { GiveawaySource } from "./api";
import { sourceCatalog } from "./history";

const defaultSourceOrder: readonly GiveawaySource[] = [
  "steamDb", "freeSteamKeys", "gamerPower", "giveeClub", "gamesForFarm", "zeros", "fanatical", "epicGamesStore",
];

const catalogBySource = new Map(sourceCatalog.map(source => [source.source, source]));
const defaults = [...new Set([...defaultSourceOrder, ...catalogBySource.keys()])];

export function orderedSources(preferred?: readonly GiveawaySource[]) {
  return [...new Set([...(preferred ?? []), ...defaults])]
    .flatMap(id => {
      const source = catalogBySource.get(id);
      return source ? [source] : [];
    });
}

function equalSourceOrder(left: readonly GiveawaySource[], right: readonly GiveawaySource[]): boolean {
  return left.length === right.length && left.every((source, index) => source === right[index]);
}

export function moveSource(
  order: readonly GiveawaySource[],
  source: GiveawaySource,
  destination: number,
): GiveawaySource[] | null {
  const from = order.indexOf(source);
  if (from < 0 || destination < 0 || destination >= order.length || from === destination) return null;
  const updated = [...order];
  updated.splice(from, 1);
  updated.splice(destination, 0, source);
  return updated;
}

function equalDisplayedOrder(
  left: GiveawaySource[] | undefined,
  right: GiveawaySource[] | undefined,
): boolean {
  return equalSourceOrder(
    orderedSources(left).map(({ source }) => source),
    orderedSources(right).map(({ source }) => source),
  );
}

export function sourceOrderHasChanges(
  baseline: GiveawaySource[] | undefined,
  draft: GiveawaySource[] | undefined,
): boolean {
  if (baseline?.length && !draft?.length) return true;
  return !equalDisplayedOrder(baseline, draft);
}

export function saveSourceOrder(
  order: GiveawaySource[] | undefined,
  baseline?: GiveawaySource[],
): GiveawaySource[] {
  if (!order?.length) return [];
  if (equalDisplayedOrder(order, baseline)) return baseline ?? [];
  return equalDisplayedOrder(order, undefined) ? [] : order;
}
