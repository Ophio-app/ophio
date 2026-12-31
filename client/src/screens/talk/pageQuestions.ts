// SPDX-License-Identifier: Apache-2.0
//
// The questions a turn asked about a page it showed, that the person hasn't
// sent an answer to yet. The agent may call such a turn done, so what ends
// it counts these before saying that nothing is needed.

import { useHost } from "../../app/context";
import type { Run, TimelineItem } from "../../protocol/types";
import { useStore } from "../../state/store";
import { runShown, type RunShown } from "../work/outcome";
import { answersSaved, readAnswers } from "./previewAnswers";

const NO_ITEMS: TimelineItem[] = [];

/** How many questions this preview still asks; 0 for anything else. A message
 * the run went on with answered those on the pages before it. */
export const openOnPage = (taskId: string, { shown, at, seq }: RunShown, run: Pick<Run, "answered_by"> | undefined): number =>
  shown.what === "preview" && shown.questions?.length && seq > (run?.answered_by ?? 0) && readAnswers(taskId, at, shown.questions).sentAt == null
    ? shown.questions.length : 0;

export function usePageQuestions(taskId: string, run: Run): number {
  useStore(answersSaved, (n) => n);
  return useHost((s) => runShown(s.timelines[taskId]?.items ?? NO_ITEMS, run.run_id)
    .reduce((n, r) => n + openOnPage(taskId, r, run), 0));
}

export const pageQuestionsLine = (n: number): string =>
  n === 1 ? "It asks a question about the page it showed you." : `It asks ${n} questions about the page it showed you.`;
