import type { FileChange } from "@angelia/protocol";
import { type ReactNode, useMemo } from "react";
import {
  Diff,
  type DiffType,
  type EventMap,
  type FileData,
  Hunk,
  tokenize,
  type ViewType,
} from "react-diff-view";
import "react-diff-view/style/index.css";

import { HIGHLIGHT_LINE_LIMIT, highlighter, languageOf } from "../highlight.ts";
import { parseChange } from "../parse-diff.ts";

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

export interface FileDiffProps {
  change: FileChange;
  /** The parse of `change` when the caller holds one already. */
  file?: FileData | undefined;
  /** `unified` unless the review view of ADR 0088 asks for `split`. */
  viewType?: ViewType;
  /** Rows drawn below changes, by change key, such as review comments. */
  widgets?: Record<string, ReactNode>;
  /** The keys of the changes drawn as selected. */
  selectedChanges?: string[];
  gutterEvents?: EventMap;
}

/**
 * One file's patch in `react-diff-view`, highlighted by the grammar of its
 * extension. A file with no registered grammar or more than 2,000 lines
 * renders without highlighting.
 */
export function FileDiff({
  change,
  file: parsed,
  viewType = "unified",
  widgets,
  selectedChanges,
  gutterEvents,
}: FileDiffProps) {
  const file = useMemo(() => parsed ?? parseChange(change), [parsed, change]);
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
          viewType={viewType}
          diffType={diffType(change)}
          hunks={file.hunks}
          tokens={tokens}
          widgets={widgets}
          selectedChanges={selectedChanges}
          gutterEvents={gutterEvents}
        >
          {(hunks) =>
            hunks.map((hunk) => <Hunk key={hunk.content} hunk={hunk} />)
          }
        </Diff>
      )}
    </div>
  );
}
