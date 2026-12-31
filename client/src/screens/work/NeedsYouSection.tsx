// SPDX-License-Identifier: Apache-2.0
//
// Needs you: the requests agents wait on, then the questions they ended
// with, all answered here. The heading stays while the person is on the
// screen, so answering the last one doesn't move what is below it.

import { useRef } from "react";
import { Section } from "../../design/ListRow";
import { useOnScreen } from "../../shell/Screen";
import { needsYouIn, useNeeds } from "./needsYou";
import { QuestionsForYou } from "./QuestionsForYou";
import { AttentionList } from "./shared";

export function NeedsYouSection({ projectId }: { projectId: string }) {
  const requests = useNeeds((s) => needsYouIn(s, projectId).requests.length);
  const asks = useNeeds((s) => needsYouIn(s, projectId).asks.length);
  const older = useNeeds((s) => needsYouIn(s, projectId).older.length);
  const count = requests + asks;
  const here = useOnScreen(), had = useRef(false);
  had.current = count > 0 || (here && had.current);
  if (!had.current && !older) return null;
  return (
    <Section title={had.current ? "Needs you" : undefined} action={count > 0 && <NeedsCount count={count} />}>
      <AttentionList projectId={projectId} lead quiet />
      <QuestionsForYou projectId={projectId} first={!requests} />
      {!count && had.current && <p className="work-muted">Nothing else needs you here.</p>}
    </Section>
  );
}

/** The same number the tab bar and the list of projects show. */
export function NeedsCount({ count }: { count: number }) {
  return <span className="work-needs-count num">{count}<span className="visually-hidden"> to answer</span></span>;
}
