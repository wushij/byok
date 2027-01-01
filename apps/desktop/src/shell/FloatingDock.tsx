import {
  Fragment,
  isValidElement,
  memo,
  useCallback,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import type { IconifyIcon } from "@iconify/react/offline";
import { ChevronUp } from "lucide-react";
import {
  AnimatePresence,
  motion,
  type MotionValue,
  useMotionValue,
  useReducedMotion,
  useSpring,
  useTransform,
} from "motion/react";
import { NavLink } from "react-router-dom";
import { Icon } from "../shared/ui/Icon";
import styles from "./FloatingDock.module.scss";

export type FloatingDockItem = {
  id: string;
  title: string;
  tooltip?: string;
  icon: IconifyIcon | string | ReactNode;
  to?: string;
  end?: boolean;
  onClick?: (event?: React.MouseEvent<HTMLButtonElement>) => void;
  disabled?: boolean;
  spin?: boolean;
  /** 分组键：相邻两项不同时在中间渲染竖直分隔线。 */
  groupKey: string;
  /** 该分组标签，指针靠近分隔线时在正上方显示。 */
  groupLabel?: string;
  /** 状态色点（如接入状态、教程未读或有新版本提示）。 */
  badgeTone?: "ok" | "warn" | "bad" | "idle" | "accent";
};

type DockGroup = {
  key: string;
  label?: string;
  items: FloatingDockItem[];
};

const DIVIDER_HIT_SLOP = 10;
const DOCK_SPRING = { mass: 0.1, stiffness: 150, damping: 12 };

function splitByGroup(items: FloatingDockItem[]): DockGroup[] {
  const groups: DockGroup[] = [];
  for (const item of items) {
    const last = groups.at(-1);
    if (last && last.key === item.groupKey) {
      last.items.push(item);
    } else {
      groups.push({ key: item.groupKey, label: item.groupLabel, items: [item] });
    }
  }
  return groups;
}

function renderDockIcon(item: FloatingDockItem): ReactNode {
  if (typeof item.icon === "string") {
    return <Icon src={item.icon} size="1em" />;
  }
  if (isValidElement(item.icon)) {
    return item.icon;
  }
  return <Icon icon={item.icon as IconifyIcon} size="1em" className={item.spin ? styles.spin : undefined} />;
}

/**
 * 组间竖直分隔线：鼠标移近时在正上方弹簧弹出所属分组名称，
 * 不依赖线自身的 hover，以免附近按钮放大推走分隔线引发闪烁。
 */
const GroupDivider = memo(function GroupDivider({
  label,
  active,
}: {
  label?: string;
  active: boolean;
}) {
  return (
    <div className={styles.dividerWrap} data-dock-divider aria-hidden="true">
      <div className={styles.dividerLine} />
      <AnimatePresence>
        {active && label && (
          <motion.div
            initial={{ opacity: 0, y: 10, x: "-50%" }}
            animate={{ opacity: 1, y: 0, x: "-50%" }}
            exit={{ opacity: 0, y: 2, x: "-50%" }}
            transition={{ duration: 0.14 }}
            className={styles.tooltip}
          >
            {label}
          </motion.div>
        )}
      </AnimatePresence>
    </div>
  );
});

const DockIconButton = memo(function DockIconButton({
  mouseX,
  item,
}: {
  mouseX: MotionValue<number>;
  item: FloatingDockItem;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const reducedMotion = useReducedMotion();
  const [hovered, setHovered] = useState(false);

  const distance = useTransform(mouseX, (val) => {
    if (!Number.isFinite(val)) return 9999;
    const bounds = ref.current?.getBoundingClientRect() ?? { x: 0, width: 40 };
    return val - bounds.x - bounds.width / 2;
  });

  const widthTransform = useTransform(distance, [-150, 0, 150], [40, 70, 40]);
  const heightTransform = useTransform(distance, [-150, 0, 150], [40, 70, 40]);

  const width = useSpring(widthTransform, DOCK_SPRING);
  const height = useSpring(heightTransform, DOCK_SPRING);

  const label = item.tooltip ?? item.title;

  const containerStyle = reducedMotion
    ? { width: 40, height: 40 }
    : { width, height };

  const bubble = (
    <motion.div
      ref={ref}
      style={containerStyle}
      onMouseEnter={() => setHovered(true)}
      onMouseLeave={() => setHovered(false)}
      className={styles.itemBubble}
    >
      <AnimatePresence>
        {hovered && (
          <motion.div
            initial={{ opacity: 0, y: 10, x: "-50%" }}
            animate={{ opacity: 1, y: 0, x: "-50%" }}
            exit={{ opacity: 0, y: 2, x: "-50%" }}
            transition={{ duration: 0.14 }}
            className={styles.tooltip}
          >
            {label}
          </motion.div>
        )}
      </AnimatePresence>
      {/* 内部图标保持恒定 16px 精致线框，随外层圆环托举而不拉伸变粗 */}
      <div className={styles.iconBox}>
        {renderDockIcon(item)}
      </div>
      {item.badgeTone && (
        <span className={styles.badgeDot} data-tone={item.badgeTone} aria-hidden="true" />
      )}
    </motion.div>
  );

  if (item.to) {
    return (
      <NavLink
        to={item.to}
        end={item.end}
        aria-label={label}
        className={styles.itemTrigger}
        onFocus={() => setHovered(true)}
        onBlur={() => setHovered(false)}
      >
        {bubble}
      </NavLink>
    );
  }

  return (
    <button
      type="button"
      disabled={item.disabled}
      aria-label={label}
      className={styles.itemTrigger}
      onClick={(event) => item.onClick?.(event)}
      onFocus={() => setHovered(true)}
      onBlur={() => setHovered(false)}
    >
      {bubble}
    </button>
  );
});

const FloatingDockDesktop = memo(function FloatingDockDesktop({
  groups,
  ariaLabel,
}: {
  groups: DockGroup[];
  ariaLabel: string;
}) {
  const mouseX = useMotionValue(Infinity);
  const rootRef = useRef<HTMLDivElement>(null);
  const [activeDivider, setActiveDivider] = useState<number | null>(null);

  const handleMouseMove = useCallback((event: React.MouseEvent<HTMLElement>) => {
    mouseX.set(event.pageX);

    const nodes = rootRef.current?.querySelectorAll<HTMLElement>("[data-dock-divider]");
    let next: number | null = null;
    if (nodes) {
      for (let i = 0; i < nodes.length; i += 1) {
        const rect = nodes[i].getBoundingClientRect();
        if (event.clientX >= rect.left - DIVIDER_HIT_SLOP && event.clientX <= rect.right + DIVIDER_HIT_SLOP) {
          next = i;
          break;
        }
      }
    }
    setActiveDivider(next);
  }, [mouseX]);

  const handleMouseLeave = useCallback(() => {
    mouseX.set(Infinity);
    setActiveDivider(null);
  }, [mouseX]);

  return (
    <nav
      ref={rootRef}
      aria-label={ariaLabel}
      className={styles.dockDesktop}
      onMouseMove={handleMouseMove}
      onMouseLeave={handleMouseLeave}
    >
      {groups.map((group, groupIndex) => (
        <Fragment key={group.key}>
          {groupIndex > 0 && (
            <GroupDivider label={group.label} active={activeDivider === groupIndex - 1} />
          )}
          <div className={styles.group}>
            {group.items.map((item) => (
              <DockIconButton key={item.id} mouseX={mouseX} item={item} />
            ))}
          </div>
        </Fragment>
      ))}
    </nav>
  );
});

const FloatingDockMobile = memo(function FloatingDockMobile({
  groups,
  items,
  ariaLabel,
}: {
  groups: DockGroup[];
  items: FloatingDockItem[];
  ariaLabel: string;
}) {
  const [open, setOpen] = useState(false);

  return (
    <nav aria-label={ariaLabel} className={styles.dockMobile}>
      <AnimatePresence>
        {open && (
          <motion.div
            initial={{ opacity: 0, y: 12 }}
            animate={{ opacity: 1, y: 0 }}
            exit={{ opacity: 0, y: 12 }}
            transition={{ duration: 0.18 }}
            className={[styles.mobileMenu, "scroll-slim"].join(" ")}
          >
            {(() => {
              const total = items.length;
              let flatIndex = -1;
              return groups.map((group, groupIndex) => (
                <Fragment key={group.key}>
                  {groupIndex > 0 && (
                    <div className={styles.mobileDivider}>
                      <span className={styles.mobileDividerLine} />
                      {group.label && <span className={styles.mobileDividerLabel}>{group.label}</span>}
                    </div>
                  )}
                  {group.items.map((item) => {
                    flatIndex += 1;
                    const idx = flatIndex;
                    const label = item.tooltip ?? item.title;
                    return (
                      <motion.div
                        key={item.id}
                        initial={{ opacity: 0, y: 8 }}
                        animate={{ opacity: 1, y: 0 }}
                        exit={{ opacity: 0, y: 8, transition: { delay: idx * 0.03 } }}
                        transition={{ delay: (total - 1 - idx) * 0.03 }}
                      >
                        {item.to ? (
                          <NavLink
                            to={item.to}
                            end={item.end}
                            aria-label={label}
                            title={label}
                            className={styles.mobileItem}
                            onClick={() => setOpen(false)}
                          >
                            <span className={styles.mobileGlyph}>{renderDockIcon(item)}</span>
                          </NavLink>
                        ) : (
                          <button
                            type="button"
                            disabled={item.disabled}
                            aria-label={label}
                            title={label}
                            className={styles.mobileItem}
                            onClick={(event) => {
                              setOpen(false);
                              item.onClick?.(event);
                            }}
                          >
                            <span className={styles.mobileGlyph}>{renderDockIcon(item)}</span>
                          </button>
                        )}
                      </motion.div>
                    );
                  })}
                </Fragment>
              ));
            })()}
          </motion.div>
        )}
      </AnimatePresence>
      <button
        type="button"
        aria-label={open ? t("收起导航") : t("展开导航")}
        aria-expanded={open}
        className={styles.mobileToggle}
        onClick={() => setOpen((current) => !current)}
      >
        <motion.span
          animate={{ rotate: open ? 180 : 0 }}
          transition={{ duration: 0.25, ease: "easeInOut" }}
          className={styles.mobileToggleIcon}
        >
          <ChevronUp size={18} strokeWidth={2} />
        </motion.span>
      </button>
    </nav>
  );
});

/**
 * 底部居中悬浮 Dock 导航栏（完整复刻 workbuddy-manager 物理弹簧动效）：
 * - 固定于窗口底部居中，align-items: flex-end 使悬停放大平滑向上伸出，不推挤页面
 * - 内置 Framer Motion 质心距离感应 + 弹性反馈（mass: 0.1, stiffness: 150, damping: 12）
 * - 窄屏（<768px）自动切换为右下角紧凑可展开浮动栏，确保零横向溢出
 */
export const FloatingDock = memo(function FloatingDock({
  items,
  ariaLabel,
}: {
  items: FloatingDockItem[];
  ariaLabel: string;
}) {
  const groups = useMemo(() => splitByGroup(items), [items]);

  return (
    <>
      <div className={styles.desktopRoot}>
        <FloatingDockDesktop groups={groups} ariaLabel={ariaLabel} />
      </div>
      <div className={styles.mobileRoot}>
        <FloatingDockMobile groups={groups} items={items} ariaLabel={ariaLabel} />
      </div>
    </>
  );
});
