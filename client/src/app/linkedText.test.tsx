// SPDX-License-Identifier: Apache-2.0
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

const open = vi.hoisted(() => vi.fn(async () => {}));
vi.mock("./Markdown", () => ({ useOpenExternalLink: () => open }));
import { LinkedText } from "./LinkedText";

beforeEach(() => open.mockClear());
afterEach(cleanup);
const links = () => screen.queryAllByRole("link").map((a) => a.textContent);

it.each([
  ["Open https://studio.example.net:9452/. Then reply “done”.", ["https://studio.example.net:9452/"]],
  ["Use the page (https://example.com/keys), then say so.", ["https://example.com/keys"]],
  ["See https://en.wikipedia.org/wiki/Key_(lock) first", ["https://en.wikipedia.org/wiki/Key_(lock)"]],
  ["Compare https://a.example/x?y=1&z=2 and http://b.example/#top!", ["https://a.example/x?y=1&z=2", "http://b.example/#top"]],
  ["Which port should it use, 80 or 443?", []],
  ["Run file:///etc/hosts or javascript:alert(1)", []],
  ["The https:// prefix is missing", []],
])("keeps the words of %j and links only its addresses", (text, expected) => {
  const { container } = render(<p><LinkedText text={text} /></p>);
  expect(container.textContent).toBe(text);
  expect(links()).toEqual(expected);
});

it("opens an address outside the app", () => {
  render(<LinkedText text="Save both keys at https://studio.example.net:9452/." />);
  expect(fireEvent.click(screen.getByRole("link"))).toBe(false);
  expect(open).toHaveBeenCalledExactlyOnceWith("https://studio.example.net:9452/");
});
