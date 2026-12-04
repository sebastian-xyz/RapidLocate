import type { ReactNode } from 'react';

/** A panel in the side column, with an optional border tone. */
export function Card({ children, tone = 'border-app-border' }: { children: ReactNode; tone?: string }) {
  return <div className={`flex flex-col gap-3.5 rounded-xl border bg-app-panel p-4.5 ${tone}`}>{children}</div>;
}
