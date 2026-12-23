import type { ReactNode } from "react";

export interface PlaceholderProps {
  title: string;
  children?: ReactNode;
}

// Stands in for a surface that has not been built yet.
export function Placeholder({ title, children }: PlaceholderProps) {
  return (
    <main>
      <h1>{title}</h1>
      {children}
    </main>
  );
}
