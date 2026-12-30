import { describe, expect, it } from "vitest";
import { mergeCards } from "../src/lib/useRenderedCards";
import { makeCard } from "./helpers";

const cards = (ids: string) => ids.split("").map((id) => makeCard({ id }));
const show = (list: ReturnType<typeof mergeCards>) =>
  list.map((r) => (r.exiting ? `(${r.card.id})` : r.card.id)).join("");

describe("mergeCards", () => {
  it("keeps a leaving card at its place", () => {
    expect(show(mergeCards(mergeCards([], cards("abc")), cards("ac")))).toBe("a(b)c");
    expect(show(mergeCards(mergeCards([], cards("abc")), cards("ab")))).toBe("ab(c)");
  });

  it("puts a new card on top while others leave", () => {
    expect(show(mergeCards(mergeCards([], cards("ab")), cards("nb")))).toBe("n(a)b");
    expect(show(mergeCards(mergeCards([], cards("ab")), cards("n")))).toBe("n(a)(b)");
  });

  it("brings a leaving card back when it is visible again", () => {
    const leaving = mergeCards(mergeCards([], cards("ab")), cards("b"));
    expect(show(mergeCards(leaving, cards("ab")))).toBe("ab");
  });
});
