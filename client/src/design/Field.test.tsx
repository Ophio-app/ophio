// SPDX-License-Identifier: Apache-2.0
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { useState } from "react";
import { afterEach, expect, it } from "vitest";
import { TextArea, TextField } from "./Field";
afterEach(cleanup);

// A phone screen reader stops on a label's own text as well as on the field it
// names; a label nobody can see is then a stop with nothing on screen.
it("names a field whose label is hidden without leaving a separate, invisible label", () => {
  render(
    <>
      <TextArea label="What should it do next?" hideLabel value="" onChange={() => {}} />
      <TextField label="Search" hideLabel value="" onChange={() => {}} />
    </>,
  );
  expect(screen.getByRole("textbox", { name: "What should it do next?" }).tagName).toBe("TEXTAREA");
  expect(screen.getByRole("textbox", { name: "Search" }).tagName).toBe("INPUT");
  expect(document.querySelector("label")).toBeNull();
});

it("keeps a shown label as a label", () => {
  render(<TextField label="Name" value="" onChange={() => {}} />);
  expect(screen.getByText("Name").tagName).toBe("LABEL");
  expect(screen.getByRole("textbox", { name: "Name" })).toBeTruthy();
});

// A change of markup restyles much of the screen, on every letter.
it("leaves the page's markup alone while typing, and shows a value set for it", async () => {
  function Typing() {
    const [text, setText] = useState("a");
    return <><TextArea label="Message" value={text} onChange={setText} /><button onClick={() => setText("")}>Clear</button></>;
  }
  render(<Typing />);
  const field = screen.getByRole<HTMLTextAreaElement>("textbox");
  expect([field.value, field.textContent]).toEqual(["a", ""]);
  const changes: MutationRecord[] = [];
  const seen = new MutationObserver((list) => changes.push(...list));
  seen.observe(field, { childList: true, characterData: true, subtree: true });
  fireEvent.change(field, { target: { value: "ab" } });
  fireEvent.change(field, { target: { value: "abc" } });
  await Promise.resolve();
  expect(field.value).toBe("abc");
  expect(changes).toHaveLength(0);
  fireEvent.click(screen.getByRole("button"));
  expect(field.value).toBe("");
  seen.disconnect();
});
