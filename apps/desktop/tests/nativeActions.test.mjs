import assert from "node:assert/strict";
import test from "node:test";
import { API_ROOT, FakeBackend, installBrowserDoubles, startModuleLoader } from "./harness.mjs";

const browser = installBrowserDoubles();
const loader = await startModuleLoader();
test.after(() => loader.close());

test("CA installation invokes only the application's fixed native capability", async () => {
  const { api } = await loader.load("/src/shared/api.ts");
  const before = browser.tauriInvocations.length;
  await api.openCursorCaInstallTerminal();
  assert.deepEqual(browser.tauriInvocations.slice(before), [
    { command: "open_cursor_ca_install_terminal", args: {} },
  ]);
});

test("updater exit guard invokes only the fixed native lifecycle commands", async () => {
  const { prepareUpdaterExit, clearUpdaterExit } = await loader.load("/src/shared/native/appLifecycle.ts");
  const before = browser.tauriInvocations.length;
  await prepareUpdaterExit();
  await clearUpdaterExit();
  assert.deepEqual(browser.tauriInvocations.slice(before), [
    { command: "prepare_updater_exit", args: {} },
    { command: "clear_updater_exit", args: {} },
  ]);
});
