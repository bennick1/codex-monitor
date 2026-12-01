// @vitest-environment jsdom
import { StrictMode, type ReactElement } from "react";
import { act, cleanup, fireEvent, render as renderInto, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import App from "./App";
import { tokenSnapshot, totals } from "./test/tokenFixtures";
import type { WidgetPreferences } from "./types";

const api = vi.hoisted(() => ({ get: vi.fn(), tokenListen: vi.fn(), desktopListen: vi.fn(), refreshTokens: vi.fn(), expand: vi.fn(), quota: vi.fn(), preferences: vi.fn(), save: vi.fn(), drag: vi.fn(), phase: vi.fn(), regions: vi.fn(), account: vi.fn(), deepseek: vi.fn(), sideListen: vi.fn(), autostart: vi.fn(), desktop: vi.fn(), platform: vi.fn(), panelResize: vi.fn(), panelHide: vi.fn(), menu: vi.fn() }));
const visibility = vi.hoisted(() => ({ get: vi.fn(), listen: vi.fn() }));
vi.mock("./lib/bridge", () => ({
  getWidgetVisible: visibility.get, listenWidgetVisibility: visibility.listen,
  getDesktopPlatform: api.platform, resizeMenubarPanel: api.panelResize, hideMenubarPanel: api.panelHide, openOperationsMenu: api.menu,
  getTokenStatistics: api.get, listenTokenStatisticsUpdated: api.tokenListen, refreshTokenStatistics: api.refreshTokens,
  fetchSnapshots: api.quota, getPreferences: api.preferences, listenDesktopEvents: api.desktopListen,
  setSidebarPhase: api.phase, syncSidebarRegions: api.regions, getAccountUsage: api.account, getDeepSeekUsage: api.deepseek, listenSidebarRecovery: api.sideListen, listenSidebarDismiss: api.sideListen, listenSidebarPointer: api.sideListen, listenDeepSeekReady: api.sideListen,
  syncSidebarGlass: vi.fn(async () => "active"), listenSidebarGlassInvalidated: vi.fn(async () => () => {}),
  isTauri: api.desktop, getAutostart: api.autostart, setWidgetExpanded: api.expand, syncWidgetAppearance: vi.fn(async () => {}), startDragging: api.drag, updatePreferences: api.save, setAlwaysOnTop: vi.fn(),
}));
vi.mock("./lib/releasePage", () => ({ openReleasePage: vi.fn() }));
const prefs = { locked: false, alwaysOnTop: true, stayExpanded: false, pinnedProvider: null, autoRotateSeconds: 12, language: "zh-CN", appearance: "light", selectedSkin: "default" };
const quota = { provider: "codex", displayName: "CODEX", plan: "TEST", shortWindow: { remainingPercent: 74, resetsAt: null, windowSeconds: 18000 }, weeklyWindow: { remainingPercent: 42, resetsAt: null, windowSeconds: 604800 }, resetCredits: null, updatedAt: new Date().toISOString(), status: "ok", message: null };
async function flush() { await act(async () => { await Promise.resolve(); }); }
function render(node: ReactElement) {
  // App mounts into this existing host in production; it never creates a new
  // wrapper or moves the semantic main element when opacity changes.
  const container = document.createElement("div");
  container.id = "root";
  document.body.append(container);
  const view = renderInto(node, { container });
  return { ...view, unmount() { view.unmount(); container.remove(); } };
}
beforeEach(() => {
  vi.useFakeTimers(); vi.resetAllMocks();
  visibility.get.mockResolvedValue(true); visibility.listen.mockResolvedValue(() => {});
  api.desktop.mockReturnValue(true); api.platform.mockResolvedValue("macos"); api.panelResize.mockResolvedValue(undefined); api.panelHide.mockResolvedValue(undefined); api.menu.mockResolvedValue(undefined);
  api.get.mockResolvedValue(tokenSnapshot()); api.tokenListen.mockResolvedValue(() => {}); api.desktopListen.mockResolvedValue(() => {});
  api.save.mockImplementation(async value => { api.preferences.mockResolvedValue(value); }); api.autostart.mockResolvedValue(false); api.phase.mockResolvedValue(undefined); api.account.mockRejectedValue(new Error("synthetic unavailable")); api.deepseek.mockResolvedValue({ status: "signed_out", balance: null, spent: null }); api.sideListen.mockResolvedValue(() => {});
  api.regions.mockResolvedValue(undefined);
  api.expand.mockResolvedValue(undefined); api.quota.mockResolvedValue([quota]); api.preferences.mockResolvedValue(prefs); api.refreshTokens.mockResolvedValue({ queued: true });
});

describe("whole widget opacity with the production card and orb", () => {
  it("uses only the existing host and cleans up its opacity on unmount", async () => {
    api.preferences.mockResolvedValue({ ...prefs, opacityPercent: 60 });
    const view = render(<StrictMode><App /></StrictMode>); await flush();
    expect(view.container.children).toHaveLength(1);
    expect(view.container.firstElementChild).toBe(screen.getByRole("main"));
    expect(view.container.style.opacity).toBe("0.6");
    expect(view.container.style.transform).toBe("translateZ(0)");
    expect(view.container.classList.contains("widget-visual-root")).toBe(true);
    view.unmount();
    expect(view.container.style.opacity).toBe("");
    expect(view.container.style.transform).toBe("");
    expect(view.container.classList.contains("widget-visual-root")).toBe(false);
  });

  it.each(["default", "blur", "computer", "mecha-light"])("keeps %s skin opacity across full/compact expansion, collapse and preference events", async (skin) => {
    api.preferences.mockResolvedValue({ ...prefs, selectedSkin: skin, opacityPercent: 80 });
    const view = render(<App />); await flush();
    const root = view.container;
    expect(root.style.opacity).toBe("0.8");
    expect(screen.getByRole("main").parentElement).toBe(root);
    expect(screen.getByRole("main").style.opacity).toBe("");
    fireEvent.mouseDown(screen.getByRole("main"), { button: 0 });
    expect(api.drag).toHaveBeenCalledOnce();
    fireEvent.mouseEnter(screen.getByRole("main")); await flush();
    expect(screen.getByRole("main").className).toContain("quota-card--height-full");
    expect(root.style.opacity).toBe("0.8");
    expect(root.contains(screen.getByRole("region", { name: "Token 用量" }))).toBe(true);
    fireEvent.click(screen.getByRole("button", { name: "保持常态展开" }));
    await flush();
    expect(api.save).toHaveBeenLastCalledWith(expect.objectContaining({ selectedSkin: skin, opacityPercent: 80, stayExpanded: true }));
    expect(api.drag).toHaveBeenCalledOnce();

    act(() => api.desktopListen.mock.calls.at(-1)![0].onPreferences({ ...prefs, selectedSkin: skin, opacityPercent: 60 }));
    expect(root.style.opacity).toBe("0.6");
    api.quota.mockResolvedValue([{ ...quota, shortWindow: null }]);
    act(() => api.desktopListen.mock.calls.at(-1)![0].onRefresh()); await flush();
    expect(screen.getByRole("main").className).toContain("quota-card--height-compact");
    expect(root.style.opacity).toBe("0.6");
    fireEvent.mouseLeave(screen.getByRole("main"));
    await act(async () => { await vi.advanceTimersByTimeAsync(180); });
    expect(screen.getByRole("main").className).toContain("quota-orb");
    expect(screen.getByRole("main").parentElement).toBe(root);
    expect(root.style.opacity).toBe("0.6");
    act(() => api.desktopListen.mock.calls.at(-1)![0].onPreferences({ ...prefs, selectedSkin: skin, opacityPercent: 100 }));
    expect(root.style.opacity).toBe("1");
    expect(root.style.transform).toBe("");
  });

  it("uses 100% for older preferences and safely normalizes incoming invalid values", async () => {
    api.preferences.mockResolvedValue({ ...prefs, selectedSkin: "computer", language: "en", alwaysOnTop: false });
    const view = render(<App />); await flush();
    const root = view.container;
    expect(root.style.opacity).toBe("1");
    expect(screen.getByRole("main").className).toContain("skin-computer");
    for (const [input, expected] of [["60", "1"], [null, "1"], [Number.NaN, "1"], [0, "0.6"], [83, "0.85"]] as const) {
      act(() => api.desktopListen.mock.calls.at(-1)![0].onPreferences({ ...prefs, selectedSkin: "computer", opacityPercent: input }));
      expect(root.style.opacity).toBe(expected);
      expect(screen.getByRole("main").className).toContain("skin-computer");
    }
  });

  it("keeps floating opacity separate from sidebar glass and preserves both modes when saving", async () => {
    const saved = { ...prefs, selectedSkin: "mecha-light", opacityPercent: 60, displayMode: "sidebar",
      sidebarOpacity: .35, sidebarScale: 1.2, sidebarGlassEnabled: false, autoCheckUpdates: false, stayExpanded: true };
    api.preferences.mockResolvedValue(saved);
    const view = render(<App />); await flush();
    expect(view.container.style.opacity).toBe("");
    expect(view.container.style.transform).toBe("");
    expect(view.container.classList.contains("widget-visual-root")).toBe(false);
    fireEvent.contextMenu(screen.getByRole("main")); await flush();
    expect((screen.getByRole("combobox", { name: "悬浮窗皮肤" }) as HTMLSelectElement).value).toBe("mecha-light");
    expect((screen.getByRole("slider", { name: "背景不透明度" }) as HTMLInputElement).value).toBe("35");
    fireEvent.click(screen.getByRole("checkbox", { name: "自动检查更新" })); await flush();
    expect(api.save).toHaveBeenLastCalledWith(expect.objectContaining({ ...saved, autoCheckUpdates: true }));
    fireEvent.change(screen.getByRole("combobox", { name: "展示模式" }), { target: { value: "floating" } }); await flush();
    expect(view.container.style.opacity).toBe("0.6");
    expect(screen.getByRole("main").className).toContain("skin-mecha-light");
    expect(api.save).toHaveBeenLastCalledWith(expect.objectContaining({ ...saved, displayMode: "floating", autoCheckUpdates: true }));
    await preferenceEvent({ ...api.save.mock.calls.at(-1)![0], displayMode: "sidebar" });
    expect(view.container.style.opacity).toBe("");
    expect(view.container.style.transform).toBe("");
    expect(screen.getByRole("main").style.getPropertyValue("--sidebar-scale")).toBe("1.2");
  });

  it.each(["loading", "unavailable", "signed_out", "stale"])("dims %s states in both widget modes", async (status) => {
    api.preferences.mockResolvedValue({ ...prefs, opacityPercent: 60 });
    api.quota.mockResolvedValue([{ ...quota, status, shortWindow: null, weeklyWindow: null }]);
    const view = render(<App />); await flush();
    const root = view.container;
    expect(root.style.opacity).toBe("0.6");
    fireEvent.mouseEnter(screen.getByRole("main")); await flush();
    expect(root.style.opacity).toBe("0.6");
    expect(screen.getByRole("main").parentElement).toBe(root);
    expect(screen.getByRole("main").style.opacity).toBe("");
  });
});
afterEach(() => { cleanup(); vi.useRealTimers(); });
describe("App hover integration with the real TokenUsage component", () => {
  it("shrinks a restored expanded native footprint when starting in orb mode", async () => {
    render(<App />); await flush();
    expect(api.expand).toHaveBeenCalledWith(false);
    expect(screen.queryByRole("region", { name: "Token 用量" })).toBeNull();
  });

  it("does not collapse over a hover started before preferences finish loading", async () => {
    let resolve!: (value: typeof prefs) => void;
    api.preferences.mockReturnValue(new Promise((done) => { resolve = done; }));
    render(<App />); fireEvent.mouseEnter(screen.getByRole("main")); await flush();
    await act(async () => resolve(prefs));
    expect(api.expand).not.toHaveBeenCalledWith(false);
    expect(screen.getByRole("region", { name: "Token 用量" })).toBeTruthy();
  });

  it("mounts all four totals on hover before a slow query completes; panel hover retains original collapse delay", async () => {
    render(<StrictMode><App /></StrictMode>); await flush();
    expect(screen.queryByRole("region", { name: "Token 用量" })).toBeNull();
    api.get.mockImplementation(() => new Promise(() => {}));
    fireEvent.mouseEnter(screen.getByRole("main")); await flush();
    expect(screen.getByRole("region", { name: "Token 用量" })).toBeTruthy();
    for (const label of ["今日", "本周", "本月", "总计"]) expect(screen.getByText(label)).toBeTruthy();
    expect(screen.getByRole("progressbar").getAttribute("aria-valuenow")).toBe("74");
    const listens = api.tokenListen.mock.calls.length;
    fireEvent.mouseLeave(screen.getByRole("main"));
    await act(async () => { await vi.advanceTimersByTimeAsync(100); });
    fireEvent.mouseEnter(screen.getByRole("main"));
    await act(async () => { await vi.advanceTimersByTimeAsync(200); });
    expect(screen.getByRole("region", { name: "Token 用量" })).toBeTruthy();
    expect(api.tokenListen).toHaveBeenCalledTimes(listens); expect(api.refreshTokens).not.toHaveBeenCalled();
    fireEvent.mouseLeave(screen.getByRole("main"));
    await act(async () => { await vi.advanceTimersByTimeAsync(180); });
    expect(screen.queryByRole("region", { name: "Token 用量" })).toBeNull();
    expect(api.expand).toHaveBeenLastCalledWith(false);
  });
  it("Token failure leaves quota and controls usable; later event updates visible totals", async () => {
    api.get.mockRejectedValue(new Error("offline"));
    render(<App />); await flush(); fireEvent.mouseEnter(screen.getByRole("main")); await flush();
    expect(screen.queryByText("统计暂不可用")).toBeNull();
    expect(screen.getAllByText("—")).toHaveLength(4);
    expect(screen.getByRole("progressbar")).toBeTruthy();
    expect(screen.getByRole("button", { name: "取消置顶" })).toBeTruthy();
    api.get.mockResolvedValue(tokenSnapshot({ today: totals("456") }));
    act(() => api.tokenListen.mock.calls[0][0]({ schemaVersion: 1, sourceId: "synthetic-source-a", generation: "7", scanning: false }));
    await act(async () => { await vi.advanceTimersByTimeAsync(500); });
    expect(screen.getByLabelText("今日: 456")).toBeTruthy();
  });
  it.each(["quota", "tokens"])("manual refresh isolates a %s failure", async (failed) => {
    render(<App />); await flush(); fireEvent.mouseEnter(screen.getByRole("main")); await flush();
    if (failed === "quota") api.quota.mockRejectedValue(new Error("quota")); else api.refreshTokens.mockRejectedValue(new Error("tokens"));
    act(() => api.desktopListen.mock.calls[0][0].onRefresh()); await flush();
    expect(api.refreshTokens).toHaveBeenCalledOnce();
    expect(screen.getByRole("progressbar")).toBeTruthy();
    expect(screen.getByLabelText("本周: 1,200")).toBeTruthy();
    if (failed === "tokens") expect(screen.queryByText("暂未更新")).toBeNull();
  });
  it("preserves follow-system appearance while open", async () => {
    let change = () => {}; const media = { matches: false, addEventListener: (_: string, cb: () => void) => { change = cb; }, removeEventListener: vi.fn() };
    vi.stubGlobal("matchMedia", () => media); api.preferences.mockResolvedValue({ ...prefs, appearance: "system" });
    render(<App />); await flush(); fireEvent.mouseEnter(screen.getByRole("main")); await flush();
    expect(screen.getByRole("main").className).toContain("theme-light");
    act(() => { media.matches = true; change(); });
    expect(screen.getByRole("main").className).toContain("theme-dark");
    vi.unstubAllGlobals();
  });

  it.each(["system", "light", "dark"])("applies %s appearance to the sidebar and responds only when following the system", async (appearance) => {
    let change = () => {};
    const media = { matches: false, addEventListener: (_: string, cb: () => void) => { change = cb; }, removeEventListener: vi.fn() };
    vi.stubGlobal("matchMedia", () => media);
    api.preferences.mockResolvedValue({ ...prefs, displayMode: "sidebar", appearance });
    const view = render(<App />); await flush();
    expect(screen.getByRole("main").className).toContain(`sidebar--theme-${appearance === "dark" ? "dark" : "light"}`);
    act(() => { media.matches = true; change(); });
    expect(screen.getByRole("main").className).toContain(`sidebar--theme-${appearance === "light" ? "light" : "dark"}`);
    act(() => { media.matches = false; change(); });
    expect(screen.getByRole("main").className).toContain(`sidebar--theme-${appearance === "dark" ? "dark" : "light"}`);
    view.unmount(); expect(media.removeEventListener).toHaveBeenCalled();
    vi.unstubAllGlobals();
  });

  it("loads valid skins, rejects invalid values, and applies desktop changes immediately", async () => {
    api.preferences.mockResolvedValue({ ...prefs, selectedSkin: "blur" });
    const view = render(<App />); await flush();
    expect(screen.getByRole("main").className).toContain("quota-orb--skin-blur");
    act(() => api.desktopListen.mock.calls[0][0].onPreferences({ ...prefs, selectedSkin: "computer" }));
    expect(screen.getByRole("main").className).toContain("quota-orb--skin-computer");
    view.unmount();

    api.preferences.mockResolvedValue({ ...prefs, selectedSkin: "whatever" });
    render(<App />); await flush();
    expect(screen.getByRole("main").className).not.toMatch(/skin-(blur|computer)/);
  });
});

 it("keeps the display menu operable after pointer exit and switches to the sidebar", async () => {
  render(<App />); await flush(); fireEvent.mouseEnter(screen.getByRole("main")); await flush();
  fireEvent.click(screen.getByRole("button", { name: "展示模式" }));
  fireEvent.mouseLeave(screen.getByRole("main"));
  await act(async () => { await vi.advanceTimersByTimeAsync(1000); });
  expect(screen.getByRole("dialog", { name: "展示模式" })).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "切换到侧边栏" })); await flush();
  expect(api.save).toHaveBeenLastCalledWith(expect.objectContaining({ displayMode: "sidebar", sidebarSide: "right", locked: false }));
  expect(screen.getByRole("main", { name: "侧边栏" })).toBeTruthy();
 });


