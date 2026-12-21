import { useId } from 'react'
import type { MappingForm } from '../../api'
import { Button } from '../../components/Button'
import { TextField } from '../../components/TextField'

/** The engine's defaults: original names, role mapping on, nothing extra included. */
export const DEFAULT_MAPPING: MappingForm = {
  root: null,
  rules: [],
  useRoles: true,
  includeTrash: false,
  includeJunk: false,
  includeDeleted: false,
  onlyPresent: false,
  syncFlags: false,
}

interface MappingFieldsProps {
  value: MappingForm
  onChange(value: MappingForm): void
  /** What the folders on the left of a rule are: "archived" or "source". */
  origin: 'archived' | 'source'
}

type Toggle = 'useRoles' | 'includeTrash' | 'includeJunk' | 'includeDeleted' | 'onlyPresent' | 'syncFlags'

const TOGGLES: [Toggle, string][] = [
  ['useRoles', "Send Sent, Drafts, Trash and the like to the destination's own folders of that kind"],
  ['includeTrash', 'Include the Trash folder'],
  ['includeJunk', 'Include the Junk folder'],
  ['includeDeleted', 'Include messages that were marked as deleted'],
  ['onlyPresent', 'Only mail that was still on the server at the last backup'],
  ['syncFlags', 'Bring read, flagged and other marks of mail copied earlier up to date'],
]

/**
 * Where the folders go at the destination (spec 4.3 step 3): under their
 * original names, under a new folder, or by a rule per folder. A rule is
 * also how a mapping the plan could not make safely is settled (A24).
 * Nothing here deletes or overwrites anything at the destination.
 */
export function MappingFields({ value, onChange, origin }: MappingFieldsProps) {
  const id = useId()
  const setRule = (index: number, change: Partial<MappingForm['rules'][number]>) =>
    onChange({ ...value, rules: value.rules.map((rule, at) => (at === index ? { ...rule, ...change } : rule)) })
  return (
    <fieldset className="flex flex-col gap-3">
      <legend className="text-sm font-medium text-fg">Where the folders go</legend>
      <TextField
        className="max-w-sm"
        label="Put everything under a new folder"
        value={value.root ?? ''}
        onChange={(root) => onChange({ ...value, root: root === '' ? null : root })}
        hint="For example Restored Mail. Leave empty to keep the original folder names."
      />
      <div className="flex flex-col gap-2">
        {TOGGLES.map(([key, label]) => (
          <label key={key} className="flex items-start gap-2 text-sm text-fg">
            <input
              type="checkbox"
              className="focus-ring mt-0.5"
              checked={value[key]}
              onChange={(event) => onChange({ ...value, [key]: event.target.checked })}
            />
            <span>{label}</span>
          </label>
        ))}
      </div>
      <div className="flex flex-col gap-2">
        <p id={`${id}-rules`} className="text-sm text-fg">
          Folder rules: send one {origin} folder to a folder you name. A rule wins over everything above.
        </p>
        {value.rules.length > 0 && (
          <ul aria-labelledby={`${id}-rules`} className="flex flex-col gap-3">
            {value.rules.map((rule, index) => (
              // Rules have no identity but their position.
              <li key={index} className="flex flex-wrap items-start gap-3">
                <TextField
                  className="min-w-48 flex-1"
                  label={`Rule ${index + 1}: ${origin} folder`}
                  value={rule.source}
                  onChange={(source) => setRule(index, { source })}
                />
                <TextField
                  className="min-w-48 flex-1"
                  label={`Rule ${index + 1}: goes to`}
                  value={rule.destination}
                  onChange={(destination) => setRule(index, { destination })}
                />
                <Button
                  className="mt-6"
                  aria-label={`Remove rule ${index + 1}`}
                  onClick={() => onChange({ ...value, rules: value.rules.filter((_, at) => at !== index) })}
                >
                  Remove
                </Button>
              </li>
            ))}
          </ul>
        )}
        <div>
          <Button onClick={() => onChange({ ...value, rules: [...value.rules, { source: '', destination: '' }] })}>
            Add a folder rule
          </Button>
        </div>
      </div>
    </fieldset>
  )
}

/** What is wrong with the rules, if anything, before asking the shell. */
export function mappingMissing(value: MappingForm): string | undefined {
  return value.rules.some((rule) => !rule.source.trim() || !rule.destination.trim())
    ? 'Fill in both folders of each folder rule, or remove the rule.'
    : undefined
}
