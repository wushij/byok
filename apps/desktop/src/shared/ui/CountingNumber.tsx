import { useEffect, useRef, useState } from "react";

type CountingNumberProps = {
  value: number;
  format?: (value: number) => string;
  durationMs?: number;
};

function prefersReducedMotion(): boolean {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") return true;
  return window.matchMedia("(prefers-reduced-motion: reduce)").matches;
}

/**
 * 数值递增过渡组件：
 * 通过 requestAnimationFrame 与 easeOutCubic 曲线在数值变化时平滑过渡，
 * 遵守系统 prefers-reduced-motion 设置，组件卸载时自动注销动画帧。
 */
export function CountingNumber({
  value,
  format = (n) => String(Math.round(n)),
  durationMs = 420,
}: CountingNumberProps) {
  const [displayValue, setDisplayValue] = useState(value);
  const currentRef = useRef(value);
  const rafRef = useRef<number | null>(null);

  useEffect(() => {
    if (!Number.isFinite(value) || prefersReducedMotion()) {
      currentRef.current = value;
      setDisplayValue(value);
      return;
    }
    const startValue = Number.isFinite(currentRef.current) ? currentRef.current : 0;
    if (Math.abs(value - startValue) < 1e-6) {
      setDisplayValue(value);
      return;
    }

    const startTime = performance.now();
    const tick = (now: number) => {
      const elapsed = now - startTime;
      const progress = Math.min(1, elapsed / durationMs);
      const eased = 1 - Math.pow(1 - progress, 3);
      const next = startValue + (value - startValue) * eased;
      currentRef.current = next;
      setDisplayValue(next);
      if (progress < 1) {
        rafRef.current = window.requestAnimationFrame(tick);
      } else {
        currentRef.current = value;
        rafRef.current = null;
      }
    };

    rafRef.current = window.requestAnimationFrame(tick);
    return () => {
      if (rafRef.current !== null) {
        window.cancelAnimationFrame(rafRef.current);
        rafRef.current = null;
      }
    };
  }, [durationMs, value]);

  return <>{format(displayValue)}</>;
}