it("restores top docking and persists the quick direction cycle through the real preferences flow", async () => {
  api.preferences.mockResolvedValue({ ...prefs, displayMode: "sidebar", sidebarSide: "top", stayExpanded: true });
  render(<App />); await flush();
  expect(screen.getByRole("main").className).toContain("sidebar--top");
  fireEvent.click(screen.getByRole("button", { name: "贴靠顶部，切换到右侧" })); await flush();
  expect(api.save).toHaveBeenLastCalledWith(expect.objectContaining({ sidebarSide: "right", displayMode: "sidebar" }));
  fireEvent.click(screen.getByRole("button", { name: "贴靠右侧，切换到左侧" })); await flush();
  fireEvent.click(screen.getByRole("button", { name: "贴靠左侧，切换到顶部" })); await flush();
  expect(api.save).toHaveBeenLastCalledWith(expect.objectContaining({ sidebarSide: "top" }));
  expect(screen.getByRole("main").className).toContain("sidebar--top");
});

function pendingSaves() {
  const pending: { resolve: () => void; reject: (error: Error) => void }[] = [];
  api.save.mockImplementation(() => new Promise<void>((resolve, reject) => { pending.push({ resolve, reject }); }));
  return pending;
}
async function sidebarSizeControl() {
  api.preferences.mockResolvedValue({ ...prefs, displayMode: "sidebar", stayExpanded: true, sidebarScale: 1.3 });
  render(<App />); await flush();
  fireEvent.contextMenu(screen.getByRole("main")); await flush();
  return screen.getByRole("slider", { name: "侧边栏大小" }) as HTMLInputElement;
}
async function stepSizeLeft(slider: HTMLInputElement) {
  fireEvent.change(slider, { target: { value: String(Number(slider.value) - 10) } });
  fireEvent.keyUp(slider, { key: "ArrowLeft" });
  await flush();
}
async function preferenceEvent(value: WidgetPreferences) {
  act(() => api.desktopListen.mock.calls.at(-1)![0].onPreferences(value));
  await flush();
}

