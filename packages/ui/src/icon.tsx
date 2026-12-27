import { createElement } from "react";

import { ICONS, type IconName } from "./icons.ts";

export interface IconProps {
  name: IconName;
  className?: string;
}

/**
 * One icon of the sprite, drawn at 15 px unless a stylesheet says otherwise.
 * The icon is hidden from assistive technology, so a control that shows only
 * an icon carries its own accessible name.
 */
export function Icon({ name, className }: IconProps) {
  return (
    <svg
      className={className === undefined ? "icon" : `icon ${className}`}
      data-icon={name}
      width="15"
      height="15"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
    >
      {ICONS[name].map(([tag, attributes], index) =>
        createElement(tag, { key: index, ...attributes }),
      )}
    </svg>
  );
}
