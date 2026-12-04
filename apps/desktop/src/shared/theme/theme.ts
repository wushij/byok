export const themeIds = ["default-light", "midnight", "default-dark"] as const;
export type ThemeId = (typeof themeIds)[number];

/** Shipped themes, in switcher order. */
export const themeOptions = [
  { id: "default-light" },
  { id: "midnight" },
  { id: "default-dark" },
] satisfies { id: ThemeId }[];

/**
 * 默认使用纯净亮色主题，保证高净度与清晰层次感；暗色主题保留作为可选切换。
 */
export const defaultThemeId: ThemeId = "default-light";

export function isThemeId(value: string | null): value is ThemeId {
  return value !== null && themeIds.some((id) => id === value);
}

const THEME_META: Record<ThemeId, { background: string; scheme: "dark" | "light" }> = {
  "default-light": { background: "#f9fafb", scheme: "light" },
  midnight: { background: "#060608", scheme: "dark" },
  "default-dark": { background: "#09090d", scheme: "dark" },
};

export type ThemeTransitionOrigin = {
  clientX: number;
  clientY: number;
};

/** 从点击事件提取圆形扩散动画原点坐标；键盘触发时回退到按钮几何中心。 */
export function transitionOriginFromEvent(event?: {
  clientX: number;
  clientY: number;
  currentTarget?: { getBoundingClientRect(): DOMRect } | null;
}): ThemeTransitionOrigin | undefined {
  if (!event) return undefined;
  if (event.clientX > 0 || event.clientY > 0) {
    return { clientX: event.clientX, clientY: event.clientY };
  }
  const rect = event.currentTarget?.getBoundingClientRect();
  return rect ? { clientX: rect.left + rect.width / 2, clientY: rect.top + rect.height / 2 } : undefined;
}

let transitionTimer: number | null = null;

export function applyTheme(themeId: ThemeId) {
  const meta = THEME_META[themeId];
  const root = document.documentElement;
  if (root.dataset) root.dataset.theme = themeId;
  root.classList?.toggle("dark", meta.scheme === "dark");
  if (root.style) root.style.colorScheme = meta.scheme;
  if (typeof document.querySelector === "function") {
    document.querySelector('meta[name="theme-color"]')?.setAttribute("content", meta.background);
  }
  try {
    if (typeof window !== "undefined") window.localStorage?.setItem("byok.theme", themeId);
  } catch {
    // 隐私模式或无存储环境忽略防闪缓存写入。
  }
}

/**
 * 切换主题并附带 ViewTransition 圆形扩散动效（参照 E:\uu）：
 * 从点击坐标向全屏辐射扩散；不支持 ViewTransition 的环境降级为平滑色值渐变。
 */
export function applyThemeWithTransition(
  themeId: ThemeId,
  origin?: ThemeTransitionOrigin,
  commit?: () => void,
) {
  if (typeof document === "undefined") {
    commit?.();
    return;
  }
  const root = document.documentElement;
  const reducedMotion = typeof window !== "undefined"
    && typeof window.matchMedia === "function"
    && window.matchMedia("(prefers-reduced-motion: reduce)").matches;

  if (reducedMotion) {
    applyTheme(themeId);
    commit?.();
    return;
  }

  if (origin && typeof window !== "undefined" && root.style?.setProperty) {
    const maxR = Math.hypot(
      Math.max(origin.clientX, window.innerWidth - origin.clientX),
      Math.max(origin.clientY, window.innerHeight - origin.clientY),
    );
    root.style.setProperty("--oa-vt-x", `${origin.clientX}px`);
    root.style.setProperty("--oa-vt-y", `${origin.clientY}px`);
    root.style.setProperty("--oa-vt-r", `${maxR}px`);
  } else if (root.style?.setProperty) {
    root.style.setProperty("--oa-vt-x", "50%");
    root.style.setProperty("--oa-vt-y", "calc(100% - 44px)");
    root.style.setProperty("--oa-vt-r", "150vmax");
  }

  const doc = document as Document & {
    startViewTransition?: (cb: () => void) => { finished?: Promise<unknown> };
  };
  if (typeof doc.startViewTransition === "function") {
    doc.startViewTransition(() => {
      applyTheme(themeId);
      commit?.();
    });
    return;
  }

  if (transitionTimer !== null && typeof window !== "undefined") {
    window.clearTimeout(transitionTimer);
    transitionTimer = null;
  }
  root.classList?.add("theme-transitioning");
  applyTheme(themeId);
  commit?.();
  if (typeof window !== "undefined" && root.classList) {
    transitionTimer = window.setTimeout(() => {
      root.classList?.remove("theme-transitioning");
      transitionTimer = null;
    }, 280);
  }
}
