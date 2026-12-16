// SPDX-License-Identifier: Apache-2.0
import type { LinkState, LocalNetworkPromptResult, LocalNetworkPromptState, Platform } from "../host/link";
import { Store } from "../state/store";

const SKIPPED = "local-network.skipped";
export const LOCAL_NETWORK_EXPLANATION = "Android asks for local network access so Øphio can reach computers on the same Wi-Fi or home network. You can continue without access and use Tailscale if your computer is set up for it.";
export const LOCAL_NETWORK_REMEDY = "In Android Settings, open Permissions and allow Local network or Nearby devices, then return to Øphio. If your computer is set up for Tailscale, you can also connect through Tailscale without this permission.";

export function localNetworkBlocked(link: LinkState): boolean {
  return link.state === "failed" && link.reason === "local_network_permission";
}

function reasonIs(error: unknown, reason: string): boolean {
  const detail = error && typeof error === "object" && "detail" in error ? error.detail : null;
  return !!detail && typeof detail === "object" && "reason" in detail && detail.reason === reason;
}

export function localNetworkPairError(error: unknown): boolean {
  return reasonIs(error, "local_network_permission");
}

export function localNetworkAlternateError(error: unknown): boolean {
  return reasonIs(error, "local_network_alternate_unreachable");
}

export async function localNetworkPromptState(platform: Platform): Promise<LocalNetworkPromptState | undefined> {
  try { return await platform.localNetworkPromptState?.(); }
  catch { return undefined; }
}

export async function localNetworkNeeded(platform: Platform, addresses: string[]): Promise<boolean | undefined> {
  try { return await platform.localNetworkNeeded?.(addresses); }
  catch { return undefined; } // Native still enforces what the device permits.
}

type Choice = "ready" | "offer" | "requesting" | "allowed" | "skipped";

/** Android's permission is app-wide. One explanation covers every paired
 * computer, and a refusal (including Continue) is respected on later launches. */
class LocalNetworkChoice extends Store<Choice> {
  #request: Promise<LocalNetworkPromptResult> | null = null;
  constructor(private readonly platform: Platform) {
    let skipped = false;
    try { skipped = localStorage.getItem(SKIPPED) === "yes"; } catch { /* In-memory choice still works. */ }
    super(skipped ? "skipped" : "ready");
  }

  offer(): void {
    if (this.get() === "ready") this.set("offer");
  }

  skip(): void {
    try { localStorage.setItem(SKIPPED, "yes"); } catch { /* In-memory choice still works. */ }
    this.set("skipped");
  }

  request(): Promise<LocalNetworkPromptResult> {
    if (this.#request) return this.#request;
    const previous = this.get();
    // Run the platform call after storing the promise, even if it throws before
    // returning one. Only an actual refusal can turn this into a saved skip.
    this.#request = Promise.resolve().then(async () => {
      let result: LocalNetworkPromptResult = "not_shown";
      try { result = await this.platform.requestLocalNetwork?.() ?? "not_shown"; }
      catch { /* An unavailable prompt is not the person's choice. */ }
      if (result === "granted") {
        try { localStorage.removeItem(SKIPPED); } catch { /* The current grant still applies. */ }
        this.set("allowed");
      } else if (result === "denied") this.skip();
      else this.set(previous === "allowed" ? "ready" : previous);
      return result;
    }).finally(() => { this.#request = null; });
    this.set("requesting");
    return this.#request;
  }
}

const choices = new WeakMap<Platform, LocalNetworkChoice>();
export function localNetworkChoice(platform: Platform): LocalNetworkChoice {
  let choice = choices.get(platform);
  if (!choice) choices.set(platform, choice = new LocalNetworkChoice(platform));
  return choice;
}
