// @vitest-environment jsdom
import { StrictMode } from "react";
import { act, cleanup, fireEvent, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { useWindowActivity } from "./useWindowActivity";

const api = vi.hoisted(() => ({ get: vi.fn(), listen: vi.fn(), native: vi.fn() }));
vi.mock("../lib/bridge", () => ({ getWidgetVisible: api.get, listenWidgetVisibility: api.listen, isTauri: api.native }));
let listeners: Set<(visible: boolean) => void>;
let documentVisible = true;
async function flush() { await act(async () => { await Promise.resolve(); }); }
function nativeVisibility(visible: boolean) { act(() => { for (const handler of listeners) handler(visible); }); }
function documentVisibility(visible: boolean) {
  documentVisible = visible;
  fireEvent(document, new Event("visibilitychange"));
}
function deferred<T>() { let resolve!: (value: T) => void; const promise = new Promise<T>(done => { resolve = done; }); return { promise, resolve }; }

beforeEach(() => {
  vi.useFakeTimers(); vi.resetAllMocks(); listeners = new Set(); documentVisible = true;
  vi.spyOn(document, "visibilityState", "get").mockImplementation(() => documentVisible ? "visible" : "hidden");
  api.native.mockReturnValue(true); api.get.mockResolvedValue(false);
  api.listen.mockImplementation(async handler => { listeners.add(handler); return () => listeners.delete(handler); });
});
afterEach(() => { cleanup(); vi.restoreAllMocks(); vi.useRealTimers(); });

it("starts native windows inactive and follows show/hide without polling", async () => {
  const hook = renderHook(() => useWindowActivity());
  expect(hook.result.current).toBe(false);
  await flush();
  expect(api.listen.mock.invocationCallOrder[0]).toBeLessThan(api.get.mock.invocationCallOrder[0]);
  expect(hook.result.current).toBe(false);
  nativeVisibility(true); expect(hook.result.current).toBe(true);
  nativeVisibility(false); expect(hook.result.current).toBe(false);
  await act(async () => { await vi.advanceTimersByTimeAsync(30 * 60_000); });
  expect(api.get).toHaveBeenCalledOnce(); expect(vi.getTimerCount()).toBe(0);
  hook.unmount(); expect(listeners.size).toBe(0);
});

it("never overwrites a newer native visibility event with a delayed startup read", async () => {
  const pending = deferred<boolean>(); api.get.mockReturnValue(pending.promise);
  const hook = renderHook(() => useWindowActivity()); await flush();
  nativeVisibility(true);
  await act(async () => pending.resolve(false));
  expect(hook.result.current).toBe(true);
});

it("combines native visibility with document visibility and ignores focus loss alone", async () => {
  api.get.mockResolvedValue(true);
  const hook = renderHook(() => useWindowActivity()); await flush();
  fireEvent.blur(window); expect(hook.result.current).toBe(true);
  documentVisibility(false); expect(hook.result.current).toBe(false);
  nativeVisibility(true); expect(hook.result.current).toBe(false);
  documentVisibility(true); await flush(); expect(hook.result.current).toBe(true);
  nativeVisibility(false); fireEvent.blur(window); expect(hook.result.current).toBe(false);
});

it("cleans late listeners and survives StrictMode without a second owner", async () => {
  const hook = renderHook(() => useWindowActivity(), { wrapper: StrictMode }); await flush();
  expect(listeners.size).toBe(1);
  hook.unmount(); expect(listeners.size).toBe(0);
  const pending = deferred<() => void>(); const stop = vi.fn(); api.listen.mockReturnValue(pending.promise);
  const late = renderHook(() => useWindowActivity()); late.unmount();
  await act(async () => pending.resolve(stop)); expect(stop).toHaveBeenCalledOnce();
});

it("keeps browser previews active and recovers from a failed native read on focus", async () => {
  api.native.mockReturnValue(false); api.get.mockResolvedValue(true);
  const browser = renderHook(() => useWindowActivity()); expect(browser.result.current).toBe(true);
  await flush(); browser.unmount();
  api.native.mockReturnValue(true); api.get.mockRejectedValueOnce(new Error("unavailable"));
  const native = renderHook(() => useWindowActivity()); await flush(); expect(native.result.current).toBe(true);
  api.get.mockResolvedValue(false); fireEvent.focus(window); await flush(); expect(native.result.current).toBe(false);
});