it("migrates missing glass preferences to enabled and retains an explicitly disabled saved value", async () => {
  api.preferences.mockResolvedValue({ ...prefs, displayMode: "sidebar", stayExpanded: true });
  render(<App />); await flush();
  fireEvent.contextMenu(screen.getByRole("main")); await flush();
  expect((screen.getByRole("switch", { name: "毛玻璃效果" }) as HTMLInputElement).checked).toBe(true);
  fireEvent.click(screen.getByRole("switch", { name: "毛玻璃效果" })); await flush();
  expect(api.save).toHaveBeenLastCalledWith(expect.objectContaining({ sidebarGlassEnabled: false, sidebarOpacity: .9 }));
  await preferenceEvent(api.save.mock.calls.at(-1)![0]);
  expect((screen.getByRole("switch", { name: "毛玻璃效果" }) as HTMLInputElement).checked).toBe(false);
});

it("applies the native size during a held drag before releasing the pointer", async () => {
  const pending = pendingSaves();
  api.phase.mockImplementation(async () => ({ width: 376, height: 580, scale: api.save.mock.calls.at(-1)?.[0].sidebarScale ?? 1.3 }));
  const slider = await sidebarSizeControl();
  fireEvent.pointerDown(slider);
  for (const value of [110, 80]) {
    fireEvent.change(slider, { target: { value: String(value) } });
    await flush();
    expect(api.save).toHaveBeenLastCalledWith(expect.objectContaining({ sidebarScale: value / 100 }));
    expect(screen.getByRole("main").style.getPropertyValue("--sidebar-scale")).toBe(String(value / 100));
  }
  fireEvent.pointerUp(slider);
  expect(api.save).toHaveBeenCalledTimes(2);
  api.preferences.mockResolvedValue(api.save.mock.calls[1][0]);
  await act(async () => pending.forEach(save => save.resolve()));
  await flush();
  expect(slider.value).toBe("80");
});

