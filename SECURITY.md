# Security

MailSave handles private email and the passwords that open it, so security reports are taken seriously.

## Reporting a problem

Please do not open a public issue for a security problem.

Use GitHub's private reporting instead: on the repository page choose **Security**, then **Report a vulnerability**. Say what you found, how to reproduce it, and which version you used. Never include real mail or real passwords in a report.

You will get an answer as soon as the report has been read. MailSave is maintained by a small team, so there is no promised response time yet.

## What MailSave promises

- Passwords and tokens are kept in the operating system's credential store, or only in memory for the session. Never in a plain file.
- Secrets do not appear in logs, databases, reports or command-line arguments.
- Certificates are checked. A weaker connection is used only for an account you have explicitly marked, and the app shows that it is weaker.
- Email is treated as inert bytes. MailSave does not render HTML, load remote content or open attachments.
- Updates are signed, and an update that does not verify is refused.
- No telemetry. The only connection MailSave makes besides your mail servers and sign-in pages is the update check against GitHub Releases, which you can turn off.

The full model, including what MailSave cannot protect against, is in section 13 of [docs/SPECIFICATION.md](docs/SPECIFICATION.md).

## What is not protected yet

- Archives are not encrypted by MailSave. Keep them on an encrypted disk.
- Installers are not yet signed for Windows or notarised for macOS, so the operating system warns on first run.
