import type { CommandReport, PlanSummary } from '../../api'
import { Notice } from '../../components/Notice'
import { CommandsLine } from '../accounts/ConnectionTest'
import { ProfileBadge } from '../accounts/ProfileBadge'
import { formatBytes, messages } from '../accounts/format'

/** The disk space judgement in words. */
function diskText(plan: PlanSummary): string {
  const free = plan.estimate.freeDiskBytes
  switch (plan.estimate.diskSpace) {
    case 'ok':
      return `${free === null ? 'Enough' : formatBytes(free)} free on the archive's disk: enough.`
    case 'low':
      return `${free === null ? 'Too little' : `Only ${formatBytes(free)}`} free on the archive's disk: probably not enough.`
    default:
      return "MailSave could not find out how much space is free on the archive's disk."
  }
}

/**
 * The plan for review before anything is written: what would be copied,
 * the estimate (labelled as one, PL-3), free disk space, the folders left
 * out and why, and every warning. A weak security profile is shown first
 * and plainly (SEC-5), with the engine's own words for what it exposes.
 */
export function PlanReview({ plan, commands }: { plan: PlanSummary; commands: CommandReport }) {
  const estimate = plan.estimate
  const security = plan.warnings.filter((warning) => warning.code === 'weak_security')
  const others = plan.warnings.filter((warning) => warning.code !== 'weak_security')
  return (
    <section aria-label="Plan" className="flex flex-col gap-4">
      {security.map((warning) => (
        <Notice key={warning.code} tone="danger" role="alert" title="This account uses a weak security profile">
          <p>{warning.message}</p>
          <p>The report of this backup will record the profile and remind you to change the password.</p>
        </Notice>
      ))}
      <dl className="grid grid-cols-[max-content_1fr] gap-x-4 gap-y-1 text-sm">
        <dt className="text-muted-fg">Account</dt>
        <dd className="text-fg">
          {plan.account.name} ({plan.account.username} at {plan.account.host}:{plan.account.port})
        </dd>
        <dt className="text-muted-fg">Security</dt>
        <dd className="text-fg">
          <ProfileBadge profile={plan.account.securityProfile} />
        </dd>
        <dt className="text-muted-fg">Archive</dt>
        <dd className="break-all text-fg">
          {plan.archivePath}
          {plan.archiveExists ? '' : ' (a new archive)'}
        </dd>
        <dt className="text-muted-fg">To copy</dt>
        <dd className="text-fg">
          {messages(estimate.messagesToFetch)}, about {formatBytes(estimate.bytesToFetch)} (an estimate from the sizes the
          server announced)
        </dd>
        <dt className="text-muted-fg">Already in the archive</dt>
        <dd className="text-fg">{messages(estimate.messagesAlreadyArchived)}</dd>
        <dt className="text-muted-fg">Disk space</dt>
        <dd className="text-fg">{diskText(plan)}</dd>
      </dl>
      {estimate.messagesWithoutSize > 0 && (
        <p className="text-sm text-fg">
          The server gave no size for {messages(estimate.messagesWithoutSize)}, so the real total is larger.
        </p>
      )}
      {others.length > 0 && (
        <Notice tone="warning" title="Read before you start">
          {others.map((warning) => (
            <p key={warning.code}>{warning.message}</p>
          ))}
        </Notice>
      )}
      <div className="overflow-x-auto rounded-lg border border-line bg-surface">
        <table className="w-full text-left text-sm">
          <caption className="sr-only">What each folder would copy</caption>
          <thead className="border-b border-line text-muted-fg">
            <tr>
              <th scope="col" className="px-3 py-2 font-medium">Folder</th>
              <th scope="col" className="px-3 py-2 text-right font-medium">On the server</th>
              <th scope="col" className="px-3 py-2 text-right font-medium">Already archived</th>
              <th scope="col" className="px-3 py-2 text-right font-medium">To copy</th>
              <th scope="col" className="px-3 py-2 text-right font-medium">About</th>
            </tr>
          </thead>
          <tbody className="divide-y divide-line">
            {plan.folders.map((folder) => (
              <tr key={folder.displayName}>
                <th scope="row" className="px-3 py-2 font-medium text-fg">
                  {folder.displayName}
                  {folder.messagesOverLimit > 0 && (
                    <span className="block font-normal text-danger">
                      {messages(folder.messagesOverLimit)} over the {formatBytes(plan.maxMessageBytes)} limit
                    </span>
                  )}
                </th>
                <td className="px-3 py-2 text-right">{folder.messagesOnServer}</td>
                <td className="px-3 py-2 text-right">{folder.alreadyArchived}</td>
                <td className="px-3 py-2 text-right">{folder.messagesToFetch}</td>
                <td className="px-3 py-2 text-right">{formatBytes(folder.bytesToFetch)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      {plan.skippedFolders.length > 0 && (
        <section aria-label="Folders left out" className="text-sm">
          <h3 className="font-semibold text-fg">Left out</h3>
          <ul className="mt-1 list-disc pl-5">
            {plan.skippedFolders.map((folder) => (
              <li key={folder.displayName}>
                {folder.displayName}: {folder.detail ?? folder.reason}
              </li>
            ))}
          </ul>
        </section>
      )}
      <p className="text-sm text-muted-fg">
        Making this plan only read from the server. Mail that arrives after now belongs to the next backup.
      </p>
      <CommandsLine commands={commands} />
    </section>
  )
}
