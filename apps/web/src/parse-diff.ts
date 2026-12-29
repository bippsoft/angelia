// The input `react-diff-view` parses for a `FileChange`, under ADR 0049.
import type { FileChange } from "@angelia/protocol";
import { type FileData, parseDiff } from "react-diff-view";

/**
 * The text `parseDiff` reads for `change`. A `FileChange` starts at its first
 * hunk header, so the file headers are prefixed, with `/dev/null` on the side
 * an added or deleted file lacks, as ADR 0049 describes.
 */
function diffText(change: FileChange): string {
  const before = change.change === "add" ? "/dev/null" : `a/${change.path}`;
  const after =
    change.change === "delete"
      ? "/dev/null"
      : `b/${change.new_path ?? change.path}`;
  return `--- ${before}\n+++ ${after}\n${change.diff}`;
}

/** The parsed file of a change, absent for a change without hunks. */
export function parseChange(change: FileChange): FileData | undefined {
  return change.diff === "" ? undefined : parseDiff(diffText(change))[0];
}
