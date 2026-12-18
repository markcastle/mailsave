import { EmptyState } from '../components/EmptyState'
import { PageHeader } from '../components/PageHeader'

interface NotBuiltYetProps {
  title: string
  summary: string
  empty: string
  what: string
}

/**
 * A screen whose feature is not built yet. It says so plainly instead of
 * showing invented examples.
 */
export function NotBuiltYet({ title, summary, empty, what }: NotBuiltYetProps) {
  return (
    <>
      <PageHeader title={title} summary={summary} />
      <EmptyState title={empty}>
        <p>{what}</p>
        <p>This part of MailSave is not built yet.</p>
      </EmptyState>
    </>
  )
}

/** Accounts: not built yet. */
export function Accounts() {
  return (
    <NotBuiltYet
      title="Accounts"
      summary="The mail accounts MailSave can read from and write to."
      empty="No accounts yet"
      what="Here you will add IMAP accounts, test the connection, and see each account's security profile. Passwords will be kept in your system keychain, never in a file."
    />
  )
}

/** Archives: not built yet. */
export function Archives() {
  return (
    <NotBuiltYet
      title="Archives"
      summary="Folders on your disk where MailSave keeps copies of your mail."
      empty="No archives yet"
      what="Here you will create or open an archive, see which accounts and folders it holds, and check that every stored message is intact."
    />
  )
}

/** Jobs: not built yet. */
export function Jobs() {
  return (
    <NotBuiltYet
      title="Jobs"
      summary="Backups, restores and migrations: running, queued and finished."
      empty="No jobs yet"
      what="Here you will follow each job with real message counts, pause or resume it, and read its report."
    />
  )
}