it("keeps all five size steps when older save events arrive between keyboard inputs", async () => {
  const pending = pendingSaves();
  const slider = await sidebarSizeControl();
  await stepSizeLeft(slider);
  await stepSizeLeft(slider);
  await preferenceEvent(api.save.mock.calls[0][0]);
  expect(slider.value).toBe("110");
  await stepSizeLeft(slider);
  await preferenceEvent(api.save.mock.calls[1][0]);
  await stepSizeLeft(slider);
  await preferenceEvent(api.save.mock.calls[2][0]);
  await stepSizeLeft(slider);
  await preferenceEvent(api.save.mock.calls[3][0]);
  await preferenceEvent(api.save.mock.calls[4][0]);
  expect(api.save.mock.calls.map(([value]) => value.sidebarScale)).toEqual([1.2, 1.1, 1, .9, .8]);
  expect(slider.value).toBe("80");
  const latest = api.save.mock.calls[4][0];
  api.preferences.mockResolvedValue({ ...latest, sidebarShowDeepseek: false });
  await act(async () => { pending.forEach(save => save.resolve()); }); await flush();
  expect(slider.value).toBe("80");
  expect((screen.getByRole("switch", { name: "显示 DeepSeek" }) as HTMLInputElement).checked).toBe(false);
  await preferenceEvent({ ...latest, sidebarScale: .9 });
  expect(slider.value).toBe("90");
});

