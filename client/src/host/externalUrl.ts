// SPDX-License-Identifier: Apache-2.0

/** Explicit addresses the phone may hand to a browser, mail or phone app. */
export function isExternalUrl(url: string): boolean {
  try {
    const { protocol, username, password } = new URL(url);
    return ["http:", "https:", "mailto:", "tel:"].includes(protocol) && !username && !password;
  } catch {
    return false;
  }
}
