import { useEffect, useId, useRef, useState, type InputHTMLAttributes } from "react";
import { Icon } from "./Icon";
import { closeIcon, searchIcon } from "./icons";
import styles from "./SearchInput.module.scss";

/**
 * 所有列表与设置页共用的搜索框。
 *
 * 在中文拼音（IME）组词期间，不主动触发 `onValueChange` 也不通过受控属性覆写 DOM `.value`，
 * 避免父级更新 URL 参数（`replaceState`）或列表重排打断输入法组词并退回成裸英文字母；
 * 仅在组词结束（`compositionend`）及非组词键入时再向外部同步结果。
 */
export function SearchInput({ value, onValueChange, ariaLabel, placeholder, className, ...props }: {
  value: string;
  onValueChange: (value: string) => void;
  ariaLabel: string;
  placeholder?: string;
} & Omit<InputHTMLAttributes<HTMLInputElement>, "value" | "defaultValue" | "onChange" | "aria-label" | "className"> & { className?: string }) {
  const inputRef = useRef<HTMLInputElement>(null);
  const inputId = useId();
  const composingRef = useRef(false);
  const lastEmittedRef = useRef(value);
  const [hasValue, setHasValue] = useState(value.length > 0);

  useEffect(() => {
    lastEmittedRef.current = value;
    setHasValue(value.length > 0);
    const node = inputRef.current;
    if (!node || composingRef.current) return;
    if (node.value !== value) {
      node.value = value;
    }
  }, [value]);

  const emitChange = (next: string) => {
    setHasValue(next.length > 0);
    if (next === lastEmittedRef.current) return;
    lastEmittedRef.current = next;
    onValueChange(next);
  };

  return <div className={[styles.root, className].filter(Boolean).join(" ")}>
    <Icon icon={searchIcon} size="1.05em" className={styles.icon} />
    <input
      {...props}
      id={props.id ?? inputId}
      name={props.name ?? "search"}
      ref={inputRef}
      type="search"
      autoComplete={props.autoComplete ?? "off"}
      autoCorrect={props.autoCorrect ?? "off"}
      autoCapitalize={props.autoCapitalize ?? "off"}
      spellCheck={props.spellCheck ?? false}
      data-1p-ignore="true"
      data-lpignore="true"
      defaultValue={value}
      aria-label={ariaLabel}
      placeholder={placeholder}
      className={styles.input}
      onCompositionStart={() => {
        composingRef.current = true;
      }}
      onCompositionEnd={(event) => {
        composingRef.current = false;
        emitChange(event.currentTarget.value);
      }}
      onChange={(event) => {
        const next = event.target.value;
        setHasValue(next.length > 0);
        const nativeComposing = "isComposing" in event.nativeEvent && Boolean((event.nativeEvent as InputEvent).isComposing);
        if (composingRef.current || nativeComposing) return;
        emitChange(next);
      }}
    />
    {hasValue && <button
      type="button"
      className={styles.clear}
      aria-label={t("清除筛选")}
      onClick={() => {
        composingRef.current = false;
        if (inputRef.current) {
          inputRef.current.value = "";
          inputRef.current.focus();
        }
        emitChange("");
      }}
    ><Icon icon={closeIcon} size="1em" /></button>}
  </div>;
}