it("does not roll back later size input when an older save fails", async () => {
  const pending = pendingSaves();
  const slider = await sidebarSizeControl();
  await stepSizeLeft(slider);
  await stepSizeLeft(slider);
  await act(async () => pending[0].reject(new Error("older save failed"))); await flush();
  expect(slider.value).toBe("110");
  expect(screen.queryByText("设置保存失败，已恢复之前的状态。")).toBeNull();
  api.preferences.mockResolvedValue(api.save.mock.calls[1][0]);
  await act(async () => pending[1].resolve()); await flush();
  expect(slider.value).toBe("110");
});

it("reconciles a final failed save with disk and then accepts external preference events", async () => {
  const pending = pendingSaves();
  const slider = await sidebarSizeControl();
  await stepSizeLeft(slider);
  await stepSizeLeft(slider);
  await act(async () => pending[0].resolve()); await flush();
  const saved = api.save.mock.calls[0][0];
  api.preferences.mockResolvedValue(saved);
  await act(async () => pending[1].reject(new Error("latest save failed"))); await flush();
  expect(slider.value).toBe("120");
  expect(screen.getByText("设置保存失败，已恢复之前的状态。")).toBeTruthy();
  await preferenceEvent({ ...saved, sidebarScale: .9 });
  expect(slider.value).toBe("90");
});

