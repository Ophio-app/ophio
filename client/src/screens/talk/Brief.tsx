// SPDX-License-Identifier: Apache-2.0
import { useId, useState } from "react";
import { ChevronDown } from "lucide-react";
import { ExternalMarkdown } from "../../app/Markdown";
import "./workCards.css";

/** About what a phone shows without pushing the Start button off it. */
const BRIEF_MAX = 420;
const SHORT_MAX = 130;
/** More than a folded one ever shows: the rest is only drawn once opened. */
const FOLDED_DRAWN = 1500;

/** The words the task's agent gets, open to read; a long one folds. */
export function Brief({ text, short = false }: { text: string; short?: boolean }) {
  const [all, setAll] = useState(false);
  const long = text.length > (short ? SHORT_MAX : BRIEF_MAX) || text.split("\n").length > (short ? 3 : 9);
  const id = useId();
  return <>
    <div id={id} className={`work-card-item__brief${long && !all ? ` work-card-item__brief--folded${short ? " is-short" : ""}` : ""}`}><ExternalMarkdown text={long && !all ? text.slice(0, FOLDED_DRAWN) : text} /></div>
    {long && <button type="button" className="work-card-item__more" aria-expanded={all} aria-controls={id} onClick={() => setAll((a) => !a)}>
      {all ? "Show less" : "Show all of it"} <ChevronDown aria-hidden /></button>}
  </>;
}
