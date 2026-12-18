import type { ReactNode } from 'react'

/** A calm "nothing here yet" panel: a heading, plain words, optional actions. */
export function EmptyState({ title, children, actions }: { title: string; children: ReactNode; actions?: ReactNode }) {
  return (
    <section aria-labelledby="empty-title" className="rounded-lg border border-dashed border-line bg-surface p-8">
      <h2 id="empty-title" className="text-lg font-semibold text-fg">
        {title}
      </h2>
      <div className="mt-2 max-w-prose space-y-2 text-sm text-muted-fg">{children}</div>
      {actions && <div className="mt-6">{actions}</div>}
    </section>
  )
}
