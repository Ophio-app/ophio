// SPDX-License-Identifier: Apache-2.0
//
// The gallery of scheduled-task templates (docs/scheduled-tasks.md): one
// card per template, on the empty Scheduled screen and behind its +. "Set
// up" opens the schedule editor already filled in, so the only decision left
// is to confirm it. The gallery says once that the templates use AI.
import { Cpu, FolderGit2 } from "lucide-react";
import { useHost } from "../../app/context";
import { galleryTemplates, setupBlocker, templateWhere, USES_AI, type ShownTemplate, type ShownTemplates } from "../../app/scheduleTemplates";
import { Button } from "../../design/Button";
import type { TaskMode } from "../../protocol/types";
import "./templateGallery.css";

export const MODE_WORDS: Record<TaskMode, string> = {
  ask: "Ask mode: changes nothing",
  plan: "Plan mode: changes nothing",
  work: "Work mode: can change files",
};

const CARD_MODE_WORDS: Record<TaskMode, string> = {
  ask: "Changes nothing",
  plan: "Changes nothing",
  work: "Changes files",
};

export function useSetupAbility() {
  const manage = useHost((s) => s.grants?.admin === true);
  const features = useHost((s) => s.capabilities?.features ?? []);
  return { manage, features };
}

function TemplateCard({ template: t, onSetUp, canSetUp }: {
  template: ShownTemplate; onSetUp: (t: ShownTemplate) => void; canSetUp: boolean;
}) {
  const ability = useSetupAbility();
  const blocker = setupBlocker(t, ability);
  const Where = t.scope === "computer" ? Cpu : FolderGit2;
  const headingId = `template-${t.source}-${t.template_id}`;
  return <article className={`template-card${t.saving ? " is-saving" : ""}`} aria-labelledby={headingId}>
    <div className="template-card__head">
      <h3 id={headingId}>{t.name}</h3>
      {t.source === "own" && <span className="pill pill--accent">{t.saving ? "Making your copy…" : "Your version"}</span>}
    </div>
    {t.line && <p className="template-card__line">{t.line}</p>}
    <div className="template-card__footer">
      <p className="template-card__meta">
        <span className="template-card__where"><Where aria-hidden size={14} />{templateWhere(t)}</span>
        <span className="template-card__when">{t.when ?? "Timing not readable"}</span>
        <span>{t.pull_request ? "Saves a branch here" : CARD_MODE_WORDS[t.mode]}</span>
        {!t.uses_ai && <span>Doesn’t use AI.</span>}
      </p>
      {(!blocker || t.saving) && <Button variant="primary" size="sm" disabled={!canSetUp || !!blocker} pending={t.saving}
        aria-label={`Set up ${t.name}`} onClick={() => onSetUp(t)}>Set up</Button>}
    </div>
    {blocker && !t.saving && <p className="template-card__blocker" role="note">{blocker}</p>}
  </article>;
}

/** Every template as a card, the person's own versions in place of Ophio's. */
export function TemplateGallery({ view, onSetUp, canSetUp, title = "Start from a template" }: {
  view: ShownTemplates; onSetUp: (t: ShownTemplate) => void; canSetUp: boolean; title?: string;
}) {
  const cards = galleryTemplates(view);
  if (!cards.length) return null;
  return <section className="template-gallery" aria-label={title}>
    <h2 className="section__title">{title}</h2>
    {cards.every((t) => t.uses_ai) && <p className="template-gallery__ai work-muted">{USES_AI}</p>}
    <div className="template-gallery__cards">
      {cards.map((t) => <TemplateCard key={`${t.source}/${t.template_id}`} template={t} onSetUp={onSetUp} canSetUp={canSetUp} />)}
    </div>
  </section>;
}
