import type { CommandReport, MappingConflict, PlannedRestoreFolder, RestorePlan } from '../../api'
import { Notice } from '../../components/Notice'
import { CommandsLine } from '../accounts/ConnectionTest'
import { ProfileBadge } from '../accounts/ProfileBadge'
import { formatBytes, messages } from '../accounts/format'

/** How a folder got its destination, in words. */
function mappedByText(folder: PlannedRestoreFolder): string {
  switch (folder.mappedBy) {
    case 'explicit':
      return 'by your rule'
    case 'parent_rule':
      return 'by your rule for the folder above it'
    case 'role':
      return "the destination's folder of this kind"
    case 'inbox':
      return 'the inbox'
    case 'root':
      return 'under the new folder'
    default:
      return 'same name'
  }
}

/**
 * A mapping conflict in the window's words. The engine's own sentence
 * names the command line's option, so the kinds the window knows are said
 * here; a kind it does not know yet falls back to the engine's sentence.
 */
export function conflictText(conflict: MappingConflict): string {
  const names = conflict.folders.map((name) => `"${name}"`).join(' and ')
  switch (conflict.kind) {
    case 'two_into_one':
      return `${names} would both go to the same destination folder. MailSave does not merge folders by itself.`
    case 'look_alike':
      return `${names}: the destination already has, or would get, a folder whose name differs only in capital letters or spelling.`
    case 'name_contains_delimiter':
      return `${names}: part of the name contains the character the destination uses to separate folders.`
    case 'hierarchy_not_representable':
      return `${names}: the destination cannot hold folders inside folders.`
    case 'destination_not_selectable':
      return `${names}: the destination folder exists but cannot hold messages.`
    case 'parent_cannot_hold_folders':
      return `${names}: the folder above it at the destination cannot hold other folders.`
    case 'name_not_readable':
      return `${names}: the archived name cannot be read as text.`
    case 'invalid_name':
      return `${names}: the destination does not allow this name.`
    case 'unknown_source':
      return `${names}: a folder rule names a folder that is not there.`
    default:
      return conflict.message
  }
}

/**
 * A restore's plan for review before anything is created or added: where
 * each folder goes, how much would be added (an upper bound, labelled),
 * what is already there, every mapping that needs a decision (A24) and
 * every warning. A weak security profile is shown first (SEC-5).
 */
export function RestorePlanReview({ plan, commands }: { plan: RestorePlan; commands: CommandReport | null }) {
  const estimate = plan.estimate
  const security = plan.warnings.filter((warning) => warning.code === 'weak_security')
  const others = plan.warnings.filter((warning) => warning.code !== 'weak_security')
  return (
    <section aria-label="Restore plan" className="flex flex-col gap-4">
      {security.map((warning) => (
        <Notice key={warning.code} tone="danger" role="alert" title="The destination uses a weak security profile">
          <p>{warning.message}</p>
        </Notice>
      ))}
      {plan.conflicts.length > 0 && (
        <Notice
          tone="danger"
          role="alert"
          title={`${plan.conflicts.length} folder ${plan.conflicts.length === 1 ? 'mapping needs' : 'mappings need'} your decision`}
        >
          <ul className="list-disc pl-5">
            {plan.conflicts.map((conflict) => (
              <li key={`${conflict.kind}-${conflict.folders.join('/')}`}>{conflictText(conflict)}</li>
            ))}
          </ul>
          <p>Go back and add a folder rule for each of these folders. Nothing is restored until then.</p>
        </Notice>
      )}
      <dl className="grid grid-cols-[max-content_1fr] gap-x-4 gap-y-1 text-sm">
        <dt className="text-muted-fg">From</dt>
        <dd className="break-all text-fg">
          {plan.source.name} ({plan.source.username} at {plan.source.host}), in {plan.archivePath}
        </dd>
        <dt className="text-muted-fg">Into</dt>
        <dd className="text-fg">
          {plan.destination.name} ({plan.destination.username} at {plan.destination.host}:{plan.destination.port})
        </dd>
        <dt className="text-muted-fg">Security</dt>
        <dd className="text-fg">
          <ProfileBadge profile={plan.destination.securityProfile} />
        </dd>
        <dt className="text-muted-fg">To add</dt>
        <dd className="text-fg">
          At most {messages(estimate.messagesToAddAtMost)} of {messages(estimate.messagesInScope)} in scope, about{' '}
          {formatBytes(estimate.bytesInScope)} in all (an estimate: each message is looked for at the destination first)
        </dd>
        <dt className="text-muted-fg">Already restored</dt>
        <dd className="text-fg">{messages(estimate.alreadyRestored)}</dd>
        <dt className="text-muted-fg">Folders to create</dt>
        <dd className="text-fg">{estimate.foldersToCreate}</dd>
        <dt className="text-muted-fg">Checking</dt>
        <dd className="text-fg">{plan.verificationTarget}</dd>
      </dl>
      {estimate.overLimit > 0 && (
        <Notice tone="warning">
          <p>
            {messages(estimate.overLimit)} are larger than the destination accepts or than MailSave handles (
            {formatBytes(plan.appendLimit ?? plan.maxMessageBytes)}) and would be reported as not added.
          </p>
        </Notice>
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
          <caption className="sr-only">Where each folder would go</caption>
          <thead className="border-b border-line text-muted-fg">
            <tr>
              <th scope="col" className="px-3 py-2 font-medium">Archived folder</th>
              <th scope="col" className="px-3 py-2 font-medium">Goes to</th>
              <th scope="col" className="px-3 py-2 text-right font-medium">Messages</th>
              <th scope="col" className="px-3 py-2 text-right font-medium">Already restored</th>
              <th scope="col" className="px-3 py-2 text-right font-medium">There now</th>
            </tr>
          </thead>
          <tbody className="divide-y divide-line">
            {plan.folders.map((folder) => (
              <tr key={folder.sourceWireNameHex}>
                <th scope="row" className="px-3 py-2 font-medium text-fg">
                  {folder.sourceDisplayName}
                </th>
                <td className="px-3 py-2">
                  {folder.destinationDisplayName}
                  <span className="block text-muted-fg">
                    {folder.destinationExists ? 'exists' : 'would be created'}, {mappedByText(folder)}
                  </span>
                </td>
                <td className="px-3 py-2 text-right">{folder.messages}</td>
                <td className="px-3 py-2 text-right">{folder.alreadyRestored}</td>
                <td className="px-3 py-2 text-right">{folder.destinationMessages}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      {plan.unselectedFolders.length > 0 && (
        <section aria-label="Folders left out" className="text-sm">
          <h3 className="font-semibold text-fg">Left out</h3>
          <ul className="mt-1 list-disc pl-5">
            {plan.unselectedFolders.map((folder) => (
              <li key={folder.displayName}>
                {folder.displayName} ({messages(folder.messages)}): {folder.reason}
              </li>
            ))}
          </ul>
        </section>
      )}
      <p className="text-sm text-muted-fg">
        Making this plan created and added nothing. A restore never deletes or overwrites anything at the destination.
        An archive is not a snapshot of one moment: each message has the marks it had when it was last backed up.
      </p>
      {commands && <CommandsLine commands={commands} />}
    </section>
  )
}
