// Syntax highlighting for diffs under ADR 0049 and ADR 0084. `react-diff-view`
// highlights through any object whose `highlight(text, language)` returns
// hast nodes, and `lowlight` gives those nodes from highlight.js grammars.
// Each grammar is registered here by name, never `common` or `all`, so the
// bundle holds only these.
import bash from "highlight.js/lib/languages/bash";
import css from "highlight.js/lib/languages/css";
import go from "highlight.js/lib/languages/go";
import ini from "highlight.js/lib/languages/ini";
import javascript from "highlight.js/lib/languages/javascript";
import json from "highlight.js/lib/languages/json";
import markdown from "highlight.js/lib/languages/markdown";
import nix from "highlight.js/lib/languages/nix";
import python from "highlight.js/lib/languages/python";
import rust from "highlight.js/lib/languages/rust";
import sql from "highlight.js/lib/languages/sql";
import typescript from "highlight.js/lib/languages/typescript";
import xml from "highlight.js/lib/languages/xml";
import yaml from "highlight.js/lib/languages/yaml";
import { createLowlight } from "lowlight";
import type { TokenNode } from "react-diff-view";

const lowlight = createLowlight({
  bash,
  css,
  go,
  ini,
  javascript,
  json,
  markdown,
  nix,
  python,
  rust,
  sql,
  typescript,
  xml,
  yaml,
});

/** The grammar of each file extension. `.envrc` counts as one. */
const LANGUAGES: Readonly<Record<string, string>> = {
  bash: "bash",
  sh: "bash",
  zsh: "bash",
  envrc: "bash",
  css: "css",
  go: "go",
  ini: "ini",
  toml: "ini",
  js: "javascript",
  cjs: "javascript",
  mjs: "javascript",
  jsx: "javascript",
  json: "json",
  jsonc: "json",
  md: "markdown",
  markdown: "markdown",
  nix: "nix",
  py: "python",
  rs: "rust",
  sql: "sql",
  ts: "typescript",
  cts: "typescript",
  mts: "typescript",
  tsx: "typescript",
  html: "xml",
  svg: "xml",
  xml: "xml",
  yaml: "yaml",
  yml: "yaml",
};

/** A diff with more lines than this renders without highlighting. */
export const HIGHLIGHT_LINE_LIMIT = 2000;

/** The registered grammar for `path` from its extension. */
export function languageOf(path: string): string | undefined {
  const name = path.slice(path.lastIndexOf("/") + 1).toLowerCase();
  const dot = name.lastIndexOf(".");
  return dot < 0 ? undefined : LANGUAGES[name.slice(dot + 1)];
}

/**
 * The object `tokenize` calls in place of `refractor`. The type declarations
 * of `react-diff-view` name `refractor`, which is not installed, so the
 * adapter declares its own shape, as ADR 0049 records.
 */
export const highlighter = {
  highlight(text: string, language: string): TokenNode[] {
    return lowlight.highlight(language, text).children;
  },
};
