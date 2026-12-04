import { Box, Check } from "lucide-react";
import type { ModelType } from "../../shared/api";
import { modelPresets, presetEndpoint, trimTrailingSlash, type ModelPreset } from "../../shared/utils/modelPresets";
import { Icon } from "../../shared/ui/Icon";
import styles from "./CursorPresetChips.module.scss";

/** 常用服务商预设与自定义入口：点击预设自动填充对应端点与默认模型，未命中时高亮自定义。 */
export function CursorPresetChips({ type, baseUrl, onPick, onPickCustom }: {
  type: ModelType;
  baseUrl: string;
  onPick: (preset: ModelPreset) => void;
  onPickCustom: () => void;
}) {
  const activeKey = modelPresets.find(
    (preset) => trimTrailingSlash(baseUrl) === trimTrailingSlash(presetEndpoint(preset, type).baseUrl),
  )?.key;
  const customActive = !activeKey;

  return <div className={styles.wrap}>
    <span className={styles.label}>{t("常用预设")}</span>
    <div className={styles.chips}>
      {modelPresets.map((preset) => {
        const active = preset.key === activeKey;
        return <button
          type="button"
          key={preset.key}
          className={active ? `${styles.chip} ${styles.active}` : styles.chip}
          title={preset.keyHint()}
          aria-pressed={active}
          onClick={() => onPick(preset)}
        >
          <span className={styles.iconBox}>
            {typeof preset.icon === "string"
              ? <img className={styles.icon} src={preset.icon} alt="" />
              : <Icon className={styles.vectorIcon} icon={preset.icon} size="1em" />}
          </span>
          <span className={styles.chipText}>{preset.name()}</span>
          {active && <span className={styles.checkBadge} aria-hidden="true">
            <Check size={10} strokeWidth={2.8} />
          </span>}
        </button>;
      })}
      <button
        type="button"
        className={customActive ? `${styles.chip} ${styles.active}` : styles.chip}
        title={t("手动配置自定义接口地址与参数")}
        aria-pressed={customActive}
        onClick={onPickCustom}
      >
        <span className={`${styles.iconBox} ${styles.customIconBox}`}>
          <Box size={14} strokeWidth={1.9} />
        </span>
        <span className={styles.chipText}>{t("自定义")}</span>
        {customActive && <span className={styles.checkBadge} aria-hidden="true">
          <Check size={10} strokeWidth={2.8} />
        </span>}
      </button>
    </div>
  </div>;
}