it.each(["success", "failure"])("does not apply a %s reconciliation read after a newer size input", async result => {
  const pending = pendingSaves();
  const slider = await sidebarSizeControl();
  await stepSizeLeft(slider);
  const older = api.save.mock.calls[0][0];
  let finishRead!: (value: WidgetPreferences) => void;
  api.preferences.mockImplementationOnce(() => new Promise<WidgetPreferences>(resolve => { finishRead = resolve; }));
  await act(async () => { if (result === "success") pending[0].resolve(); else pending[0].reject(new Error("older save failed")); }); await flush();
  await stepSizeLeft(slider);
  const latest = api.save.mock.calls[1][0];
  expect(slider.value).toBe("110");
  await act(async () => finishRead(older)); await flush();
  expect(slider.value).toBe("110");
  await preferenceEvent(older);
  expect(slider.value).toBe("110");
  api.preferences.mockResolvedValue(latest);
  await act(async () => pending[1].resolve()); await flush();
  expect(slider.value).toBe("110");
});

it("falls back to the last confirmed preference when the final save and read both fail", async () => {
  const pending = pendingSaves();
  const slider = await sidebarSizeControl();
  await stepSizeLeft(slider);
  await stepSizeLeft(slider);
  api.preferences.mockRejectedValue(new Error("read unavailable"));
  await act(async () => {
    pending[0].reject(new Error("older save failed"));
    pending[1].reject(new Error("latest save failed"));
  }); await flush();
  expect(slider.value).toBe("130");
  await preferenceEvent({ ...api.save.mock.calls[1][0], sidebarScale: .8 });
  expect(slider.value).toBe("80");
});


