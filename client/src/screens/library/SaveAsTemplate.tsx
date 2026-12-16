// SPDX-License-Identifier: Apache-2.0
//
// "Save as a scheduled-task template" (docs/scheduled-tasks.md): keeps what
// a task asked as one of the person's own templates, so a schedule can ask
// it again. As "Repeat this…", it copies the instructions only when the
// person wrote them; otherwise they start empty. The new template shows in Library at once and its file opens
// when the computer has made it.
import { CalendarClock } from "lucide-react";
import { useState } from "react";
import { useApp, useHost } from "../../app/context";
import { PRODUCT_NAME } from "../../brand";
import { useScheduleTemplates } from "../../app/scheduleTemplates";
import { Button } from "../../design/Button";
import { TextField } from "../../design/Field";
import { ListRow } from "../../design/ListRow";
import { Sheet } from "../../design/Sheet";
import { toast } from "../../design/Toast";
import type { TaskId } from "../../protocol/types";

export function SaveAsTemplate({ taskId, title }: { taskId: TaskId; title?: string }) {
  const { ui, profile } = useApp();
  const templates = useScheduleTemplates();
  const [naming, setNaming] = useState(false);
  const [name, setName] = useState("");
  const [error, setError] = useState<string | null>(null);
  // Older computers don't say, and are treated as not the person's.
  const theirs = useHost((s) => s.tasks[taskId]?.instructions_from_person === true);
  if (!templates.supported || !templates.canRead || !templates.canWrite) return null;
  const open = () => { setName(title?.trim().slice(0, 120) ?? ""); setError(null); setNaming(true); };
  const save = async () => {
    const trimmed = name.trim();
    if (!trimmed) { setError("Give it a name."); return; }
    setNaming(false);
    try {
      const made = await templates.send({ action: "create", name: trimmed, from_task: taskId }, `Save ${trimmed} as a template`);
      if (made.file) ui.push({ screen: "file", rootId: made.file.root_id, path: made.file.path, edit: true });
      else toast(`Saved as a template on ${profile.name}. It’s in Library, under Templates.`);
    } catch (e) {
      toast(e instanceof Error ? e.message : "The computer couldn’t save the template.", { tone: "stop" });
    }
  };
  return <>
    <div className="group">
      <ListRow icon={CalendarClock} title="Save as a scheduled-task template"
        subtitle={theirs ? "Keep what this task asked, so a schedule can ask it again" : "Start one from this task’s settings, for a schedule to run"} disabled={!templates.online}
        onClick={open} chevron />
    </div>
    <Sheet open={naming} keepWhenHidden onClose={() => setNaming(false)} title="Save as a template" subtitle={`On ${profile.name}`}
      footer={<Button variant="primary" size="lg" block disabled={!templates.canChange} onClick={() => void save()}>Save and open it</Button>}>
      <TextField label="Name" value={name} onChange={(v) => { setName(v); setError(null); }} error={error ?? undefined} maxLength={120} />
      <p className="fine">{theirs ? "The template asks what you asked in this task."
        : `You didn’t write this task’s instructions (${PRODUCT_NAME} or an agent did), so the template starts without them and you write what each run should do.`}
        {" "}Its file opens next, so you can set when it runs, where and in which mode.</p>
    </Sheet>
  </>;
}
