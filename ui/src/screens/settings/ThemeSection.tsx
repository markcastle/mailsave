import { useId, useState } from 'react'
import { describeError, type Theme } from '../../api'
import { Section } from '../../components/Section'
import { useSettings } from '../../settings/SettingsContext'

const CHOICES: { value: Theme; label: string; hint: string }[] = [
  { value: 'light', label: 'Light', hint: 'Dark text on a light background.' },
  { value: 'dark', label: 'Dark', hint: 'Light text on a dark background.' },
  { value: 'system', label: 'System', hint: 'Match your computer, and change when it does.' },
]

/** Light, dark or system. Native radio buttons, so the arrow keys move between them. */
export function ThemeSection({ theme }: { theme: Theme }) {
  const { change } = useSettings()
  const [error, setError] = useState<string | null>(null)
  const id = useId()

  const choose = async (value: Theme) => {
    setError(null)
    const failed = await change({ theme: value })
    if (failed) setError(describeError(failed))
  }

  return (
    <Section title="Appearance">
      <fieldset>
        <legend className="text-sm font-medium text-fg">Theme</legend>
        <div className="mt-2 flex flex-col gap-3">
          {CHOICES.map((choice) => (
            <div key={choice.value} className="flex items-start gap-3 text-sm">
              <input
                id={`${id}-${choice.value}`}
                type="radio"
                name="theme"
                value={choice.value}
                checked={theme === choice.value}
                aria-describedby={`${id}-${choice.value}-hint`}
                onChange={() => void choose(choice.value)}
                className="focus-ring mt-0.5 h-4 w-4 cursor-pointer accent-accent"
              />
              <div>
                <label htmlFor={`${id}-${choice.value}`} className="cursor-pointer font-medium text-fg">
                  {choice.label}
                </label>
                <p id={`${id}-${choice.value}-hint`} className="text-muted-fg">
                  {choice.hint}
                </p>
              </div>
            </div>
          ))}
        </div>
      </fieldset>
      {error !== null && (
        <p role="alert" className="mt-3 text-sm text-danger">
          {error}
        </p>
      )}
    </Section>
  )
}
