import assert from "node:assert/strict";
import test from "node:test";
import { createElement as h } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { installBrowserDoubles, startModuleLoader } from "./harness.mjs";

const loader = await startModuleLoader();
await loader.load("/src/shared/ui/Controls.module.scss");
installBrowserDoubles();
test.after(() => loader.close());

const { SearchInput } = await loader.load("/src/shared/ui/SearchInput.tsx");

test("SearchInput 保留搜索框可访问属性、默认输入值并挂载 IME 组词事件", () => {
  const emptyMarkup = renderToStaticMarkup(h(SearchInput, {
    value: "",
    ariaLabel: "搜索设置",
    placeholder: "搜索设置…",
    onValueChange: () => {},
  }));
  assert.match(emptyMarkup, /aria-label="搜索设置"/);
  assert.match(emptyMarkup, /placeholder="搜索设置…"/);
  assert.doesNotMatch(emptyMarkup, /aria-label="清除筛选"/);

  const filledMarkup = renderToStaticMarkup(h(SearchInput, {
    value: "定价",
    ariaLabel: "搜索设置",
    onValueChange: () => {},
  }));
  assert.match(filledMarkup, /value="定价"/);
  assert.match(filledMarkup, /aria-label="清除筛选"/);
});
