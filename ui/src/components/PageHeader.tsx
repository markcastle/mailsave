/** The heading every screen starts with. One `h1` per screen. */
export function PageHeader({ title, summary }: { title: string; summary: string }) {
  return (
    <header className="mb-6">
      <h1 className="text-2xl font-semibold tracking-tight text-fg">{title}</h1>
      <p className="mt-1 text-sm text-muted-fg">{summary}</p>
    </header>
  )
}
