// SPDX-License-Identifier: Apache-2.0
import { useEffect, useRef, type ReactNode } from "react";
import { useApp, useHost, useLink } from "../app/context";
import { later, useHeardInBackground } from "../app/lastHeard";
import type { Route } from "../app/ui";
import { Button } from "../design/Button";
import { Age } from "../design/Age";
import { Notice } from "../design/Notice";
import { localNetworkBlocked } from "../platform/localNetwork";
import { LocalNetworkRecovery } from "../platform/LocalNetworkAccess";
import { useConnectionWarning } from "./connectionWarning";
import { Screen } from "./Screen";
import "./offline.css";

/** How long a first try has before this says the computer can't be reached. */
const FIRST_TRY_MS = 4000;

export function lastReached(profileId: string): number | null {
  try { const value = Number(localStorage.getItem(`last-reached.${profileId}`)); return Number.isFinite(value) && value > 0 ? value : null; } catch { return null; }
}
export function ColdStartOffline({ route, children }: { route: Route; children: ReactNode }) {
  const { profile, session, ui, platform } = useApp();
  const link = useLink(), host = useHost((s) => s.host);
  const shown = !host && ["talk", "work", "control", "todo"].includes(route.screen) && link.state !== "online";
  const heard = useHeardInBackground(shown)?.[profile.profileId];
  const attempts = useRef(0);
  if (link.state === "connecting") attempts.current = link.attempt;
  const trouble = useConnectionWarning(link, shown, FIRST_TRY_MS);
  // Read from the store rather than rendered: it moves with every streamed
  // word, and every mounted screen has this wrapper recording the same value.
  useEffect(() => {
    const remember = () => {
      const heard = session.state.get().lastHeardAt;
      const key = `last-reached.${profile.profileId}`;
      if (heard) try { if (localStorage.getItem(key) !== String(heard)) localStorage.setItem(key, String(heard)); } catch { /* Still show current observations. */ }
    };
    remember();
    return session.state.subscribe(remember);
  }, [session, profile.profileId]);
  if (!shown) return children;
  if (!trouble) return <Screen title="Connection"><div className="offline-card"><p role="status">Connecting to {profile.name}…</p></div></Screen>;
  const last = later(lastReached(profile.profileId), heard);
  const incompatible = link.state === "failed" && link.reason === "incompatible_version";
  const networkBlocked = localNetworkBlocked(link);
  return <Screen title="Connection" footer={<div className="offline-foot">{incompatible
    ? <Button variant="primary" block onClick={() => ui.push({ screen: "settings", section: "settings-versions" })}>Check updates</Button>
    : <Button variant="primary" block onClick={() => session.reconnect("person")}>Retry connection</Button>}
  </div>}><div className="offline-card">
    <h1>{incompatible ? "An update is needed" : `Can’t reach ${profile.name}`}</h1>
    {networkBlocked ? <LocalNetworkRecovery platform={platform} /> : incompatible
      ? <p>This app and Øphio on {profile.name} use different versions that cannot connect. Check which one needs updating.</p>
      : <p>{attempts.current ? `Still trying, attempt ${attempts.current}.` : "Connecting…"}</p>}
    {!incompatible && !networkBlocked && <p>Check that {profile.name} is switched on and not asleep, that Øphio is running on it, and that this phone is online. It keeps trying by itself.</p>}
    <p className="muted">{last ? <>Last reached <Age at={last} suffix=" ago" /></> : "This device hasn’t recorded a successful connection yet."}</p>
    {link.state === "offline" && <Notice tone="warn">{link.reason}</Notice>}
    {link.state === "failed" && !networkBlocked && <Notice tone="warn">{link.detail}</Notice>}
    <p>Drafts, Inbox items and downloaded files stay on your device. Reading task content needs a copy already cached on this device.</p>
    <div className="offline-card__actions"><Button onClick={() => ui.push({ screen: "inbox" }, "work")}>Open Inbox</Button><Button onClick={() => ui.push({ screen: "settings", section: incompatible ? "settings-versions" : undefined })}>Settings</Button></div>
    <p className="mono offline-card__address">{profile.addresses.join(", ")}</p>
    <details><summary>How this phone recognizes {profile.name}</summary><dl><dt>Computer</dt><dd className="mono">{profile.hostId}</dd><dt>Address</dt><dd className="mono">{profile.addresses.join(", ")}</dd><dt>Certificate</dt><dd className="mono">{profile.certSha256.toUpperCase().match(/.{1,4}/g)?.join(" ")}</dd></dl></details>
  </div></Screen>;
}
