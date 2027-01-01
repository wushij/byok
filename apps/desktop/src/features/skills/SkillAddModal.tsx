import { Upload } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import type { ToolTargetStatus } from "../../shared/api";
import { Modal } from "../../shared/ui/Modal";
import { Segmented } from "../../shared/ui/Segmented";
import { ToolTargetPicker } from "../extensions/ToolTargetPicker";
import styles from "./SkillsManagementPage.module.scss";

type AddMode = "create" | "zip" | "path";

const MAX_ZIP_BYTES = 24 * 1024 * 1024;

function validateDirectoryName(raw: string): string | null {
  const value = raw.trim();
  if (!value) return null;
  if (value !== raw) return t("目录名首尾不能包含空格");
  if (value.includes("/") || value.includes("\\")) return t("目录名不能包含斜杠 / 或 \\");
  if (value.startsWith(".")) return t("目录名不能以 . 开头");
  if (value === "." || value === "..") return t("目录名不能为 . 或 ..");
  if (/\s/.test(value)) return t("目录名不能包含空格或换行");
  return null;
}

function fileToBase64(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const result = typeof reader.result === "string" ? reader.result : "";
      const comma = result.indexOf(",");
      resolve(comma >= 0 ? result.slice(comma + 1) : result);
    };
    reader.onerror = () => reject(reader.error ?? new Error(t("读取 Zip 文件失败")));
    reader.readAsDataURL(file);
  });
}

