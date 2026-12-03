import { useEffect, useState } from "react";
import { getWidgetVisible, isTauri, listenWidgetVisibility } from "../lib/bridge";

/** Native window visibility is independent of WebKit's document visibility. */
export function useWindowActivity(): boolean {
  // A menu-bar WebView starts hidden. Do not start display queries while its
  // first native visibility read is still in flight.
  const [active, setActive] = useState(() => !isTauri() && document.visibilityState !== "hidden");
  useEffect(() => {
    let stopped = false;
    let nativeVisible = !isTauri();
    let eventVersion = 0;
    let readVersion = 0;
    let unlisten: (() => void) | undefined;
    const publish = () => {
      if (!stopped) setActive(nativeVisible && document.visibilityState !== "hidden");
    };
    const read = async () => {
      const event = eventVersion;
      const request = ++readVersion;
      try {
        const visible = await getWidgetVisible();
        // A show/hide received after this read started always wins.
        if (stopped || event !== eventVersion || request !== readVersion) return;
        nativeVisible = visible;
        publish();
      } catch {
        // Keep the UI usable if the native bridge is unavailable. A later
        // native event, focus, or document visibility change retries the state.
        if (stopped || event !== eventVersion || request !== readVersion) return;
        nativeVisible = true;
        publish();
      }
    };
    const visibility = () => {
      publish();
      if (document.visibilityState !== "hidden") void read();
    };
    const focus = () => { void read(); };
    document.addEventListener("visibilitychange", visibility);
    window.addEventListener("focus", focus);
    // Subscribe before the initial read so the hidden-to-shown edge cannot be
    // lost during startup. No polling is needed for a static native window.
    void listenWidgetVisibility(visible => {
      ++eventVersion;
      nativeVisible = visible;
      publish();
    }).then(stop => {
      if (stopped) { stop(); return; }
      unlisten = stop;
      return read();
    }).catch(() => { if (!stopped) void read(); });
    return () => {
      stopped = true;
      unlisten?.();
      document.removeEventListener("visibilitychange", visibility);
      window.removeEventListener("focus", focus);
    };
  }, []);
  return active;
}
