// SPDX-License-Identifier: Apache-2.0
import { RecordVideo } from "../feedback/RecordVideo";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { Camera, RefreshCw, Send } from "lucide-react";
import { describeError, useApp, useHost, useLink, useUi } from "../../app/context";
import type { AgentChoice } from "../../app/ui";
import { Button } from "../../design/Button";
import { TextArea } from "../../design/Field";
import { Notice } from "../../design/Notice";
import { PictureViewerSheet } from "../../design/PictureViewer";
import { Sheet } from "../../design/Sheet";
import { clockTime } from "../../design/time";
import { CommandError, NotConnectedError, OutcomeUnknownError } from "../../host/session";
import { uuidv7 } from "../../protocol/ids";
import type { AnnotationBundle, ControlTarget } from "../../protocol/types";
import { imageSize, verifiedCapture } from "../annotate/sources";
import { useAccounts } from "../settings/useAccounts";
import { AgentSheet } from "../talk/AgentSheet";
import { agentLabel, resolveAgent } from "../talk/intent";
import { suggestGoal, targetBlocker } from "./computerReview";
import { canGuide, guideAnswer, guideBlocker, guideQuestion } from "./guideQuestion";
import { appendDictation, useDictation } from "./useDictation";
import "./screenGuide.css";

type Still = { src: string; bundle: AnnotationBundle };
type Request = { id: string; taskId?: string };

function googleBlocker(accounts: ReturnType<typeof useAccounts>) {
  if (!accounts.allowed || !accounts.supported || accounts.error)
    return "Can’t check the Antigravity sign-in. Choose another agent.";
  if (!accounts.fresh || !accounts.view) return "Checking the Antigravity sign-in…";
  const account = accounts.view.accounts.find(a => a.account_id === "antigravity");
  if (account?.state.state !== "active" || account.sign_in_method !== "google")
    return "For screen questions, Antigravity needs a Google sign-in rather than an API key. Choose another agent or check Accounts.";
  return null;
}