it("preserves browser preference edits instead of rereading static preview defaults", async () => {
  api.desktop.mockReturnValue(false);
  const slider = await sidebarSizeControl();
  const reads = api.preferences.mock.calls.length;
  await stepSizeLeft(slider);
  expect(slider.value).toBe("120");
  expect(api.preferences).toHaveBeenCalledTimes(reads);
});

it("repeats reconciliation when an external preference change arrives during the read", async () => {
  const pending = pendingSaves();
  const slider = await sidebarSizeControl();
  await stepSizeLeft(slider);
  const latest = api.save.mock.calls[0][0];
  let finishRead!: (value: WidgetPreferences) => void;
  api.preferences.mockImplementationOnce(() => new Promise<WidgetPreferences>(resolve => { finishRead = resolve; }));
  await act(async () => pending[0].resolve()); await flush();
  const external = { ...latest, sidebarScale: .9 };
  await preferenceEvent(external);
  expect(slider.value).toBe("120");
  api.preferences.mockResolvedValue(external);
  await act(async () => finishRead(latest)); await flush();
  expect(slider.value).toBe("90");
});


it("retains an earlier confirmed save if a later save and its read fail", async () => {
  const pending = pendingSaves();
  const slider = await sidebarSizeControl();
  await stepSizeLeft(slider);
  await stepSizeLeft(slider);
  await act(async () => pending[0].resolve()); await flush();
  expect(slider.value).toBe("110");
  api.preferences.mockRejectedValue(new Error("read unavailable"));
  await act(async () => pending[1].reject(new Error("latest save failed"))); await flush();
  expect(slider.value).toBe("120");
});


