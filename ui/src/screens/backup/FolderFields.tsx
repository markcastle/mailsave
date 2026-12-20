import { useCallback, useEffect, useId, useRef, useState } from 'react'
import { describeError, toMailSaveError, useApi, type FailureReport, type FolderReport } from '../../api'
import { Notice } from '../../components/Notice'
import { FailureNotice } from '../accounts/ConnectionTest'
import { roleText } from '../accounts/format'

interface FolderFieldsProps {
  accountId: string
  /** `null` for every folder; otherwise the names ticked. */
  value: string[] | null
  onChange(value: string[] | null): void
}

type Listing =
  | { state: 'idle' }
  | { state: 'loading' }
  | { state: 'listed'; folders: FolderReport[] }
  | { state: 'failed'; failure: FailureReport }
  | { state: 'error'; text: string }

/**
 * Which folders: all of them (the default for a backup, PL-5, Trash and
 * Junk included), or the ones ticked. The list is read from the server
 * only when the person asks to choose, with reading commands only.
 */
export function FolderFields({ accountId, value, onChange }: FolderFieldsProps) {
  const api = useApi()
  const id = useId()
  // Back from the plan with folders ticked: list them again at once.
  const [listing, setListing] = useState<Listing>(() => (value === null ? { state: 'idle' } : { state: 'loading' }))
  const choosing = value !== null

  const live = useRef(true)
  const fetchFolders = useCallback(() => {
    api.listFolders(accountId).then(
      (outcome) => {
        if (!live.current) return
        if (outcome.outcome === 'listed') setListing({ state: 'listed', folders: outcome.report.folders })
        else setListing({ state: 'failed', failure: outcome.failure })
      },
      (reason: unknown) => live.current && setListing({ state: 'error', text: describeError(toMailSaveError(reason)) }),
    )
  }, [api, accountId])

  const listedAtStart = useRef(value !== null)
  useEffect(() => {
    live.current = true
    if (listedAtStart.current) fetchFolders()
    return () => {
      live.current = false
    }
  }, [fetchFolders])

  const choose = () => {
    onChange([])
    if (listing.state !== 'idle' && listing.state !== 'error') return
    setListing({ state: 'loading' })
    fetchFolders()
  }

  const toggle = (name: string, on: boolean) => {
    const current = value ?? []
    onChange(on ? [...current, name] : current.filter((item) => item !== name))
  }

  return (
    <fieldset className="flex flex-col gap-3">
      <legend className="text-sm font-medium text-fg">Folders</legend>
      <div className="flex flex-col gap-2">
        <label className="flex items-start gap-2 text-sm text-fg">
          <input
            type="radio"
            name={`${id}-folders`}
            className="focus-ring mt-0.5"
            checked={!choosing}
            onChange={() => onChange(null)}
          />
          <span>Every folder, including Trash and Junk (recommended)</span>
        </label>
        <label className="flex items-start gap-2 text-sm text-fg">
          <input
            type="radio"
            name={`${id}-folders`}
            className="focus-ring mt-0.5"
            checked={choosing}
            onChange={choose}
          />
          <span>Only the folders I choose</span>
        </label>
      </div>
      {choosing && (
        <div className="flex flex-col gap-2">
          {listing.state === 'loading' && (
            <p role="status" className="text-sm text-fg">
              Listing the folders. Only read-only commands are sent.
            </p>
          )}
          {listing.state === 'failed' && <FailureNotice failure={listing.failure} />}
          {listing.state === 'error' && (
            <Notice tone="danger" role="alert" title="The folders could not be listed">
              <p>{listing.text}</p>
            </Notice>
          )}
          {listing.state === 'listed' && (
            <ul aria-label="Folders to back up" className="flex flex-col gap-1 rounded-lg border border-line bg-surface px-4 py-3">
              {listing.folders.map((folder) => {
                const role = roleText(folder.role, folder.roleSource)
                return (
                  <li key={folder.wireNameHex} style={{ paddingLeft: `${folder.depth * 1.5}rem` }}>
                    {folder.selectable ? (
                      <label className="flex items-center gap-2 text-sm text-fg">
                        <input
                          type="checkbox"
                          className="focus-ring"
                          checked={value.includes(folder.displayName)}
                          onChange={(event) => toggle(folder.displayName, event.target.checked)}
                        />
                        <span>
                          {folder.displayName}
                          {role && <span className="text-muted-fg"> ({role})</span>}
                        </span>
                      </label>
                    ) : (
                      <span className="text-sm text-muted-fg">{folder.displayName} (only holds other folders)</span>
                    )}
                  </li>
                )
              })}
            </ul>
          )}
          <p className="text-sm text-muted-fg">Subfolders are only included if you tick them too.</p>
        </div>
      )}
    </fieldset>
  )
}