function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / 1024 / 1024).toFixed(2)} MB`;
}

export function SkillAddModal({
  open,
  tools,
  busy,
  onClose,
  onCreateLocal,
  onImportPath,
  onImportZip,
}: {
  open: boolean;
  tools: ToolTargetStatus[];
  busy: boolean;
  onClose: () => void;
  onCreateLocal: (input: {
    directory: string;
    name?: string;
    description?: string;
    content?: string;
    enabled_apps: string[];
  }) => Promise<void>;
  onImportPath: (input: { path: string; enabled_apps: string[] }) => Promise<void>;
  onImportZip: (input: { filename: string; base64: string; enabled_apps: string[] }) => Promise<void>;
}) {
  const [mode, setMode] = useState<AddMode>("create");
  const [directory, setDirectory] = useState("");
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [content, setContent] = useState("");
  const [localPath, setLocalPath] = useState("");
  const [zipFile, setZipFile] = useState<File | null>(null);
  const [enabledApps, setEnabledApps] = useState<string[]>([]);
  const [error, setError] = useState<string | null>(null);
  const fileInputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (!open) return;
    setError(null);
    setMode("create");
    setDirectory("");
    setName("");
    setDescription("");
    setContent("");
    setLocalPath("");
    setZipFile(null);
    setEnabledApps([]);
  }, [open]);

  const dirError = useMemo(() => validateDirectoryName(directory), [directory]);

  // 提醒用户在手写 SKILL.md 时若同时填写了简介，不会自动覆盖手写 frontmatter。
  const descConflictNote = useMemo(() => {
    if (!description.trim() || !content.trim()) return false;
    return content.trimStart().startsWith("---") && !/^description\s*:/m.test(content);
  }, [content, description]);

  const handleZipSelect = (file: File | null) => {
    setError(null);
    if (!file) {
      setZipFile(null);
      return;
    }
    if (!file.name.toLowerCase().endsWith(".zip")) {
      setError(t("请选择 .zip 格式的压缩包"));
      setZipFile(null);
      return;
    }
    if (file.size > MAX_ZIP_BYTES) {
      setError(t("Zip 文件不能超过 24 MB"));
      setZipFile(null);
      return;
    }
    setZipFile(file);
  };

  const submit = async () => {
    setError(null);
    try {
      if (mode === "create") {
        const dir = directory.trim();
        if (!dir) {
          setError(t("请填写 Skill 目录名（仅英文、数字、-、_）"));
          return;
        }
        const invalid = validateDirectoryName(directory);
        if (invalid) {
          setError(invalid);
          return;
        }
        await onCreateLocal({
          directory: dir,
          name: name.trim() || dir,
          description: description.trim() || undefined,
          content: content.trim() || undefined,
          enabled_apps: enabledApps,
        });
      } else if (mode === "zip") {
        if (!zipFile) {
          setError(t("请先选择包含 SKILL.md 的 Zip 压缩包"));
          return;
        }
        const base64 = await fileToBase64(zipFile);
        await onImportZip({
          filename: zipFile.name,
          base64,
          enabled_apps: enabledApps,
        });
      } else {
        const p = localPath.trim();
        if (!p) {
          setError(t("请填写本地 Skill 文件夹的绝对路径"));
          return;
        }
        await onImportPath({ path: p, enabled_apps: enabledApps });
      }
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    }
  };

  const submitLabel =
    mode === "create"
      ? enabledApps.length > 0
        ? t("创建并同步")
        : t("仅创建")
      : enabledApps.length > 0
        ? t("导入并同步")
        : t("仅导入");

  return (
    <Modal
      open={open}
      dialogClassName={styles.formDialog}
      busy={busy}
      title={t("添加 Skill")}
      submitLabel={submitLabel}
      submitDisabled={mode === "create" ? Boolean(dirError) : mode === "zip" ? !zipFile : false}
      onClose={onClose}
      onSubmit={() => void submit()}
    >
      <div className={styles.formGrid}>
        <div className={styles.toolbarRow}>
          <Segmented
            ariaLabel={t("添加方式")}
            value={mode}
            onChange={(next) => {
              setError(null);
              setMode(next as AddMode);
            }}
            options={[
              { value: "create", label: t("新建本地 Skill") },
              { value: "zip", label: t("上传 Zip 包") },
              { value: "path", label: t("本地路径导入") },
            ]}
          />
        </div>

        {mode === "create" ? (
          <>
            <div className={styles.twoCols}>
              <label className={styles.field}>
                <span className={styles.label}>{t("目录名（ID）")}</span>
                <input
                  className={styles.input}
                  value={directory}
                  placeholder="my-workflow-skill"
                  onChange={(event) => {
                    setError(null);
                    setDirectory(event.target.value);
                  }}
                />
                {dirError && <span className={styles.errorText}>{dirError}</span>}
              </label>
              <label className={styles.field}>
                <span className={styles.label}>{t("显示名称")}</span>
                <input
                  className={styles.input}
                  value={name}
                  placeholder={t("留空则与目录名一致")}
                  onChange={(event) => setName(event.target.value)}
                />
              </label>
            </div>
            <label className={styles.field}>
              <span className={styles.label}>{t("简介（可选）")}</span>
              <input
                className={styles.input}
                value={description}
                placeholder={t("简述该 Skill 的用途和触发时机")}
                onChange={(event) => setDescription(event.target.value)}
              />
              {descConflictNote && (
                <span className={styles.fieldHintWarn}>
                  {t("你已自定义 SKILL.md frontmatter，请同时在正文中补写 description 字段以保持一致。")}
                </span>
              )}
            </label>
            <label className={styles.field}>
              <span className={styles.label}>{t("SKILL.md 正文（留空自动生成标准模板）")}</span>
              <textarea
                className={styles.textarea}
                value={content}
                placeholder={"---\nname: my-workflow-skill\ndescription: ...\n---\n\n# 指南\n"}
                onChange={(event) => setContent(event.target.value)}
              />
            </label>
          </>
        ) : mode === "zip" ? (
          <div className={styles.field}>
            <span className={styles.label}>{t("选择 Skill Zip 压缩包（支持单个或多个含 SKILL.md 的目录）")}</span>
            <label className={styles.zipDrop}>
              <Upload size={20} strokeWidth={1.8} />
              <span className={styles.zipTitle}>
                {zipFile ? t("点击更换压缩包") : t("点击选择 .zip 文件（最大 24 MB）")}
              </span>
              {zipFile && (
                <span className={styles.zipMeta}>{`${zipFile.name} · ${formatSize(zipFile.size)}`}</span>
              )}
              <input
                ref={fileInputRef}
                type="file"
                accept=".zip,application/zip"
                hidden
                onChange={(event) => handleZipSelect(event.target.files?.[0] ?? null)}
              />
            </label>
            <span className={styles.hint}>
              {t("将安全校验并解压至 ~/.byok/skills（自动防路径穿越），随后按下方勾选同步到对应工具。")}
            </span>
          </div>
        ) : (
          <label className={styles.field}>
            <span className={styles.label}>{t("本地文件夹路径")}</span>
            <input
              className={styles.input}
              value={localPath}
              placeholder="C:\Users\name\skills\my-skill"
              onChange={(event) => setLocalPath(event.target.value)}
            />
            <span className={styles.hint}>
              {t("请粘贴包含 SKILL.md 的 Skill 目录绝对路径；会自动复制到 ~/.byok/skills 并按下方勾选建立链接或目录联接。")}
            </span>
          </label>
        )}

        <ToolTargetPicker
          label={t("立即同步到以下工具")}
          tools={tools}
          selected={enabledApps}
          onChange={setEnabledApps}
          badgeFor={(tool) =>
            tool.reads_shared_skills
              ? {
                  label: t("共享"),
                  tone: "accent",
                  title: t("{tool} 也支持读取 ~/.agents/skills 共享目录", { tool: tool.label }),
                }
              : null
          }
          note={t("标记「共享」的工具会读取 ~/.agents/skills；勾选此处将额外同步到该工具的独立 skills 目录。")}
        />

        {error && <div className={styles.errorText}>{error}</div>}
      </div>
    </Modal>
  );
}