describe("menu bar application integration", () => {
  it("suspends hidden menu-bar statistics and animations, then refreshes once when shown", async () => {
    visibility.get.mockResolvedValue(false);
    api.preferences.mockResolvedValue({ ...prefs, displayMode: "menubar" });
    const view = render(<App />); await flush();
    expect(view.container.dataset.windowActive).toBe("false");
    expect(api.get).not.toHaveBeenCalled();
    act(() => api.tokenListen.mock.calls[0][0]({ sourceId: "synthetic-source-a", generation: "8" }));
    await act(async () => { await vi.advanceTimersByTimeAsync(10 * 60_000); });
    expect(api.get).not.toHaveBeenCalled();

    act(() => visibility.listen.mock.calls[0][0](true)); await flush();
    expect(view.container.dataset.windowActive).toBe("true");
    expect(api.get).toHaveBeenCalledOnce();
    expect(api.quota).toHaveBeenCalledExactlyOnceWith(false);
    expect(screen.getByLabelText("本周: 1,200")).toBeTruthy();

    act(() => visibility.listen.mock.calls[0][0](false));
    act(() => api.tokenListen.mock.calls[0][0]({ sourceId: "synthetic-source-a", generation: "9" }));
    await act(async () => { await vi.advanceTimersByTimeAsync(10 * 60_000); });
    expect(api.get).toHaveBeenCalledOnce();
    expect(view.container.dataset.windowActive).toBe("false");
    act(() => visibility.listen.mock.calls[0][0](true)); await flush();
    expect(api.get).toHaveBeenCalledTimes(2);
    expect(api.quota).toHaveBeenCalledTimes(2);
    expect(api.refreshTokens).not.toHaveBeenCalled();
  });

  it("shows the complete expanded card and bypasses floating drag, hover and expansion preferences", async () => {
    api.preferences.mockResolvedValue({ ...prefs, displayMode: "menubar", opacityPercent: 60, locked: true, stayExpanded: true });
    const view = render(<App />); await flush();
    const main = screen.getByRole("main");
    expect(main.dataset.host).toBe("menubar");
    expect(main.className).toContain("quota-card--tokens");
    expect(main.className).toContain("quota-card--height-full");
    expect(screen.getByRole("region", { name: "Token 用量" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "查看统计" })).toBeNull();
    expect(screen.queryByRole("button", { name: "返回额度" })).toBeNull();
    expect(view.container.style.opacity).toBe("");
    expect(view.container.style.transform).toBe("");
    expect(view.container.classList.contains("widget-visual-root")).toBe(false);
    expect(api.panelResize).toHaveBeenLastCalledWith(514);
    api.expand.mockClear(); api.drag.mockClear(); api.quota.mockClear();
    fireEvent.mouseEnter(main); fireEvent.mouseLeave(main); fireEvent.mouseDown(main, { button: 0 });
    await act(async () => { await vi.advanceTimersByTimeAsync(1000); });
    expect(api.expand).not.toHaveBeenCalled();
    expect(api.drag).not.toHaveBeenCalled();
    expect(api.quota).not.toHaveBeenCalled();
  });

  it("consumes backend notifications and keeps the existing weekly-only height without online polling", async () => {
    api.preferences.mockResolvedValue({ ...prefs, displayMode: "menubar" });
    render(<App />); await flush();
    api.quota.mockClear();
    fireEvent.focus(window);
    fireEvent(document, new Event("visibilitychange"));
    await act(async () => { await vi.advanceTimersByTimeAsync(10 * 60_000); });
    expect(api.quota).not.toHaveBeenCalled();
    act(() => api.desktopListen.mock.calls.at(-1)![0].onSnapshots([{ ...quota, shortWindow: null, accountGeneration: 3 }]));
    expect(screen.getAllByRole("progressbar")).toHaveLength(1);
    expect(screen.getByRole("main").className).toContain("quota-card--height-compact");
    expect(api.panelResize).toHaveBeenLastCalledWith(460);
    expect(screen.getByRole("region", { name: "Token 用量" })).toBeTruthy();
    act(() => api.desktopListen.mock.calls.at(-1)![0].onSnapshots([{ ...quota, shortWindow: null, weeklyWindow: null, status: "signed_out", accountGeneration: 4 }]));
    expect(screen.queryByRole("progressbar")).toBeNull();
    expect(screen.getByRole("main").className).toContain("quota-card--signed_out");
  });

  it("routes existing header controls to working host actions without changing floating preferences", async () => {
    const saved = { ...prefs, displayMode: "menubar", alwaysOnTop: false, stayExpanded: false, opacityPercent: 75 };
    api.preferences.mockResolvedValue(saved);
    render(<App />); await flush();
    fireEvent.click(screen.getByRole("button", { name: "更多" })); await flush();
    expect(api.menu).toHaveBeenCalledOnce();
    fireEvent.contextMenu(screen.getByRole("main")); await flush();
    expect(api.menu).toHaveBeenCalledTimes(2);
    fireEvent.click(screen.getByRole("button", { name: "收起面板" })); await flush();
    expect(api.panelHide).toHaveBeenCalledOnce();
    fireEvent.keyDown(window, { key: "Escape" }); await flush();
    expect(api.panelHide).toHaveBeenCalledTimes(2);
    expect(api.save).not.toHaveBeenCalled();
    const floating = screen.getByRole("button", { name: "切换到悬浮窗" });
    expect(floating.hasAttribute("aria-pressed")).toBe(false);
    fireEvent.click(floating); await flush();
    expect(api.save).toHaveBeenLastCalledWith(expect.objectContaining({ ...saved, displayMode: "floating" }));
  });

  it("keeps model and quota-week tabs directly usable in the same expanded card", async () => {
    api.preferences.mockResolvedValue({ ...prefs, displayMode: "menubar" });
    render(<App />); await flush();
    fireEvent.click(screen.getByRole("button", { name: "按模型" }));
    expect(screen.getByRole("group", { name: "统计周期" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "额度周" }));
    expect(screen.getByRole("button", { name: "额度周" }).getAttribute("aria-pressed")).toBe("true");
    expect(screen.getByText("当前额度周不可用")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "总览" }));
    expect(screen.getByLabelText("本周: 1,200")).toBeTruthy();
    expect(api.save).not.toHaveBeenCalled();
    expect(api.panelHide).not.toHaveBeenCalled();
  });

  it("does not offer the macOS-only mode in a Windows display menu", async () => {
    api.platform.mockResolvedValue("windows");
    render(<App />); await flush(); fireEvent.mouseEnter(screen.getByRole("main")); await flush();
    fireEvent.click(screen.getByRole("button", { name: "展示模式" }));
    expect(screen.queryByRole("button", { name: "仅菜单栏" })).toBeNull();
    expect(screen.getByRole("button", { name: "切换到侧边栏" })).toBeTruthy();
  });
});