export function ScreenGuide({ target, close }: { target: ControlTarget; close(): void }) {
  const { session, profile, platform, ui } = useApp();
  const id = target.target_id;
  const projectId = useUi(s => s.projectId) ?? "";
  const project = useHost(s => s.projects[projectId]);
  const agents = useHost(s => s.harnesses);
  // Freeze the recipient, even if defaults or the model list change during review.
  const [agent, choose] = useState<AgentChoice | null>(() => resolveAgent(project, agents));
  useEffect(() => { if (!agent && project && agents.length) choose(resolveAgent(project, agents)); }, [agent, agents, project]);
  const [picking, setPicking] = useState(false);
  const [question, setQuestion] = useState("");
  const [still, setStill] = useState<Still | null>(null);
  const [seen, setSeen] = useState(false);
  const [zoom, setZoom] = useState(false);
  const [request, setRequest] = useState<Request | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const lock = useRef(false);
  const transfer = useRef<AbortController | null>(null);
  useLayoutEffect(() => () => transfer.current?.abort(), []);
  useEffect(() => () => { if (still) URL.revokeObjectURL(still.src); }, [still]);

  const online = useLink().state === "online";
  const ready = useHost(s => s.caughtUp && canGuide(s, id));
  const agentBlocker = useHost(s => guideBlocker(s, projectId, agent));
  // Ask support alone doesn't mean this sign-in can run with folder limits.
  const checkGoogle = !request && !agentBlocker && agent?.harness === "antigravity";
  const accounts = useAccounts(checkGoogle);
  const blocker = agentBlocker ?? (checkGoogle ? googleBlocker(accounts) : null);
  const canAct = useHost(s => s.grants?.computer_use && s.grants.control_input && !targetBlocker(s.capabilities, target, s.control[id], s.grants));
  const available = () => {
    const s = session.state.get();
    return document.visibilityState !== "hidden" && session.online && s.caughtUp && canGuide(s, id) &&
      s.targets.find(t => t.target_id === id)?.geometry.revision === target.geometry.revision &&
      ui.get().projectId === projectId && !blocker && !guideBlocker(s, projectId, agent);
  };
  const editable = !request && !busy && online && ready && !picking && !zoom;
  const dictation = useDictation({ label: "Dictate question", disabled: !editable || !!blocker,
    canRecord: available, onText: words => setQuestion(text => appendDictation(text, words)) });

  async function capture() {
    if (!editable || lock.current || dictation.active() || !available()) return;
    lock.current = true;
    setBusy(true); setError(null); setSeen(false); setStill(null);
    const controller = new AbortController();
    transfer.current = controller;
    try {
      const { blob, artifact, provenance } = await verifiedCapture({ session, profileId: profile.profileId, platform }, id, controller.signal);
      if (provenance.geometryChanged || provenance.captureGeometry.geometry.revision !== target.geometry.revision || artifact.media_type !== "image/png")
        throw new Error("The display changed. Take another picture.");
      const image = blob.slice(0, blob.size, artifact.media_type);
      const size = await imageSize(image);
      if (controller.signal.aborted || !available()) return;
      const bundle: AnnotationBundle = {
        bundle_id: uuidv7(Date.now()), revision: 1, marks: [], comments: [], steps: [], general_note: null, speech: null,
        sources: [{ key: "S1", artifact_id: artifact.artifact_id, sha256: artifact.sha256, media_type: artifact.media_type,
          ...size, origin: provenance.origin, captured_at: provenance.captureGeometry.captured_at, derived_from: null, derivation: null }],
      };
      setStill({ bundle, src: URL.createObjectURL(image) });
    } catch (e) { if (!controller.signal.aborted) setError(describeError(e, profile.name)); }
    finally { lock.current = false; setBusy(false); }
  }

  const taskId = request?.taskId;
  const task = useHost(s => taskId ? s.tasks[taskId] : undefined);
  const timeline = useHost(s => taskId ? s.timelines[taskId] : undefined);
  const answer = useMemo(() => still && timeline?.loaded ? guideAnswer(timeline.items, still.bundle) : null, [still, timeline]);
  const finished = task && ["completed", "failed", "interrupted", "archived", "reconciliation_required"].includes(task.state);
  useEffect(() => {
    if (!taskId || !online) return;
    const release = session.watchTimeline(taskId);
    void session.loadTimeline(taskId).catch(() => setError("Couldn’t load the answer. Open the task to check it."));
    return release;
  }, [taskId, online, session]);

  // An uncertain start offers a status lookup, not another send. The task
  // remains in Tasks if the person leaves the screen while waiting.
  async function ask() {
    if (!still || !agent || !seen || lock.current || dictation.active() || !question.trim() || taskId || !online || !ready) return;
    if (!request && (!editable || !available())) return;
    lock.current = true;
    setBusy(true); setError(null);
    const attempt = request ?? { id: uuidv7(Date.now()) };
    setRequest(attempt);
    let timer: ReturnType<typeof setTimeout> | undefined;
    let refused = false;
    try {
      const timeout = new Promise<never>((_, reject) => {
        timer = setTimeout(() => reject(new OutcomeUnknownError(attempt.id)), 10_000);
      });
      // Task creation is recorded at admission. A refusal to *look up* an
      // earlier request says nothing about whether that request succeeded.
      const { receipt, result } = await Promise.race([timeout, request
        ? session.query({ kind: "command_status", command_id: attempt.id })
        : session.command(guideQuestion(projectId, agent, question, still.bundle),
          { commandId: attempt.id, label: "Ask about this picture" }).then(receipt => ({ receipt, result: receipt.result }))]);
      if (receipt?.command_id !== attempt.id) throw new OutcomeUnknownError(attempt.id);
      if (receipt.status === "rejected" && receipt.error) {
        refused = receipt.error.code !== "outcome_unknown";
        throw new CommandError(receipt.error, null);
      }
      const created = receipt.result ?? result;
      if (receipt.error || receipt.status === "rejected" || created?.kind !== "task_created") throw new OutcomeUnknownError(attempt.id);
      setRequest({ ...attempt, taskId: created.task_id });
    } catch (e) {
      if (refused || (!request && (e instanceof NotConnectedError || (e instanceof CommandError && e.error.code !== "outcome_unknown")))) {
        setRequest(null); setError(describeError(e, profile.name));
      } else setError("The question may already be in Tasks. Check its status instead of sending again.");
    } finally { clearTimeout(timer); lock.current = false; setBusy(false); }
  }

  const label = agent ? agentLabel(agents, agent) : "Choose an agent";
  const alt = `${target.label} screenshot${answer?.marker ? " with the agent’s suggestion circled" : ""}`;
  return <Sheet open onClose={close} title="Show me" className="guide-sheet" footer={
    !request ? <Button block variant="primary" icon={still ? Send : Camera} pending={busy} disabled={!editable || !!blocker || dictation.busy || (!!still && (!seen || !question.trim()))}
      onClick={still ? ask : capture}>{still ? "Send picture and ask" : "Take a picture to review"}</Button> :
    !taskId ? <Button block pending={busy} disabled={!online || !ready} onClick={ask}>Check status</Button> :
    <div className="guide-actions">
      <Button onClick={() => { close(); ui.openTask(projectId, taskId); }}>Open task</Button>
      {answer && canAct && <Button variant="primary" disabled={!online || !ready} onClick={() => {
        suggestGoal(profile.profileId, projectId, question.trim(), id);
        close(); ui.push({ screen: "computer_use_review", projectId });
      }}>Review computer use</Button>}
    </div>
  }>
    <div className={`screen-guide${still ? " screen-guide--review" : ""}`}>
      {answer && <div className="guide-answer" role="status">{answer.text}</div>}
      <div className="guide-still">
      {!still ? <p>Ask where to click without giving an agent control. Taking a picture saves a copy of {target.label} on {profile.name}. Check it for private details before sending.</p> : <>
        <button type="button" className="picture-preview guide-preview" aria-label={`Zoom in on ${alt}`} onClick={() => setZoom(true)}>
          <img key={still.src} alt={alt} src={still.src} onLoad={() => setSeen(true)} onError={() => { setSeen(false); setError("Couldn’t show this picture. Take another one."); }} />
          {answer?.marker && <span className="picture-ring" aria-hidden style={{ left: `${answer.marker.x * 100}%`, top: `${answer.marker.y * 100}%` }} />}
        </button>
        <div className="guide-actions">
          <span className="fine">Still picture · {clockTime(still.bundle.sources[0]!.captured_at)}</span>
          {!request && <Button size="sm" variant="quiet" icon={RefreshCw} disabled={!editable || dictation.busy || !!blocker} onClick={capture}>Retake</Button>}
        </div>
        {zoom && <PictureViewerSheet open src={still.src} alt={alt} marker={answer?.marker} onClose={() => setZoom(false)}
          action={!dictation.busy && <RecordVideo variant="icon" taskId={taskId} projectId={projectId} />} />}
      </>}
      </div>
      <div className="guide-details">
      {!online || !ready ? <Notice>Reconnect to check this screen and your question.</Notice> : null}
      {error && <Notice tone="warn">{error}</Notice>}
      {!request ? <>
        <div className="guide-field">
          <TextArea label="Question" rows={2} placeholder="Where do I change the sound?" readOnly={busy || dictation.busy}
            value={appendDictation(question, dictation.preview)} onChange={setQuestion} />
          {dictation.button}
        </div>
        {dictation.status}
        <Button disabled={busy || dictation.busy || !project || !agent} onClick={() => setPicking(true)}>{label}</Button>
        {project && <p className="fine">Ask sends this picture and your question, not the live view. The agent can read {project.home ? "your home folder" : project.name}, but can’t edit it or control your screen.</p>}
        {blocker && <Notice tone="warn">{blocker}</Notice>}
        {picking && project && agent && <AgentSheet open title="Who sees this picture?" project={project} mode="ask" launchFlags={false} value={agent} onChange={choose} onClose={() => setPicking(false)} />}
      </> : <>
        <p className="fine">{label} · {question}</p>
        {!answer && <div role="status">{finished ? "No confirmed answer for this picture. Check the task for details." : task?.state === "awaiting_decision" ? "Open the task to see what the agent needs." : taskId ? "Waiting for the answer… You can also find it in Tasks." : busy ? "Checking your question…" : ""}</div>}
        {answer?.marker && <p className="fine">The circle is a suggestion. Tap the picture to zoom, not to click.</p>}
        {answer && canAct && <p className="fine">You’ll review the goal, agent and display before anything starts.</p>}
      </>}
      </div>
    </div>
  </Sheet>;
}
