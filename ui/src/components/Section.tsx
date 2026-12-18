import { useId, type ReactNode } from 'react'

/** A titled group of settings. */
export function Section({ title, children }: { title: string; children: ReactNode }) {
  const id = useId()
  return (
    <section aria-labelledby={id} className="rounded-lg border border-line bg-surface px-5 py-4">
      <h2 id={id} className="text-base font-semibold text-fg">
        {title}
      </h2>
      <div className="mt-2">{children}</div>
    </section>
  )
}
