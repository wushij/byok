import type { Model, ModelInput } from "../../shared/api";
import { inferModelFamily } from "../../shared/utils/modelFamily";

const normalizedUrl = (value: string) => value.trim().replace(/\/+$/, "");

/** Provider discovery can repeat ids; preserve the first occurrence and drop blanks. */
export function discoveryCandidates(values: string[]) {
  const seen = new Set<string>();
  const result: string[] = [];
  for (const value of values) {
    const modelId = value.trim();
    if (!modelId || seen.has(modelId)) continue;
    seen.add(modelId);
    result.push(modelId);
  }
  return result;
}

/**
 * Models already configured for the same provider endpoint. The server rejects
 * duplicate fingerprints for the whole batch, so the picker disables these rows
 * instead of letting one duplicate fail every selected model.
 */
export function existingDiscoveryIds(
  library: Model[],
  base: Pick<ModelInput, "type" | "base_url" | "use_full_url" | "openai_endpoint">,
) {
  const baseUrl = normalizedUrl(base.base_url);
  const ids = new Set<string>();
  for (const model of library) {
    if (model.type !== base.type) continue;
    if (normalizedUrl(model.base_url) !== baseUrl) continue;
    if (model.use_full_url !== base.use_full_url) continue;
    if (model.type === "openai" && model.openai_endpoint !== base.openai_endpoint) continue;
    ids.add(model.model_id);
  }
  return ids;
}

/**
 * 界面展示用的模型名：去掉供应商域名前缀，只留模型本身。
 *
 * 上游发现接口返回的是 `api.wushij.com/global:deepseek-v4.1-flash` 这种带前缀的
 * 调用名，但前缀对用户没有信息量；实际请求仍然用完整 ID，只有展示层去掉它。
 */
export function modelDisplayName(modelId: string): string {
  const slash = modelId.lastIndexOf("/");
  return slash >= 0 ? modelId.slice(slash + 1) : modelId;
}

/**
 * Copy the provider-wide settings to each selected model, changing only the
 * identity and display metadata. Display names and notes are intentionally
 * deterministic: users can edit them from the library afterwards.
 */
export function bulkModelInputs(
  base: ModelInput,
  modelIds: string[],
  startOrder: number,
): ModelInput[] {
  return modelIds.map((modelId, index) => ({
    ...base,
    model_family: inferModelFamily(modelId, base.base_url),
    sort_order: startOrder + index,
    model_id: modelId,
    display_name: modelDisplayName(modelId),
    /* 服务端要求备注非空；用模型名，避免写「域名 · 完整 ID」那种重复内容。 */
    tooltip_data: modelDisplayName(modelId),
  }));
}
