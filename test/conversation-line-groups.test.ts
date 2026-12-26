import { describe, expect, it } from "vitest";
import { layoutConversationLine } from "../src/renderer/src/features/tsp/conversation-line-groups.ts";
import { applyMessage, createDocument } from "../src/shared/tsp/document.ts";
import {
  parseUserTimeTitle,
  userMessages,
  type UserMessage,
} from "../src/shared/tsp/user-messages.ts";
import { loadTspFixture, tspDocMessages } from "./tsp-fixtures.ts";

const at = (year: number, month: number, day: number, hour = 12, minute = 0) =>
  new Date(year, month - 1, day, hour, minute, 0).getTime();

function message(id: string, time: number | null, text = id): UserMessage {
  return { id, text, at: time };
}

describe("parseUserTimeTitle", () => {
  it("parses omp.user.time local titles, including single-digit months/days", () => {
    expect(parseUserTimeTitle("2026/10/20 18:35:00")).toBe(at(2026, 10, 20, 18, 35));
    expect(parseUserTimeTitle("2026/11/9 15:21:03")).toBe(new Date(2026, 10, 9, 15, 21, 3).getTime());
    expect(parseUserTimeTitle("2026/1/2")).toBe(new Date(2026, 0, 2, 0, 0, 0).getTime());
  });

  it("parses locale-localized Chinese and AM/PM titles", () => {
    // 真实 omp 在 zh-CN Windows 上把 omp.user.time 的 title 写成带「上午 / 下午」的形式。
    expect(parseUserTimeTitle("2026/1/5 上午9:00:00")).toBe(new Date(2026, 0, 5, 9, 0, 0).getTime());
    expect(parseUserTimeTitle("2026/1/5 下午9:07:00")).toBe(new Date(2026, 0, 5, 21, 7, 0).getTime());
    expect(parseUserTimeTitle("2026/1/5 上午12:30:00")).toBe(new Date(2026, 0, 5, 0, 30, 0).getTime());
    expect(parseUserTimeTitle("2026/1/5 下午12:30:00")).toBe(new Date(2026, 0, 5, 12, 30, 0).getTime());
    expect(parseUserTimeTitle("2026/1/5 9:07:00 PM")).toBe(new Date(2026, 0, 5, 21, 7, 0).getTime());
    expect(parseUserTimeTitle("2026/1/5 下午1:00:00")).toBe(new Date(2026, 0, 5, 13, 0, 0).getTime());
    expect(parseUserTimeTitle("2026年1月5日 上午9:07:00")).toBe(new Date(2026, 0, 5, 9, 7, 0).getTime());
    expect(parseUserTimeTitle("2026/1/5 午後9:07:00")).toBe(new Date(2026, 0, 5, 21, 7, 0).getTime());
    expect(parseUserTimeTitle("1/5/2026, 9:07:00 AM")).toBe(new Date(2026, 0, 5, 9, 7, 0).getTime());
    expect(parseUserTimeTitle("1/5/2026, 9:07:00 PM")).toBe(new Date(2026, 0, 5, 21, 7, 0).getTime());
  });

  it("rejects impossible dates and time-only strings", () => {
    expect(parseUserTimeTitle("2026/2/30 10:00:00")).toBeNull();
    expect(parseUserTimeTitle("2026/13/1 10:00:00")).toBeNull();
    expect(parseUserTimeTitle("2026/12/1 24:00:00")).toBeNull();
    expect(parseUserTimeTitle("2026/1/5 上午13:00:00")).toBeNull();
    expect(parseUserTimeTitle("18:35")).toBeNull();
  });
});

describe("userMessages timestamps", () => {
  it("reads the full datetime from the omp.user.time title in a real fixture", () => {
    const doc = createDocument();
    for (const { message: frame } of tspDocMessages(loadTspFixture("task"))) {
      applyMessage(doc, frame);
    }
    const messages = userMessages(doc);
    expect(messages.length).toBeGreaterThan(0);
    expect(messages[0]!.at).toBe(new Date(2026, 9, 20, 18, 35, 0).getTime());
  });
});

