// SPDX-License-Identifier: Apache-2.0
import { Star } from "lucide-react";
import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { useApp, useHost, useLink } from "../../app/context";
import { useComputerEntries, useEveryComputer } from "../../app/fleet";
import { saveStarPromptAnswer, starOphio } from "../../app/starOphio";
import { Button } from "../../design/Button";
import { Notice } from "../../design/Notice";
import { toast } from "../../design/Toast";
import { STAR_PROMPT_FEATURE } from "../../host/requestPolicy";
import { useOnScreen } from "../../shell/Screen";
import { usePane } from "../../shell/pane";
import { isTerminalRunState, openAttention, pendingApprovals, runningTasks, stillFinishing, type HostState } from "../../state/projection";

const QUIET_MS = 1500;
const RECHECK_MS = 30_000;
type Choice = "snooze" | "decline" | "star";
const watch = (state: HostState | undefined) => [state?.tasks, state?.runs, state?.attention, state?.approvals, state?.checkJobs, state?.control, state?.targets];
const same = (a: boolean[], b: boolean[]) => a.length === b.length && a.every((v, i) => v === b[i]);
const busy = (_: unknown, state: HostState | null) => !!state && (
  Object.values(state.runs).some((run) => stillFinishing(run) || (run.ended_at == null && !isTerminalRunState(run.state)))
  || runningTasks(state).length > 0 || pendingApprovals(state).length > 0 || openAttention(state).length > 0
  || Object.values(state.checkJobs ?? {}).some((job) => job.finished_at == null)
);
const pageVisible = () => document.visibilityState !== "hidden";
const subscribeVisibility = (changed: () => void) => {
  document.addEventListener("visibilitychange", changed);
  return () => document.removeEventListener("visibilitychange", changed);
};

/** An inline card on the Tasks overview only, never over setup or chat. */
export function StarPrompt({ covered = false }: { covered?: boolean }) {
  const active = useOnScreen();
  const pane = usePane();
  const { profile } = useApp();
  const link = useLink();
  const ready = useHost((s) => s.caughtUp && !!s.grants?.tasks && !!s.capabilities?.features.includes(STAR_PROMPT_FEATURE));
  const otherWork = useEveryComputer(useComputerEntries(), busy, same, watch).some(Boolean);
  if (!active || pane?.split || covered || link.state !== "online" || !ready || otherWork) return null;
  return <Invitation key={profile.profileId} />;
}

function Invitation() {
  const { session, platform } = useApp();
  const visible = useSyncExternalStore(subscribeVisibility, pageVisible);
  const [due, setDue] = useState(false);
  const [pending, setPending] = useState<Choice | null>(null);
  const [failure, setFailure] = useState("");
  const [outcome, setOutcome] = useState("");
  const acting = useRef(false);
  useEffect(() => {
    if (!visible) { setDue(false); return; }
    if (pending || outcome) return;
    let alive = true;
    let timer: ReturnType<typeof setTimeout>;
    const check = async () => {
      try {
        const { due } = await session.query({ kind: "star_prompt" });
        if (!alive || acting.current) return;
        setDue(due);
        // An invitation already visible on another phone goes away after a
        // shared answer, even if that phone stays on this screen.
        if (due) timer = setTimeout(() => void check(), RECHECK_MS);
      } catch {
        if (alive && !acting.current) setDue(false);
      }
    };
    timer = setTimeout(() => void check(), QUIET_MS);
    return () => { alive = false; clearTimeout(timer); };
  }, [session, visible, pending, outcome]);

  const choose = async (answer: Choice) => {
    if (acting.current) return;
    acting.current = true;
    setPending(answer);
    setFailure("");
    let message = "";
    try {
      if (answer === "star") {
        try {
          message = await starOphio(session, platform);
        } catch {
          setFailure("Couldn’t open the GitHub page. Try again when you’re ready.");
          return;
        }
      }
      try {
        await saveStarPromptAnswer(session, answer === "star" ? "handled" : answer);
      } catch {
        if (!message) {
          setFailure("Couldn’t save your choice on the computer. Try again when it’s connected.");
          return;
        }
        message += " The computer couldn’t save your answer to this invitation.";
      }
      setDue(false);
      if (message) {
        setOutcome(message);
      } else {
        toast(answer === "snooze" ? "We’ll ask again in three weeks." : "We won’t ask again on this computer.");
      }
    } finally {
      acting.current = false;
      setPending(null);
    }
  };

  if (outcome) return <p className="work-muted" role="status">{outcome}</p>;
  if (!due || !visible) return null;
  return <Notice icon={Star} report={false} title="Enjoying Ophio?" action={<>
    <Button size="sm" variant="primary" pending={pending === "star"} disabled={pending !== null} onClick={() => void choose("star")}>Star on GitHub</Button>
    <Button size="sm" variant="quiet" pending={pending === "snooze"} disabled={pending !== null} onClick={() => void choose("snooze")}>Not now</Button>
    <Button size="sm" variant="quiet" pending={pending === "decline"} disabled={pending !== null} onClick={() => void choose("decline")}>No thanks</Button>
  </>}>
    A star helps other people find Ophio. GitHub uses stars as one signal when it ranks and recommends projects.
    {failure && <p role="alert">{failure}</p>}
  </Notice>;
}
