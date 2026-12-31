// SPDX-License-Identifier: Apache-2.0
//
// Library's Templates (docs/scheduled-tasks.md): the scheduled-task
// templates that come with Ophio, which can't be changed and update with it,
// and the person's own, which are files in their templates folder. Customize
// makes the person's own copy to edit; New template starts one from an
// example. A change shows at once and is put back if the computer refuses.
import { CalendarClock, FilePen, Plus } from "lucide-react";
import { useState } from "react";
import { useApp } from "../../app/context";
import { PRODUCT_NAME } from "../../brand";
import { factsWords, setupBlocker, templateWhere, TEMPLATES_UPDATE, USES_AI, useScheduleTemplates, type ShownTemplate } from "../../app/scheduleTemplates";
import { Button } from "../../design/Button";
import { TextField } from "../../design/Field";
import { ListRow, Section } from "../../design/ListRow";
import { Notice } from "../../design/Notice";
import { Sheet } from "../../design/Sheet";
import { StatusMark } from "../../design/StatusMark";
import { toast } from "../../design/Toast";
import type { CommandResult, TemplateAction } from "../../protocol/types";
import { MODE_WORDS, useSetupAbility } from "../work/TemplateGallery";
import "../work/templateGallery.css";

type Made = Extract<CommandResult, { kind: "template_file_made" }>;
type Templates = ReturnType<typeof useScheduleTemplates>;

/** Opens what the computer made in Library's editor, or says where it is. */
function useOpenMade() {
  const { ui, profile } = useApp();
  return (made: Made) => {
    if (made.file) ui.push({ screen: "file", rootId: made.file.root_id, path: made.file.path, edit: true });
    else toast(`Made at ${made.host_path} on ${profile.name}. Library can’t reach that folder, so edit it there.`);
  };
}

function rowSubtitle(t: ShownTemplate) {
  return <>
    {t.line && <span className="launch-row__desc">{t.line}</span>}
    <span className="launch-row__from">{[t.when, templateWhere(t)].filter(Boolean).join(" · ")}</span>
  </>;
}

function rowMeta(t: ShownTemplate) {
  if (t.saving) return <StatusMark kind="working" label="Making…" />;
  if (t.problem) return <StatusMark kind="warning" label="Has a mistake" />;
  if (t.newer_version) return <span className="pill pill--accent">New version</span>;
  if (t.customized) return <span className="pill">You have a copy</span>;
  return undefined;
}

export function LibraryTemplates() {
  const templates = useScheduleTemplates();
  const { profile } = useApp();
  const [open, setOpen] = useState<{ id: string; source: ShownTemplate["source"] } | null>(null);
  const [naming, setNaming] = useState(false);
  const { view, error, reload, supported, online, canRead, canChange } = templates;
  if (!supported) return <Notice report={false}>{TEMPLATES_UPDATE}</Notice>;
  if (!canRead) return <Notice tone="warn" report={false}>This phone needs Tasks permission to see scheduled-task templates.</Notice>;
  const built = view?.templates.filter((t) => t.source === "built_in") ?? [];
  const own = view?.templates.filter((t) => t.source === "own") ?? [];
  const shown = view?.templates.find((t) => t.template_id === open?.id && t.source === open.source);
  return <div className="templates-part">
    {error && <Notice tone="warn" report={false} action={<Button size="sm" onClick={reload}>Try again</Button>}>{error}</Notice>}
    {!view && !error && <p className="fine" role="status">{online ? "Reading templates…" : "Templates show when this computer is back online."}</p>}
    {view && <>
      <p className="fine">Ready-made scheduled tasks. Set one up from Scheduled, or make your own version here.</p>
      <Section title={`Comes with ${PRODUCT_NAME}`}>
        <div className="group">
          {built.map((t) => <ListRow key={t.template_id} icon={CalendarClock} title={t.name} subtitle={rowSubtitle(t)} meta={rowMeta(t)}
            ariaLabel={t.name} chevron onClick={() => setOpen({ id: t.template_id, source: t.source })} />)}
        </div>
      </Section>
      <Section title="Yours">
        <div className="group">
          {own.map((t) => <ListRow key={t.template_id} icon={FilePen} title={t.name} subtitle={rowSubtitle(t)} meta={rowMeta(t)}
            ariaLabel={t.name} chevron disabled={t.saving} onClick={() => setOpen({ id: t.template_id, source: t.source })} />)}
          {canChange && <ListRow icon={Plus} title="New template" subtitle="Name it, then write what each run should do" onClick={() => setNaming(true)} />}
        </div>
        {!own.length && !canChange && <p className="fine">You haven’t made any templates of your own yet.</p>}
        {online && !templates.canWrite && <p className="fine">This phone needs permission to change Library to make or customize templates.</p>}
        {view.folder && <p className="fine">Your templates are Markdown files in <bdi>{view.folder}</bdi> on {profile.name}.</p>}
      </Section>
    </>}
    <TemplateSheet template={shown} onClose={() => setOpen(null)} templates={templates}
      openOwn={(id) => setOpen({ id, source: "own" })} />
    <NewTemplateSheet open={naming} onClose={() => setNaming(false)} templates={templates} />
  </div>;
}

