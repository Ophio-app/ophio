// SPDX-License-Identifier: Apache-2.0
import { CHECK_WORD } from "../../design/remedy";
import { StatusMark, type StatusKind } from "../../design/StatusMark";
import type { CheckStatus } from "../../protocol/types";

const result: Record<CheckStatus, StatusKind> = {
  passed: "done",
  failed: "failed",
  not_run: "inactive",
  unknown: "unknown",
};

export function ReadinessMark({ status }: { status: CheckStatus }) {
  return <StatusMark kind={result[status]} label={CHECK_WORD[status]} />;
}
