// SPDX-License-Identifier: Apache-2.0
import { useState } from "react";
import { Button } from "../design/Button";
import { Notice } from "../design/Notice";
import { Sheet } from "../design/Sheet";
import type { Platform } from "../host/link";
import { useStore } from "../state/store";
import { LOCAL_NETWORK_EXPLANATION, LOCAL_NETWORK_REMEDY, localNetworkChoice } from "./localNetwork";

export function LocalNetworkOffer({ platform, visible }: { platform: Platform; visible: boolean }) {
  const choice = localNetworkChoice(platform);
  const state = useStore(choice, value => value);
  const requesting = state === "requesting";
  return <Sheet open={visible && (state === "offer" || requesting)} title="Connect over your local network?"
    closeLabel="Close local network explanation" onClose={() => { if (!requesting) choice.skip(); }}
    footer={<>
      <Button variant="primary" block pending={requesting} onClick={() => void choice.request()}>Allow local network access</Button>
      <Button variant="quiet" block disabled={requesting} onClick={() => choice.skip()}>Continue without access</Button>
    </>}>
    <p>{LOCAL_NETWORK_EXPLANATION}</p>
  </Sheet>;
}

export function LocalNetworkRecovery({ platform, onSettings }: { platform: Platform; onSettings?: (opening: boolean) => void }) {
  const [error, setError] = useState(false);
  const open = platform.openLocalNetworkSettings;
  return <Notice tone="warn" title="Local network access is off" action={open && <Button onClick={() => {
    setError(false);
    onSettings?.(true);
    void open().catch(() => { onSettings?.(false); setError(true); });
  }}>Open Android Settings</Button>}>
    {LOCAL_NETWORK_REMEDY}
    {error && <p role="alert">Couldn’t open Settings. Open Android Settings yourself and find Øphio in Apps.</p>}
  </Notice>;
}
