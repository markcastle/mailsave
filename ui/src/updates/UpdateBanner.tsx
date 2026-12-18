import { useEffect, useRef, useState } from 'react'
import { useApi, type UpdateAvailableEvent } from '../api'
import { UpdateOffer } from './UpdateOffer'

/**
 * The one-line offer at the top of the window (UP-4): "MailSave X.Y.Z is
 * available", Install, What's new, and a way to put it away. It appears
 * only when the shell sends `update_available`, and never interrupts:
 * nothing installs until the person presses Install.
 *
 * Dismissing hides that version for the rest of this session. A newer
 * version brings the banner back.
 */
export function UpdateBanner() {
  const api = useApi()
  const [offer, setOffer] = useState<UpdateAvailableEvent | null>(null)
  const [dismissed, setDismissed] = useState<ReadonlySet<string>>(new Set())
  const lastRevision = useRef(0)

  useEffect(() => {
    let unlisten: (() => void) | undefined
    let live = true
    api
      .onUpdateAvailable((event) => {
        // Events are hints and may arrive out of order: keep the newest.
        if (event.revision <= lastRevision.current) return
        lastRevision.current = event.revision
        setOffer(event)
      })
      .then(
        (stop) => {
          if (live) unlisten = stop
          else stop()
        },
        () => {
          // Without the event there is simply no banner; Settings can still check.
        },
      )
    return () => {
      live = false
      unlisten?.()
    }
  }, [api])

  if (offer === null || dismissed.has(offer.update.version)) return null
  const version = offer.update.version

  return (
    <section
      aria-label="Update available"
      className="flex flex-wrap items-start justify-between gap-4 border-b border-line bg-banner px-6 py-3"
    >
      <div className="flex flex-col gap-2">
        <p className="text-sm font-medium text-fg">MailSave {version} is available.</p>
        <UpdateOffer update={offer.update} route={offer.installRoute} />
      </div>
      <button
        type="button"
        className="focus-ring rounded-md px-2 py-1 text-sm text-muted-fg hover:text-fg"
        onClick={() => setDismissed((before) => new Set(before).add(version))}
      >
        Not now<span className="sr-only">, hide the MailSave {version} update</span>
      </button>
    </section>
  )
}