function TemplateSheet({ template: t, onClose, templates, openOwn }: {
  template: ShownTemplate | undefined; onClose: () => void; templates: Templates; openOwn: (id: string) => void;
}) {
  const { ui } = useApp();
  const openMade = useOpenMade();
  const ability = useSetupAbility();
  const { canChange, send, busy, view } = templates;
  const [shown, setShown] = useState(t);
  // Keep the last one on screen while the sheet closes.
  if (t && t !== shown) setShown(t);
  const s = t ?? shown;
  if (!s) return null;
  const own = s.source === "own" ? s : view?.templates.find((x) => x.source === "own" && x.template_id === s.template_id);
  const blocker = setupBlocker(own ?? s, ability);
  const pending = busy(s.template_id);
  const act = async (action: TemplateAction, label: string, then?: (made: Made) => void) => {
    try {
      const made = await send(action, label);
      then?.(made);
    } catch (e) {
      toast(e instanceof Error ? e.message : "The computer couldn’t change the template.", { tone: "stop" });
    }
  };
  const setUp = () => { onClose(); ui.push({ screen: "schedule_editor", templateId: s.template_id }); };
  const edit = () => {
    if (own?.file) { onClose(); ui.push({ screen: "file", rootId: own.file.root_id, path: own.file.path, edit: true }); }
  };
  const subtitle = s.source === "built_in" ? `Comes with ${PRODUCT_NAME}, and updates with it`
    : view?.templates.some((x) => x.source === "built_in" && x.template_id === s.template_id) ? `Your version of one of ${PRODUCT_NAME}’s templates` : "Yours";
  return <Sheet open={!!t} onClose={onClose} title={s.name} subtitle={subtitle} size="tall"
    footer={<Button variant="primary" size="lg" block disabled={!!blocker} onClick={setUp}>Set up a schedule</Button>}>
    <div className="template-sheet">
      {s.line && <p>{s.line}</p>}
      <p className="template-card__meta">
        <span>{templateWhere(s)}</span><span>{s.when ?? "Timing not readable"}</span><span>{MODE_WORDS[s.mode]}</span>
      </p>
      <p className="work-muted">{s.uses_ai ? USES_AI : "Doesn’t use AI."}</p>
      {s.facts && <p className="work-muted">{factsWords(s.facts)}</p>}
      {blocker && !s.saving && <Notice tone="warn" report={false}>{blocker}</Notice>}
      {s.source === "own" && s.newer_version !== undefined && <Notice tone="info" report={false}
        action={canChange && <div className="template-sheet__actions">
          <Button size="sm" disabled={pending} onClick={() => void act({ action: "choose_version", template_id: s.template_id, keep_mine: true }, "Keep my template")}>Keep mine</Button>
          <Button size="sm" variant="primary" disabled={pending} onClick={() => void act({ action: "choose_version", template_id: s.template_id, keep_mine: false }, `Use ${PRODUCT_NAME}’s new template`)}>Use the new version</Button>
        </div>}>
        {PRODUCT_NAME} has a newer version of this template (version {s.newer_version}; yours is {s.version}). Using it moves yours to Recently deleted.
      </Notice>}
      <h3 className="section__title">What each run is asked</h3>
      <div className="template-sheet__prompt" tabIndex={0} aria-label="What each run is asked">{s.prompt || "Being made on the computer…"}</div>
      <div className="template-sheet__actions">
        {s.source === "built_in" && !s.customized && canChange && <Button icon={FilePen} pending={pending} disabled={pending}
          onClick={() => void act({ action: "customize", template_id: s.template_id }, `Customize ${s.name}`, (made) => { onClose(); openMade(made); })}>Customize</Button>}
        {s.source === "built_in" && s.customized && own && <Button icon={FilePen} disabled={own.saving} onClick={() => openOwn(own.template_id)}>Open your version</Button>}
        {s.source === "own" && own?.file && <Button icon={FilePen} onClick={edit}>Edit file</Button>}
      </div>
      {s.source === "built_in" && !s.customized && <p className="fine">Customize makes your own copy to change. This one stays as it is, and Set up uses yours.</p>}
      {s.source === "own" && !own?.file && !s.saving && <p className="fine">Edit this file on the computer: Library can’t reach the templates folder from this phone.</p>}
    </div>
  </Sheet>;
}

function NewTemplateSheet({ open, onClose, templates }: { open: boolean; onClose: () => void; templates: Templates }) {
  const { profile } = useApp();
  const openMade = useOpenMade();
  const [name, setName] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [pending, setPending] = useState(false);
  const close = () => { setName(""); setError(null); onClose(); };
  const make = async () => {
    const trimmed = name.trim();
    if (!trimmed) { setError("Give it a name."); return; }
    setPending(true);
    // Shown in Yours at once; the sheet closes and the file opens when made.
    close();
    try {
      openMade(await templates.send({ action: "create", name: trimmed }, `Make ${trimmed}`));
    } catch (e) {
      toast(e instanceof Error ? e.message : "The computer couldn’t make the template.", { tone: "stop" });
    } finally {
      setPending(false);
    }
  };
  return <Sheet open={open} keepWhenHidden onClose={close} title="New template" subtitle={`On ${profile.name}`}
    footer={<Button variant="primary" size="lg" block pending={pending} disabled={!templates.canChange} onClick={() => void make()}>Make and write it</Button>}>
    <TextField label="Name" value={name} onChange={(v) => { setName(v); setError(null); }} placeholder="e.g. Weekly test run" error={error ?? undefined} maxLength={120} />
    <p className="fine">Its file opens next, with an example to change: when it runs, where, its mode, and what each run should do.</p>
  </Sheet>;
}
