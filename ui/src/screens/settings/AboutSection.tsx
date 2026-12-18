import type { AppInfo } from '../../api'
import { Section } from '../../components/Section'

const LICENCE_WORDS: Record<string, string> = {
  'MIT OR Apache-2.0': 'MIT or Apache 2.0, whichever you prefer',
}

/** Version, licence and build, read from the shell. Nothing is typed in by hand here. */
export function AboutSection({ info, error }: { info: AppInfo | null; error: string | null }) {
  return (
    <Section title="About">
      {error !== null ? (
        <p role="alert" className="text-sm text-danger">
          {error}
        </p>
      ) : info === null ? (
        <p className="text-sm text-muted-fg">Reading…</p>
      ) : (
        <dl className="grid grid-cols-[8rem_1fr] gap-x-4 gap-y-2 text-sm">
          <dt className="text-muted-fg">Version</dt>
          <dd className="text-fg">{info.version}</dd>
          <dt className="text-muted-fg">Licence</dt>
          <dd className="text-fg">{LICENCE_WORDS[info.licence] ?? info.licence}</dd>
          <dt className="text-muted-fg">Build</dt>
          <dd className="font-mono text-fg">{info.commit}</dd>
          <dt className="text-muted-fg">Source code</dt>
          <dd className="text-fg">{info.repository}</dd>
        </dl>
      )}
    </Section>
  )
}
