// SPDX-License-Identifier: Apache-2.0
import { controlCopy } from "../copy";

const roles = ["button", "link", "checkbox", "switch", "radio", "tab", "option", "menuitem", "menuitemcheckbox", "menuitemradio", "treeitem"];
let controls: string | undefined;

export function targetOf(event: Event): Element | null {
  // No selector construction at module load: standard builds must be able
  // to discard this module in full, including its initialization.
  controls ??= ["button", "a[href]", "summary", "select", "input[type=checkbox]", "input[type=radio]", "input[type=button]", "input[type=submit]",
    ...roles.map(role => `[role=${role}]`)].join(",");
  return event.target instanceof Element ? event.target.closest(controls) : null;
}

function roleOf(el: Element): string {
  const role = el.getAttribute("role");
  if (role && roles.includes(role)) return role;
  if (el.matches("a")) return "link";
  if (el.matches("select")) return "combobox";
  if (el.matches("input[type=checkbox]")) return "checkbox";
  if (el.matches("input[type=radio]")) return "radio";
  return "button";
}

// New screens start anonymous. Even on these screens an unlock prompt,
// a secret answer or another pane can be covering the current destination.
const namedScreens = [
  "/talk", "/work", "/todo", "/library", "/review", "/receipt", "/checklist", "/inbox", "/next_up", "/needs_you", "/attention",
  "/folder", "/transfers", "/updates", "/agents", "/schedules", "/schedule_detail", "/schedule_digest", "/schedule_editor", "/findings", "/findings_new", "/github", "/github_list", "/github_new",
];
const privateArea = ".control-screen, .control-unlock, .terminal-screen, .welcome, .settings-screen, .agent-login-secret, .approval, .picture-viewer, .picture-preview, .pane:not(.pane-active), [contenteditable]";
const secret = "input[type=password], [autocomplete=one-time-code], [autocomplete=current-password], [autocomplete=new-password]";

// These work by repetition, open native UI or act outside the page.
const repeatable = [
  "One more", "One fewer", "Increase", "Decrease", "+", "−", "-", "Undo", "Redo", "Zoom in", "Zoom out", "Move up", "Move down",
  "Previous", "Next", "Previous file", "Next file", "Previous picture", "Next picture", "Copy", "Paste", "Share", "Hold to talk",
];
function fixedName(el: Element, route: string): string {
  if (!namedScreens.includes(route) || el.closest(privateArea) || el.hasAttribute("aria-labelledby")
    || el.closest("form, dialog, [role=dialog]")?.querySelector(secret)) return "";
  return controlCopy(el);
}

export function describe(el: Element, route: string) {
  const role = roleOf(el), control = fixedName(el, route);
  const disabled = el.matches(":disabled") || !!el.closest("[aria-disabled=true]");
  const check = !repeatable.includes(control) && role !== "link" && !el.matches("input, select, summary, [aria-current=page], [aria-current=true], [aria-selected=true], [aria-checked=true]")
    && !el.closest(".picture-viewer, .live-keyboard, .control-keys, .terminal-keys, .auto-start-setting__stepper, .github-stepper, [aria-busy=true]")
    && !["/terminal", "/desktop", "/computer_use", "/voice", "/annotate", "/file"].includes(route);
  return { role, control, disabled, check };
}
