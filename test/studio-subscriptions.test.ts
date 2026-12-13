import { describe, expect, it, vi } from "vitest";
import { createSubscriptions } from "../src/bridge/subscriptions.ts";

describe("studio event subscriptions", () => {
  it("treats the same callback twice as two independent registrations", () => {
    const events = createSubscriptions();
    const listener = vi.fn();
    const unsubscribeFirst = events.subscribe("settings", listener);
    events.subscribe("settings", listener);

    events.dispatch("settings", 1);
    expect(listener).toHaveBeenCalledTimes(2);

    unsubscribeFirst();
    events.dispatch("settings", 2);
    expect(listener).toHaveBeenCalledTimes(3);
  });

  it("keeps dispatching after a listener throws", () => {
    const errors = vi.spyOn(console, "error").mockImplementation(() => {});
    const events = createSubscriptions();
    const second = vi.fn();
    events.subscribe("ompStatus", () => {
      throw new Error("boom");
    });
    events.subscribe("ompStatus", second);

    events.dispatch("ompStatus", { state: "ready" });
    expect(second).toHaveBeenCalledWith({ state: "ready" });
    expect(errors).toHaveBeenCalled();
    errors.mockRestore();
  });
});
