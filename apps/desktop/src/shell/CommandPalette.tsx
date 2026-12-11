import { memo, useCallback, useEffect, useId, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { CornerDownLeft, Search } from "lucide-react";
import { AnimatePresence, motion, useReducedMotion } from "motion/react";
import { useNavigate } from "react-router-dom";
import { useI18n } from "../i18n/store";
import { useAppStoreSelector } from "../shared/store/appStore";
import { selectCalls, selectDeveloperMode, selectModels, selectPlugins, selectTheme } from "../shared/store/selectors";
import { hasModalLayer, isTopModalLayer, pushModalLayer, removeModalLayer } from "../shared/ui/modalLayer";
import { commandPaletteCommands, type PaletteCommand as Command } from "./commandPaletteCommands";
import { paletteMatches } from "./commandPaletteMatches";
import styles from "./CommandPalette.module.scss";

/**
 * 命令面板（Ctrl/⌘ + K）。
 * 复刻 workbuddy-manager 顶部大圆角白底搜索弹窗：
 * 3D 透视开关弹性动画、无焦点框纯白搜索栏、右对齐分组、无箭头细滑滚动条与快捷键指引。
 */
export const CommandPalette = memo(function CommandPalette() {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [active, setActive] = useState(0);
  const navigate = useNavigate();
  const locale = useI18n().locale;
  const models = useAppStoreSelector(selectModels);
  const plugins = useAppStoreSelector(selectPlugins);
  const calls = useAppStoreSelector(selectCalls);
  const theme = useAppStoreSelector(selectTheme);
  const developerMode = useAppStoreSelector(selectDeveloperMode);
  const inputRef = useRef<HTMLInputElement>(null);
  const composingRef = useRef(false);
  const listRef = useRef<HTMLDivElement>(null);
  const previousFocus = useRef<HTMLElement | null>(null);
  const layer = useRef(Symbol("command-palette"));
  const listId = useId();
  const reducedMotion = useReducedMotion();

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "k") {
        if (!open && hasModalLayer()) return;
        event.preventDefault();
        setOpen((current) => !current);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    const onOpenRequest = () => { if (!hasModalLayer()) setOpen(true); };
    window.addEventListener("byok:open-command-palette", onOpenRequest);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("byok:open-command-palette", onOpenRequest);
    };
  }, [open]);

  useEffect(() => {
    if (!open) return;
    composingRef.current = false;
    setQuery("");
    setActive(0);
    if (inputRef.current) inputRef.current.value = "";
    previousFocus.current = document.activeElement as HTMLElement | null;
    const frame = window.requestAnimationFrame(() => inputRef.current?.focus());
    return () => {
      window.cancelAnimationFrame(frame);
      const previous = previousFocus.current;
      window.requestAnimationFrame(() => {
        if (previous && document.contains(previous)) previous.focus();
      });
    };
  }, [open]);

  useEffect(() => {
    if (!open) return;
    pushModalLayer(layer.current);
    const onKeyDown = (event: KeyboardEvent) => {
      if (!isTopModalLayer(layer.current)) return;
      if (event.key === "Tab") {
        event.preventDefault();
        inputRef.current?.focus();
      } else if (event.key === "Escape") {
        event.preventDefault();
        setOpen(false);
      }
    };
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("keydown", onKeyDown);
      removeModalLayer(layer.current);
    };
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const root = document.getElementById("root");
    if (!root) return;
    root.setAttribute("inert", "");
    return () => root.removeAttribute("inert");
  }, [open]);

  const commands = useMemo<Command[]>(() => commandPaletteCommands({
    calls,
    models,
    plugins,
    developerMode,
    locale,
    theme,
    navigate: (path) => void navigate(path),
    close: () => setOpen(false),
  }), [calls, developerMode, locale, models, navigate, plugins, theme]);

  const matches = useMemo(() => paletteMatches(commands, query), [commands, query]);

  useEffect(() => {
    if (active < matches.length) return;
    setActive(0);
  }, [active, matches.length]);

  useEffect(() => {
    if (!open) return;
    const row = listRef.current?.querySelector<HTMLElement>(`[data-index="${active}"]`);
    row?.scrollIntoView({ block: "nearest" });
  }, [active, open, matches]);

  const move = useCallback((delta: number) => {
    setActive((current) => {
      const count = matches.length;
      if (count === 0) return 0;
      return (current + delta + count) % count;
    });
  }, [matches.length]);

  if (typeof document === "undefined") return null;

  return createPortal(
    <AnimatePresence>
      {open && (
        <motion.div
          key="command-palette-mask"
          className={styles.mask}
          initial={reducedMotion ? false : { opacity: 0 }}
          animate={{ opacity: 1 }}
          exit={reducedMotion ? undefined : { opacity: 0 }}
          transition={{ duration: 0.14 }}
          onPointerDown={(event) => { if (event.target === event.currentTarget) setOpen(false); }}
        >
          <motion.div
            key="command-palette-panel"
            className={styles.panel}
            role="dialog"
            aria-modal="true"
            aria-label={t("命令面板")}
            initial={reducedMotion ? false : { opacity: 0, scale: 0.95, transform: "perspective(500px) rotateX(20deg)" }}
            animate={{ opacity: 1, scale: 1, transform: "perspective(500px) rotateX(0deg)" }}
            exit={reducedMotion ? undefined : { opacity: 0, scale: 0.95, transform: "perspective(500px) rotateX(20deg)" }}
            transition={{ duration: 0.16, ease: "easeOut" }}
          >
            <div className={styles.search}>
              <Search className={styles.searchIcon} size={16} strokeWidth={2} aria-hidden="true" />
              <input
                ref={inputRef}
                defaultValue=""
                placeholder={t("搜索页面、设置、模型、插件或调用…")}
                aria-label={t("命令面板搜索")}
                role="combobox"
                aria-expanded={matches.length > 0}
                aria-controls={listId}
                aria-autocomplete="list"
                aria-activedescendant={matches[active] ? `${listId}-option-${active}` : undefined}
                onCompositionStart={() => {
                  composingRef.current = true;
                }}
                onCompositionEnd={(event) => {
                  composingRef.current = false;
                  setQuery(event.currentTarget.value);
                  setActive(0);
                }}
                onChange={(event) => {
                  const nativeComposing = "isComposing" in event.nativeEvent && Boolean((event.nativeEvent as InputEvent).isComposing);
                  if (composingRef.current || nativeComposing) return;
                  setQuery(event.target.value);
                  setActive(0);
                }}
                onKeyDown={(event) => {
                  if (composingRef.current || event.nativeEvent.isComposing) return;
                  if (event.key === "ArrowDown") { event.preventDefault(); move(1); }
                  else if (event.key === "ArrowUp") { event.preventDefault(); move(-1); }
                  else if (event.key === "Home") { event.preventDefault(); setActive(0); }
                  else if (event.key === "End") { event.preventDefault(); setActive(Math.max(0, matches.length - 1)); }
                  else if (event.key === "Enter" && matches[active]) { event.preventDefault(); matches[active].run(); }
                }}
              />
            </div>
            <div className={[styles.list, "scroll-slim"].join(" ")} ref={listRef} role="listbox" id={listId} aria-label={t("命令")}>
              {matches.length === 0 && (
                <div className={styles.empty}>
                  <div className={styles.emptyTitle}>{t("没有匹配的命令")}</div>
                  <div className={styles.emptyHint}>{t("试试页面名称、设置项（如定价/代理）、模型或调用 ID")}</div>
                </div>
              )}
              {matches.map((command, index) => (
                <div
                  key={command.id}
                  role="option"
                  id={`${listId}-option-${index}`}
                  aria-selected={index === active}
                  data-index={index}
                  className={styles.item}
                  data-active={index === active || undefined}
                  onMouseMove={() => { if (active !== index) setActive(index); }}
                  onClick={() => command.run()}
                >
                  <span className={styles.itemMain}>
                    <span className={styles.itemLabel}>{command.label}</span>
                    {command.hint && <span className={styles.itemHint}>{command.hint}</span>}
                  </span>
                  <span className={styles.itemGroup}>{command.group}</span>
                </div>
              ))}
            </div>
            <div className={styles.footer}>
              <div className={styles.footerHints}>
                <span><kbd className={styles.kbd}>↑</kbd><kbd className={styles.kbd}>↓</kbd>{t("选择")}</span>
                <span><kbd className={styles.kbd}><CornerDownLeft size={10} strokeWidth={2} /></kbd>{t("打开")}</span>
                <span><kbd className={styles.kbd}>esc</kbd>{t("关闭")}</span>
              </div>
              <span className={styles.resultCount}>{t("共 {count} 项", { count: matches.length })}</span>
            </div>
          </motion.div>
        </motion.div>
      )}
    </AnimatePresence>,
    document.body,
  );
});
