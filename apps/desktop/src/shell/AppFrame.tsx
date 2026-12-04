import { Outlet } from "react-router-dom";
import { desktopPlatform } from "../shared/native/platform";
import styles from "./AppFrame.module.scss";
import { AppHeader } from "./AppHeader";

const currentPlatform = desktopPlatform();
document.documentElement.dataset.platform = currentPlatform;

export function AppFrame() {
  const platform = currentPlatform;
  const nativeDesktop = "__TAURI_INTERNALS__" in window;
  const hasHeaderChrome = nativeDesktop || platform === "macos";
  const platformClasses = [
    platform === "windows" && styles.windows,
    !hasHeaderChrome && styles.browserMode,
  ].filter(Boolean);

  return (
    <div className={[styles.shell, ...platformClasses].join(" ")}>
      {hasHeaderChrome && <AppHeader platform={platform} nativeDesktop={nativeDesktop} />}
      <Outlet />
    </div>
  );
}
