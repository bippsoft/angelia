// The 34 icons of ADR 0059, copied from `docs/design/icons/sprite.svg`. Each
// is drawn on a 24 px grid with a 2 px stroke, round caps and joins and no
// fill, as a list of SVG shapes that `Icon` renders.

/** One SVG element of an icon, as its tag and its attributes. */
export type IconShape =
  | ["path", { d: string }]
  | ["circle", { cx: string; cy: string; r: string }]
  | [
      "rect",
      { x: string; y: string; width: string; height: string; rx?: string },
    ];

export const ICONS = {
  check: [["path", { d: "M5 12l5 5 9-10" }]],
  x: [["path", { d: "M6 6l12 12M18 6L6 18" }]],
  plus: [["path", { d: "M12 5v14M5 12h14" }]],
  chev: [["path", { d: "M9 6l6 6-6 6" }]],
  down: [["path", { d: "M6 9l6 6 6-6" }]],
  up: [["path", { d: "M12 19V5M6 11l6-6 6 6" }]],
  alert: [["path", { d: "M12 4l9 16H3zM12 10v4M12 17v.5" }]],
  dot: [["circle", { cx: "12", cy: "12", r: "8" }]],
  run: [
    ["path", { d: "M12 4a8 8 0 1 0 8 8" }],
    ["path", { d: "M12 8v4l3 2" }],
  ],
  branch: [
    ["circle", { cx: "6", cy: "6", r: "2" }],
    ["circle", { cx: "6", cy: "18", r: "2" }],
    ["circle", { cx: "18", cy: "8", r: "2" }],
    ["path", { d: "M6 8v8M18 10a6 6 0 0 1-6 6H8" }],
  ],
  file: [["path", { d: "M7 3h7l4 4v14H7zM14 3v4h4" }]],
  chat: [["path", { d: "M4 5h16v11H9l-5 4z" }]],
  board: [["path", { d: "M4 4h16v16H4zM9.5 4v16M14.5 4v16" }]],
  repo: [["path", { d: "M6 4h12v16H6zM6 16h12M10 8h4" }]],
  shield: [["path", { d: "M12 3l7 3v6c0 4-3 7-7 9-4-2-7-5-7-9V6z" }]],
  list: [["path", { d: "M9 6h11M9 12h11M9 18h11M4 6h.5M4 12h.5M4 18h.5" }]],
  env: [["path", { d: "M12 3v18M4.2 7.5l15.6 9M19.8 7.5l-15.6 9" }]],
  pencil: [["path", { d: "M4 20l1-4L16 5l3 3L8 19z" }]],
  info: [
    ["circle", { cx: "12", cy: "12", r: "9" }],
    ["path", { d: "M12 11v5M12 8v.5" }],
  ],
  keys: [
    ["rect", { x: "3", y: "6", width: "18", height: "12", rx: "2" }],
    ["path", { d: "M7 10h.5M11 10h.5M15 10h.5M8 14h8" }],
  ],
  eye: [
    ["path", { d: "M2 12s4-7 10-7 10 7 10 7-4 7-10 7S2 12 2 12z" }],
    ["circle", { cx: "12", cy: "12", r: "3" }],
  ],
  lock: [
    ["rect", { x: "5", y: "11", width: "14", height: "9", rx: "1" }],
    ["path", { d: "M8 11V8a4 4 0 0 1 8 0v3" }],
  ],
  search: [
    ["circle", { cx: "11", cy: "11", r: "6" }],
    ["path", { d: "M20 20l-4.5-4.5" }],
  ],
  todo: [["path", { d: "M4 7l2 2 3-4M4 16l2 2 3-4M13 7h7M13 17h7" }]],
  send: [["path", { d: "M4 12l16-8-6 16-3-7z" }]],
  term: [["path", { d: "M4 5h16v14H4zM8 10l3 2-3 2M13 15h3" }]],
  globe: [
    ["circle", { cx: "12", cy: "12", r: "9" }],
    ["path", { d: "M3 12h18M12 3c3 3 3 15 0 18M12 3c-3 3-3 15 0 18" }],
  ],
  reload: [["path", { d: "M20 12a8 8 0 1 1-3-6.2M20 4v5h-5" }]],
  clip: [
    [
      "path",
      {
        d: "M20.5 11.5l-8.6 8.6a5 5 0 0 1-7-7l8.6-8.6a3.4 3.4 0 0 1 4.8 4.8l-8.5 8.5a1.8 1.8 0 0 1-2.6-2.6l7.8-7.7",
      },
    ],
  ],
  mic: [
    ["rect", { x: "9", y: "3", width: "6", height: "11", rx: "3" }],
    ["path", { d: "M5 11a7 7 0 0 0 14 0M12 18v3" }],
  ],
  think: [
    [
      "path",
      {
        d: "M9 18h6M10 21h4M8.5 14.5a6 6 0 1 1 7 0c-.4.4-.5.9-.5 1.5H9c0-.6-.1-1.1-.5-1.5z",
      },
    ],
  ],
  bot: [
    ["rect", { x: "4", y: "8", width: "16", height: "12", rx: "2" }],
    ["path", { d: "M12 8V4M9 13v2M15 13v2M2 14h2M20 14h2" }],
  ],
  sliders: [
    ["path", { d: "M4 6h10M18 6h2M4 12h4M12 12h8M4 18h10M18 18h2" }],
    ["circle", { cx: "16", cy: "6", r: "2" }],
    ["circle", { cx: "10", cy: "12", r: "2" }],
    ["circle", { cx: "16", cy: "18", r: "2" }],
  ],
  at: [
    ["circle", { cx: "12", cy: "12", r: "4" }],
    ["path", { d: "M16 8v5a3 3 0 0 0 6 0v-1a10 10 0 1 0-4 8" }],
  ],
} satisfies Record<string, readonly IconShape[]>;

export type IconName = keyof typeof ICONS;

export const ICON_NAMES = Object.keys(ICONS) as IconName[];
