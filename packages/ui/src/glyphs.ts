// The glyph sets of ADR 0026 and ADR 0048. Every set names the same glyphs,
// so a surface asks for `glyphs.success` and the user's set decides how it
// looks. `unicode` needs no special font, `nerd` needs a Nerd Font, and
// `ascii` suits any terminal font and screen readers that spell symbols out.

export const GLYPH_SET_NAMES = ["unicode", "nerd", "ascii"] as const;

export type GlyphSetName = (typeof GLYPH_SET_NAMES)[number];

export interface GlyphSet {
  /** Tool card states. */
  pending: string;
  running: string;
  success: string;
  failure: string;
  /** Todo tree states. */
  todo_open: string;
  todo_active: string;
  todo_done: string;
  /** Expandable cards and thinking blocks. */
  collapsed: string;
  expanded: string;
  thinking: string;
  /** The approval dock and agent questions. */
  approval: string;
  question: string;
  prompt: string;
  /** Status line segments. */
  branch: string;
  model: string;
  context: string;
  cost: string;
  separator: string;
  /** The connection to the coordinator. */
  connected: string;
  connecting: string;
  disconnected: string;
  /** Task states in the session sidebar that no glyph above covers. */
  preparing: string;
  review: string;
  landing: string;
  archived: string;
  /** A task that changed since the user last opened it. */
  unread: string;
}

export type GlyphName = keyof GlyphSet;

export const GLYPH_SETS: Readonly<Record<GlyphSetName, GlyphSet>> = {
  unicode: {
    pending: "\u25cb", // white circle
    running: "\u25d0", // circle with left half black
    success: "\u2713", // check mark
    failure: "\u2717", // ballot x
    todo_open: "\u2610", // ballot box
    todo_active: "\u25e7", // square with left half black
    todo_done: "\u2611", // ballot box with check
    collapsed: "\u25b8", // small right-pointing triangle
    expanded: "\u25be", // small down-pointing triangle
    thinking: "\u2234", // therefore
    approval: "\u2691", // black flag
    question: "\u25c7", // white diamond
    prompt: "\u276f", // heavy right-pointing angle quotation mark
    branch: "\u2387", // alternative key symbol
    model: "\u25c6", // black diamond
    context: "\u25d4", // circle with upper right quadrant black
    cost: "$",
    separator: "\u2502", // box drawings light vertical
    connected: "\u25cf", // black circle
    connecting: "\u25cc", // dotted circle
    disconnected: "\u25cb", // white circle
    preparing: "\u25cc", // dotted circle
    review: "\u25c9", // fisheye
    landing: "\u2191", // upwards arrow
    archived: "\u25a1", // white square
    unread: "\u2022", // bullet
  },
  // Code points from the Nerd Fonts private use area, named by their
  // Nerd Fonts class.
  nerd: {
    pending: "\uf10c", // nf-fa-circle_o
    running: "\uf110", // nf-fa-spinner
    success: "\uf00c", // nf-fa-check
    failure: "\uf00d", // nf-fa-times
    todo_open: "\uf096", // nf-fa-square_o
    todo_active: "\uf192", // nf-fa-dot_circle_o
    todo_done: "\uf046", // nf-fa-check_square_o
    collapsed: "\uf054", // nf-fa-chevron_right
    expanded: "\uf078", // nf-fa-chevron_down
    thinking: "\uf0eb", // nf-fa-lightbulb_o
    approval: "\uf071", // nf-fa-exclamation_triangle
    question: "\uf059", // nf-fa-question_circle
    prompt: "\uf105", // nf-fa-angle_right
    branch: "\ue725", // nf-dev-git_branch
    model: "\uf2db", // nf-fa-microchip
    context: "\uf200", // nf-fa-pie_chart
    cost: "\uf155", // nf-fa-dollar
    separator: "\ue0b1", // nf-pl-left_soft_divider
    connected: "\uf1e6", // nf-fa-plug
    connecting: "\uf021", // nf-fa-refresh
    disconnected: "\uf127", // nf-fa-chain_broken
    preparing: "\uf013", // nf-fa-cog
    review: "\uf06e", // nf-fa-eye
    landing: "\uf093", // nf-fa-upload
    archived: "\uf187", // nf-fa-archive
    unread: "\uf111", // nf-fa-circle
  },
  ascii: {
    pending: "-",
    running: "~",
    success: "+",
    failure: "x",
    todo_open: "[ ]",
    todo_active: "[~]",
    todo_done: "[x]",
    collapsed: ">",
    expanded: "v",
    thinking: "*",
    approval: "!",
    question: "?",
    prompt: ">",
    branch: "@",
    model: "#",
    context: "%",
    cost: "$",
    separator: "|",
    connected: "+",
    connecting: "~",
    disconnected: "-",
    preparing: ".",
    review: "=",
    landing: "^",
    archived: "_",
    unread: "*",
  },
};

export function isGlyphSetName(value: unknown): value is GlyphSetName {
  return (GLYPH_SET_NAMES as readonly unknown[]).includes(value);
}