describe("layoutConversationLine", () => {
  it("stays ungrouped when the uniform tick pitch is at least 8px", () => {
    const messages = Array.from({ length: 100 }, (_, index) =>
      message(`m${index}`, at(2026, 1, 1 + index)),
    );
    const layout = layoutConversationLine(messages, 800); // 800 / 100 = 8px
    expect(layout.level).toBe("none");
    expect(layout.marks).toHaveLength(100);
    expect(layout.marks.every((mark) => mark.shape === "tick" && mark.count === 1)).toBe(true);
  });

  it("merges by local day first once pitch drops below 8px", () => {
    const messages: UserMessage[] = [];
    for (let day = 1; day <= 30; day += 1) {
      for (let turn = 0; turn < 4; turn += 1) {
        messages.push(message(`m${day}-${turn}`, at(2026, 12, day, 9 + turn)));
      }
    }
    const layout = layoutConversationLine(messages, 800); // 800 / 120 = 6.67px
    expect(layout.level).toBe("day");
    expect(layout.marks).toHaveLength(30);
    expect(layout.marks.every((mark) => mark.count === 4 && mark.shape === "bar")).toBe(true);
    expect(layout.marks[0]!.start).toBe(0);
    expect(layout.marks[29]!.end).toBe(120);
    for (let index = 1; index < layout.marks.length; index += 1) {
      expect(layout.marks[index]!.start).toBe(layout.marks[index - 1]!.end);
      expect(layout.marks[index]!.at!).toBeGreaterThan(layout.marks[index - 1]!.at!);
    }
  });

  it("skips day grouping when every day has only one message and groups by Monday-based week", () => {
    // 2026-12-21 是周一：第一周 21–27 共 7 条，第二周 28–30 共 3 条。
    const messages = Array.from({ length: 10 }, (_, index) =>
      message(`m${index}`, at(2026, 12, 21 + index)),
    );
    const layout = layoutConversationLine(messages, 40); // pitch 4px, maxGroups 5
    expect(layout.level).toBe("week");
    expect(layout.marks.map((mark) => mark.count)).toEqual([7, 3]);
    expect(layout.marks[0]!.start).toBe(0);
    expect(layout.marks[1]!.end).toBe(10);
    expect(layout.marks.every((mark) => mark.shape === "bar")).toBe(true);
  });

  it("falls through day and week to month when coarser periods fit", () => {
    const messages = [
      message("a", at(2026, 11, 2)),
      message("b", at(2026, 11, 16)),
      message("c", at(2026, 12, 1)),
      message("d", at(2026, 12, 15)),
    ];
    const layout = layoutConversationLine(messages, 16); // maxGroups 2
    expect(layout.level).toBe("month");
    expect(layout.marks.map((mark) => mark.count)).toEqual([2, 2]);
    expect(layout.marks.map((mark) => mark.start)).toEqual([0, 2]);
  });

  it("keeps the coarsest month level if it still does not fit the rail", () => {
    const messages = [
      message("oct-1", at(2026, 10, 5)),
      message("oct-2", at(2026, 10, 20)),
      message("nov", at(2026, 11, 5)),
      message("dec", at(2026, 12, 5)),
    ];
    const layout = layoutConversationLine(messages, 16); // month groups 3 > maxGroups 2, but < 4 messages
    expect(layout.level).toBe("month");
    expect(layout.marks.map((mark) => mark.count)).toEqual([2, 1, 1]);
  });

  it("degrades thin rounded blocks to short lines while keeping tall blocks as bars", () => {
    const messages: UserMessage[] = [];
    for (let day = 0; day < 99; day += 1) {
      messages.push(message(`single-${day}`, at(2026, 1, 1 + day)));
    }
    for (let turn = 0; turn < 11; turn += 1) {
      messages.push(message(`dense-${turn}`, at(2026, 4, 10, 8 + turn)));
    }
    const layout = layoutConversationLine(messages, 800); // 100 day groups, 110 messages
    expect(layout.level).toBe("day");
    expect(layout.marks).toHaveLength(100);
    expect(layout.marks.slice(0, 99).every((mark) => mark.count === 1 && mark.shape === "line")).toBe(true);
    expect(layout.marks[99]!.count).toBe(11);
    expect(layout.marks[99]!.shape).toBe("bar");
  });

  it("does not merge messages without timestamps", () => {
    const messages = Array.from({ length: 12 }, (_, index) => message(`m${index}`, null));
    const layout = layoutConversationLine(messages, 32); // pitch 2.67px, but no periods can merge
    expect(layout.level).toBe("none");
    expect(layout.marks).toHaveLength(12);
    expect(layout.marks.every((mark) => mark.shape === "tick")).toBe(true);
  });

  it("leaves undated messages as separate groups next to dated ones", () => {
    const messages = [
      message("mon-a", at(2026, 12, 21)),
      message("no-time", null),
      message("mon-b", at(2026, 12, 22)),
      message("wed", at(2026, 12, 23)),
      message("next-week", at(2026, 12, 28)),
    ];
    const layout = layoutConversationLine(messages, 39); // pitch 7.8px, maxGroups 4
    expect(layout.level).toBe("week");
    expect(layout.marks.map((mark) => mark.count)).toEqual([1, 1, 2, 1]);
    expect(layout.marks.map((mark) => mark.at)).toEqual([
      at(2026, 12, 21),
      null,
      at(2026, 12, 22),
      at(2026, 12, 28),
    ]);
    expect(layout.marks[0]!.end).toBe(1);
    expect(layout.marks[2]!.start).toBe(2);
    expect(layout.marks[2]!.end).toBe(4);
  });
});
