import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type PointerEvent as ReactPointerEvent } from "react";
import { ChevronDown, ChevronUp, GripVertical } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { GiveawaySource } from "../../api";
import { moveSource, orderedSources } from "../../source-display-order";

type RowControl = "handle" | "up" | "down";

interface DropTarget {
  source: GiveawaySource;
  side: "before" | "after";
}

interface PointerDrag {
  id: number;
  source: GiveawaySource;
  handle: HTMLButtonElement;
  startX: number;
  startY: number;
  x: number;
  y: number;
  active: boolean;
}

interface SourceOrderEditorProps {
  order: GiveawaySource[] | undefined;
  locked: boolean;
  onChange: (order: GiveawaySource[]) => void;
  onDone: () => void;
}

export function SourceOrderEditor({ order, locked, onChange, onDone }: SourceOrderEditorProps) {
  const { t } = useTranslation();
  const listRef = useRef<HTMLDivElement>(null);
  const pointerDrag = useRef<PointerDrag | null>(null);
  const animationFrame = useRef<number | null>(null);
  const scrollStep = useRef(0);
  const focusRequest = useRef<{ source: GiveawaySource; control: RowControl } | null>(null);
  const [dropTarget, setDropTarget] = useState<DropTarget | null>(null);
  const [announcement, setAnnouncement] = useState("");
  const sources = useMemo(() => orderedSources(order), [order]);
  const ids = sources.map(item => item.source);

  useLayoutEffect(() => {
    listRef.current?.querySelector<HTMLButtonElement>('[data-order-control="handle"]')
      ?.focus({ preventScroll: true });
  }, []);

  useLayoutEffect(() => {
    const target = focusRequest.current;
    if (!target) return;
    focusRequest.current = null;
    const button = listRef.current?.querySelector<HTMLButtonElement>(
      `[data-source-order-item="${target.source}"] [data-order-control="${target.control}"]`,
    );
    button?.focus({ preventScroll: true });
    button?.scrollIntoView({ block: "nearest" });
  }, [sources]);

  const stopScrolling = useCallback(() => {
    if (animationFrame.current !== null) cancelAnimationFrame(animationFrame.current);
    animationFrame.current = null;
  }, []);

  const finishDrag = useCallback(() => {
    const drag = pointerDrag.current;
    pointerDrag.current = null;
    if (drag?.handle.hasPointerCapture(drag.id)) drag.handle.releasePointerCapture(drag.id);
    setDropTarget(null);
    stopScrolling();
  }, [stopScrolling]);

  useEffect(() => {
    const cancelOnEscape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || !pointerDrag.current) return;
      event.preventDefault();
      finishDrag();
    };
    window.addEventListener("keydown", cancelOnEscape, true);
    return () => {
      window.removeEventListener("keydown", cancelOnEscape, true);
      pointerDrag.current = null;
      stopScrolling();
    };
  }, [finishDrag, stopScrolling]);

  useEffect(() => {
    if (locked) finishDrag();
  }, [locked, finishDrag]);

  function move(source: GiveawaySource, destination: number, control: RowControl) {
    if (locked) return;
    const moved = moveSource(ids, source, destination);
    if (!moved) return;
    const name = sources.find(item => item.source === source)?.name ?? source;
    focusRequest.current = { source, control };
    onChange(moved);
    setAnnouncement(t("sourceOrderMoved", { source: name, position: destination + 1, total: sources.length }));
  }

  function targetAt(x: number, y: number): DropTarget | null {
    const list = listRef.current;
    const scroller = list?.closest(".settings-content");
    const containsPoint = ({ left, right, top, bottom }: DOMRect) =>
      x >= left && x <= right && y >= top && y <= bottom;
    if (!list || !containsPoint(list.getBoundingClientRect()) ||
      (scroller && !containsPoint(scroller.getBoundingClientRect()))) return null;

    const rows = list.querySelectorAll("[data-source-order-item]");
    for (let index = 0; index < rows.length; index++) {
      const { top, height, bottom } = rows[index].getBoundingClientRect();
      if (y < bottom || index === rows.length - 1) {
        return { source: ids[index], side: y < top + height / 2 ? "before" : "after" };
      }
    }
    return null;
  }

  function markDropTarget(drag: PointerDrag): boolean {
    const target = targetAt(drag.x, drag.y);
    setDropTarget(current => {
      if (!target || target.source === drag.source) return null;
      return current?.source === target.source && current.side === target.side ? current : target;
    });
    return target !== null;
  }

  function scrollNearEdge(pointerY: number) {
    const scroller = listRef.current?.closest<HTMLElement>(".settings-content");
    if (!scroller) return;
    const { top, bottom } = scroller.getBoundingClientRect();
    const edge = 36;
    scrollStep.current = pointerY < top + edge ? -8 : pointerY > bottom - edge ? 8 : 0;
    if (scrollStep.current === 0) {
      stopScrolling();
      return;
    }
    if (animationFrame.current !== null) return;

    const scroll = () => {
      animationFrame.current = null;
      const drag = pointerDrag.current;
      if (!drag?.active) return;
      const previous = scroller.scrollTop;
      scroller.scrollTop += scrollStep.current;
      if (markDropTarget(drag) && previous !== scroller.scrollTop) {
        animationFrame.current = requestAnimationFrame(scroll);
      }
    };
    animationFrame.current = requestAnimationFrame(scroll);
  }

  function startDrag(event: ReactPointerEvent<HTMLButtonElement>, source: GiveawaySource) {
    if (locked || !event.isPrimary || event.button !== 0 || pointerDrag.current) return;
    event.preventDefault();
    const handle = event.currentTarget;
    handle.focus({ preventScroll: true });
    handle.setPointerCapture(event.pointerId);
    pointerDrag.current = {
      id: event.pointerId, source, handle,
      startX: event.clientX, startY: event.clientY, x: event.clientX, y: event.clientY, active: false,
    };
  }

  function dragMove(event: ReactPointerEvent<HTMLButtonElement>) {
    const drag = pointerDrag.current;
    if (!drag || drag.id !== event.pointerId) return;
    drag.x = event.clientX;
    drag.y = event.clientY;
    if (!drag.active) {
      if (Math.hypot(drag.x - drag.startX, drag.y - drag.startY) < 5) return;
      drag.active = true;
    }

    if (markDropTarget(drag)) scrollNearEdge(drag.y);
    else stopScrolling();
  }

  function drop(event: ReactPointerEvent<HTMLButtonElement>) {
    const drag = pointerDrag.current;
    if (!drag || drag.id !== event.pointerId) return;
    const target = drag.active ? targetAt(event.clientX, event.clientY) : null;
    finishDrag();
    if (!target || drag.source === target.source) return;

    const from = ids.indexOf(drag.source);
    const index = ids.indexOf(target.source);
    const destination = index - (from < index ? 1 : 0) + (target.side === "after" ? 1 : 0);
    move(drag.source, destination, "handle");
  }

  function cancelDrag(event: ReactPointerEvent<HTMLButtonElement>) {
    if (pointerDrag.current?.id === event.pointerId) finishDrag();
  }

  return (
    <div className="source-order-editor">
      <p className="setting-hint" id="source-order-hint">{t("sourceOrderHint")}</p>
      <div
        className="source-order-list"
        data-testid="source-order-list"
        role="list"
        aria-label={t("sourceOrderList")}
        aria-describedby="source-order-hint"
        ref={listRef}
      >
        {sources.map(({ source, name }, index) => {
          const up = t("sourceOrderMoveUp", { source: name });
          const down = t("sourceOrderMoveDown", { source: name });
          const drag = t("sourceOrderDrag", { source: name });
          return (
            <div
              className="source-order-item"
              data-source-order-item={source}
              data-insert={dropTarget?.source === source ? dropTarget.side : undefined}
              role="listitem"
              key={source}
            >
              <button
                type="button"
                className="icon-button source-order-handle"
                data-testid="source-order-handle"
                data-order-control="handle"
                aria-label={drag}
                aria-describedby="source-order-hint"
                title={drag}
                disabled={locked}
                onPointerDown={event => startDrag(event, source)}
                onPointerMove={dragMove}
                onPointerUp={drop}
                onPointerCancel={cancelDrag}
                onLostPointerCapture={cancelDrag}
                onKeyDown={event => {
                  if (event.key !== "ArrowUp" && event.key !== "ArrowDown") return;
                  event.preventDefault();
                  move(source, index + (event.key === "ArrowUp" ? -1 : 1), "handle");
                }}
              >
                <GripVertical size={18} aria-hidden="true" />
              </button>
              <span className="source-order-name">{name}</span>
              <button
                className="icon-button"
                type="button"
                data-testid="source-order-move-up"
                data-order-control="up"
                aria-label={up}
                title={up}
                aria-disabled={index === 0}
                disabled={locked}
                onClick={() => move(source, index - 1, "up")}
              >
                <ChevronUp size={17} aria-hidden="true" />
              </button>
              <button
                className="icon-button"
                type="button"
                data-testid="source-order-move-down"
                data-order-control="down"
                aria-label={down}
                title={down}
                aria-disabled={index === sources.length - 1}
                disabled={locked}
                onClick={() => move(source, index + 1, "down")}
              >
                <ChevronDown size={17} aria-hidden="true" />
              </button>
            </div>
          );
        })}
      </div>
      <span className="source-order-announcement" role="status">{announcement}</span>
      <div className="source-order-actions">
        <button className="secondary-button" type="button" data-testid="reset-source-order" disabled={locked}
          onClick={() => {
            onChange([]);
            setAnnouncement(t("sourceOrderResetAnnouncement"));
          }}>{t("sourceOrderReset")}</button>
        <button className="secondary-button" type="button" data-testid="finish-source-order" disabled={locked}
          onClick={onDone}>{t("sourceOrderDone")}</button>
      </div>
    </div>
  );
}
