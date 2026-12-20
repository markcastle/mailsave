import { useId, useState } from 'react'
import { describeError, toMailSaveError, useApi, type ArchiveChoice, type FolderPurpose } from '../../api'
import { Button } from '../../components/Button'
import { TextField } from '../../components/TextField'

interface ArchiveFieldsProps {
  value: ArchiveChoice
  onChange(value: ArchiveChoice): void
  /** Shown under the fields, for example "Choose a folder". */
  error?: string | undefined
}

/**
 * Where the backup goes: a new archive (a folder to put it in and a name)
 * or an existing one. "Choose folder" opens the system's own folder picker
 * from Rust; the path can also be typed, which the shell checks again.
 */
export function ArchiveFields({ value, onChange, error }: ArchiveFieldsProps) {
  const api = useApi()
  const id = useId()
  const [pickError, setPickError] = useState<string | null>(null)

  const pick = async (purpose: FolderPurpose) => {
    setPickError(null)
    try {
      const chosen = await api.chooseFolder(purpose)
      if (chosen === null) return
      onChange(value.kind === 'new' ? { ...value, parent: chosen } : { kind: 'existing', path: chosen })
    } catch (reason) {
      setPickError(describeError(toMailSaveError(reason)))
    }
  }

  return (
    <fieldset className="flex flex-col gap-3">
      <legend className="text-sm font-medium text-fg">Archive</legend>
      <div className="flex flex-col gap-2">
        <label className="flex items-start gap-2 text-sm text-fg">
          <input
            type="radio"
            name={`${id}-archive`}
            className="focus-ring mt-0.5"
            checked={value.kind === 'new'}
            onChange={() => onChange({ kind: 'new', parent: '', name: '' })}
          />
          <span>A new archive</span>
        </label>
        <label className="flex items-start gap-2 text-sm text-fg">
          <input
            type="radio"
            name={`${id}-archive`}
            className="focus-ring mt-0.5"
            checked={value.kind === 'existing'}
            onChange={() => onChange({ kind: 'existing', path: '' })}
          />
          <span>An existing archive: only mail it does not hold yet is fetched</span>
        </label>
      </div>
      {value.kind === 'new' ? (
        <div className="flex flex-col gap-3">
          <div className="flex flex-wrap items-start gap-3">
            <TextField
              className="min-w-64 flex-1"
              label="Folder to keep it in"
              value={value.parent}
              onChange={(parent) => onChange({ ...value, parent })}
              hint="The full path of a folder on this computer."
            />
            <Button className="mt-6" onClick={() => void pick('new_archive_parent')}>
              Choose folder
            </Button>
          </div>
          <TextField
            className="max-w-sm"
            label="Archive name"
            value={value.name}
            onChange={(name) => onChange({ ...value, name })}
            hint="MailSave adds .mailarc to the name. The archive is a folder you can copy elsewhere."
          />
        </div>
      ) : (
        <div className="flex flex-wrap items-start gap-3">
          <TextField
            className="min-w-64 flex-1"
            label="Archive folder"
            value={value.path}
            onChange={(path) => onChange({ kind: 'existing', path })}
            hint="The folder whose name ends in .mailarc."
          />
          <Button className="mt-6" onClick={() => void pick('existing_archive')}>
            Choose folder
          </Button>
        </div>
      )}
      {(error ?? pickError) && (
        <p role="alert" className="text-sm font-medium text-danger">
          {error ?? pickError}
        </p>
      )}
    </fieldset>
  )
}

/** Whether the fields are filled in enough to ask the shell. */
export function archiveMissing(value: ArchiveChoice): string | undefined {
  if (value.kind === 'existing') return value.path.trim() ? undefined : 'Choose the archive folder.'
  if (!value.parent.trim()) return 'Choose the folder to keep the new archive in.'
  if (!value.name.trim()) return 'Give the new archive a name.'
  return undefined
}
