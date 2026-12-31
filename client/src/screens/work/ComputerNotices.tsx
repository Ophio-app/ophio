// SPDX-License-Identifier: Apache-2.0
import { ExternalLink } from "lucide-react";
import { shallowEqual, useApp, useCommand, useHost, useLink } from "../../app/context";
import { putAway } from "../../app/putAway";
import { Button } from "../../design/Button";
import { Notice } from "../../design/Notice";
import { toast } from "../../design/Toast";
import type { AttentionItem } from "../../protocol/types";
import { SignInNeedsYou } from "../settings/SignInAgain";
import { needsYou } from "./needsYou";
import { SeenRow } from "./shared";

/** These notices belong to the computer, not one task or project. */
export function ComputerNotices({ where = false }: { where?: boolean }) {
  return <><SignInNeedsYou /><BillingNotices where={where} /></>;
}

export function BillingNotices({ where = false }: { where?: boolean }) {
  const { profile } = useApp();
  const items = useHost(s => needsYou(s).billing, shallowEqual);
  return items.map(item => <SeenRow key={item.attention_id} ids={[item.attention_id]}>
    <BillingNotice item={item} computer={where ? profile.name : undefined} />
  </SeenRow>);
}

/** Only an explicit tap opens GitHub. Neither the title nor the body supplies a link. */
export function BillingNotice({ item, computer, onDismiss }: { item: AttentionItem; computer?: string; onDismiss?: () => void }) {
  const { platform, session } = useApp();
  const send = useCommand();
  const online = useLink().state === "online";
  const allowed = useHost(s => s.grants?.tasks === true);
  const open = () => void platform.openExternal("https://github.com/settings/billing")
    .catch(() => toast("GitHub billing couldn’t open. Try again.", { tone: "stop" }));
  const dismiss = () => {
    void putAway(session, item.attention_id, () => send({ command: "acknowledge_attention", attention_id: item.attention_id }, { label: "Dismiss GitHub billing notice" }));
    onDismiss?.();
  };
  return <Notice tone="warn" report={false} title={computer ? `${item.title} · ${computer}` : item.title} action={<>
    <Button size="sm" variant="primary" icon={ExternalLink} onClick={open}>Open GitHub billing</Button>
    <Button size="sm" variant="quiet" disabled={!online || !allowed} onClick={dismiss}>Dismiss</Button>
  </>}>{item.body}</Notice>;
}
