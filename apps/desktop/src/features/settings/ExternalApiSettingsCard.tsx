import { useEffect, useRef, useState } from "react";
import { api, type ExternalApiSettings } from "../../shared/api";
import { Button } from "../../shared/ui/Button";
import { FormField, SecretTextInput } from "../../shared/ui/FormControls";
import { Switch } from "../../shared/ui/Switch";
import { StatusPill } from "../../shared/ui/StatusPill";
import { TitledCard } from "../../shared/ui/TitledCard";
import { useMessage } from "../../shared/ui/message";
import styles from "./ExternalApiSettingsCard.module.scss";

/** 和常见厂商的密钥一样带 `sk-` 前缀，脚本里一眼能认出这是 API Key。 */
function newKey(): string {
  const bytes = crypto.getRandomValues(new Uint8Array(24));
  return `sk-byok-${[...bytes].map(value => value.toString(16).padStart(2, "0")).join("")}`;
}

function maskKey(key: string): string {
  if (!key) return "-";
  const prefix = /^(sk-[a-z0-9]+-)/i.exec(key)?.[1] ?? key.slice(0, 6);
  if (key.length <= prefix.length + 8) return "••••••••";
  return `${prefix}••••${key.slice(-4)}`;
}

export function ExternalApiSettingsCard({ visible }: { visible: boolean }) {
  const message = useMessage();
  const [saved, setSaved] = useState<ExternalApiSettings | null>(null);
  const [draft, setDraft] = useState<ExternalApiSettings>({ enabled: false, api_key: "" });
  const [editing, setEditing] = useState(false);
  const [saving, setSaving] = useState(false);
  const [loadError, setLoadError] = useState(false);
  const [reloadKey, setReloadKey] = useState(0);
  const [showKey, setShowKey] = useState(false);
  const editingRef = useRef(false);
  editingRef.current = editing;
  const openaiBaseUrl = `${window.location.origin}/byok/v1`;
  const anthropicBaseUrl = `${window.location.origin}/byok`;

  useEffect(() => {
    if (!visible) return;
    const controller = new AbortController();
    setLoadError(false);
    api.externalApiSettings(controller.signal)
      .then(value => {
        if (controller.signal.aborted) return;
        setSaved(value);
        if (!editingRef.current) setDraft(value);
      })
      .catch(cause => {
        if (controller.signal.aborted) return;
        setLoadError(true);
        message.error(cause);
      });
    return () => controller.abort();
  }, [visible, message, reloadKey]);

  const copy = (value: string, successText: string) => {
    void api.copyCursorText(value)
      .then(() => message(successText))
      .catch(cause => message.error(cause));
  };

  const edit = () => {
    if (!saved) return;
    setDraft(saved);
    setEditing(true);
  };
  const save = async () => {
    if (draft.enabled && !draft.api_key.trim()) {
      message.error(t("启用外部 API 前请先生成或填写密钥"));
      return;
    }
    setSaving(true);
    try {
      const value = await api.setExternalApiSettings({
        enabled: draft.enabled,
        api_key: draft.api_key.trim(),
      });
      setSaved(value);
      setDraft(value);
      setEditing(false);
      message(t("外部 API 设置已保存"));
    } catch (cause) {
      message.error(cause);
    } finally {
      setSaving(false);
    }
  };
  const actions = editing ? <div className={styles.actions}>
    <Button size="small" disabled={saving} onClick={() => setEditing(false)}>{t("取消")}</Button>
    <Button size="small" variant="primary" disabled={saving} onClick={() => void save()}>{saving ? t("保存中…") : t("保存")}</Button>
  </div> : <Button size="small" disabled={!saved} onClick={edit}>{t("编辑")}</Button>;

  return <TitledCard
    title={t("外部 API")}
    description={t("让脚本或其他客户端通过 OpenAI / Anthropic 兼容接口使用同一套模型库。只监听本机，默认关闭。")}
    action={actions}
    actionWhenCollapsed={false}
    collapsible
    storageKey="settings-external-api"
  >
    {editing ? <form className={styles.content} autoComplete="off" onSubmit={(event) => event.preventDefault()}>
      <div className={styles.row}>
        <div><strong>{t("开启外部 API")}</strong><small>{t("关闭后，所有请求都会返回 403。")}</small></div>
        <Switch checked={draft.enabled} disabled={saving} label={t("开启外部 API")} onChange={enabled => setDraft({ ...draft, enabled })} />
      </div>
      <FormField label={t("API 密钥")} hint={t("请求必须带 Authorization: Bearer <密钥> 或 x-api-key 头。")}>
        <div className={styles.keyRow}>
          <SecretTextInput value={draft.api_key} autoComplete="new-password" onChange={event => setDraft({ ...draft, api_key: event.target.value })} />
          <Button size="small" disabled={saving} onClick={() => setDraft({ ...draft, api_key: newKey() })}>{t("生成密钥")}</Button>
        </div>
      </FormField>
    </form> : <div className={styles.content}>
      {loadError && !saved ? <div className={styles.row}>
        <small>{t("读取外部 API 设置失败")}</small>
        <Button size="small" onClick={() => setReloadKey(key => key + 1)}>{t("重试")}</Button>
      </div> : saved ? <>
        <div className={styles.statusRow}>
          <strong>{t("状态")}</strong>
          <StatusPill tone={saved.enabled ? "ok" : "idle"}>{saved.enabled ? t("已开启") : t("已关闭")}</StatusPill>
        </div>
        <div className={styles.group}>
          <span className={styles.groupLabel}>{t("接口地址")}</span>
          <div className={styles.groupBody}>
            <div className={styles.groupRow}>
              <span className={styles.groupName}>OpenAI</span>
              <code>{openaiBaseUrl}</code>
              <Button size="small" onClick={() => copy(openaiBaseUrl, t("OpenAI 接口地址已复制"))}>{t("复制")}</Button>
            </div>
            <div className={styles.groupRow}>
              <span className={styles.groupName}>Anthropic</span>
              <code>{anthropicBaseUrl}</code>
              <Button size="small" onClick={() => copy(anthropicBaseUrl, t("Anthropic 接口地址已复制"))}>{t("复制")}</Button>
            </div>
          </div>
        </div>
        {saved.api_key && <div className={styles.group}>
          <span className={styles.groupLabel}>{t("API 密钥")}</span>
          <div className={styles.groupBody}>
            <div className={styles.groupRow}>
              <code>{showKey ? saved.api_key : maskKey(saved.api_key)}</code>
              <Button size="small" onClick={() => setShowKey(current => !current)}>{showKey ? t("隐藏") : t("显示")}</Button>
              <Button size="small" onClick={() => copy(saved.api_key, t("API 密钥已复制"))}>{t("复制")}</Button>
            </div>
          </div>
        </div>}
      </> : <small>{t("正在读取外部 API 设置…")}</small>}
    </div>}
  </TitledCard>;
}
