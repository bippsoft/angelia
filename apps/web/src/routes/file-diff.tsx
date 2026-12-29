import type { FileChange } from "@angelia/protocol";
import { useMemo } from "react";
import {
  Diff,
  type DiffType,
  Hunk,
  parseDiff,
  tokenize,
} from "react-diff-view";
import "react-diff-view/style/index.css";

import { HIGHLIGHT_LINE_LIMIT, highlighter, languageOf } from "../highlight.ts";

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

/**
 * The kind of diff the view draws. The parser reads an added or deleted
 * file from mode lines that a `FileChange` lacks, so the kind comes from the
 * change.
 */
function diffType(change: FileChange): DiffType {
  if (change.change === "add") return "add";
  if (change.change === "delete") return "delete";
  return change.new_path == null ? "modify" : "rename";
}

/**
 * One file's patch in the unified view of `react-diff-view`, highlighted by
 * the grammar of its extension. A file with no registered grammar or more
 * than 2,000 lines renders without highlighting.
 */
export function FileDiff({ change }: { change: FileChange }) {
  const file = useMemo(
    () => (change.diff === "" ? undefined : parseDiff(diffText(change))[0]),
    [change],
  );
  const tokens = useMemo(() => {
    const path = change.new_path ?? change.path;
    const language = languageOf(path);
    if (file === undefined || language === undefined) return undefined;
    const lines = file.hunks.reduce((sum, h) => sum + h.changes.length, 0);
    if (lines > HIGHLIGHT_LINE_LIMIT) return undefined;
    try {
      return tokenize(file.hunks, {
        highlight: true,
        refractor: highlighter,
        language,
      });
    } catch {
      // A grammar that fails on this text leaves the diff plain.
      return undefined;
    }
  }, [file, change.path, change.new_path]);

  return (
    <div className="file-diff" role="group" aria-label={change.path}>
      {file === undefined || file.hunks.length === 0 ? (
        <p className="card-note">No lines to show.</p>
      ) : (
        <Diff
          viewType="unified"
          diffType={diffType(change)}
          hunks={file.hunks}
          tokens={tokens}
        >
          {(hunks) =>
            hunks.map((hunk) => <Hunk key={hunk.content} hunk={hunk} />)
          }
        </Diff>
      )}
    </div>
  );
}
