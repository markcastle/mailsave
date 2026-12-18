//! imap-next 0.3.4 (imap-codec 2.0.0-alpha.10) against the throwaway Dovecot, driven by our
//! own loop over any `AsyncRead + AsyncWrite` (see `next_driver`).
//!
//! Run: `cargo run --bin imap_next_dovecot`

use imap_next::client::{Event, Options};
use imap_next::imap_types::{
    auth::{AuthMechanism, AuthenticateData},
    command::{Command, CommandBody},
    core::{AString, IString, Literal},
    datetime::DateTime,
    extensions::binary::{Literal8, LiteralOrLiteral8},
    fetch::{MessageDataItem, MessageDataItemName},
    flag::{Flag, FlagFetch},
    mailbox::Mailbox,
    response::{Code, Data, Status, StatusKind},
};
use spike_imap_client::next_driver::{NextConn, Outcome};
use spike_imap_client::{PASS, USER, diff, msgs, sha, transport};
use std::pin::Pin;

type C = NextConn<Pin<Box<dyn transport::Conn>>>;

fn options(kind: transport::Kind) -> Options {
    let mut o = Options::default();
    o.discard_greeting = kind.greeting_consumed();
    o
}

async fn open(kind: transport::Kind) -> anyhow::Result<C> {
    let stream = transport::connect(kind).await?;
    let mut c = if kind.greeting_consumed() {
        // The caller already read the greeting before STARTTLS.
        NextConn::without_greeting(stream, options(kind))
    } else {
        NextConn::connect(stream, options(kind)).await?.0
    };
    let o = c.run(CommandBody::login(USER, PASS).unwrap()).await?;
    anyhow::ensure!(ok(&o), "login failed: {o:?}");
    Ok(c)
}

fn ok(o: &Outcome) -> bool {
    o.tagged.as_ref().is_some_and(|t| t.body.kind == StatusKind::Ok)
}

fn tagged(o: &Outcome) -> String {
    match &o.tagged {
        Some(t) => format!(
            "{:?} code={:?} text={:?}",
            t.body.kind,
            t.body.code,
            t.body.text.inner()
        ),
        None => "no tagged response".into(),
    }
}

fn date() -> DateTime {
    let d = chrono::DateTime::parse_from_rfc3339("2020-02-01T12:34:56+01:00").unwrap();
    DateTime::try_from(d).unwrap()
}

fn flags() -> Vec<Flag<'static>> {
    vec![Flag::Flagged, Flag::Answered, Flag::try_from("$SpikeKeyword").unwrap()]
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    println!("== imap-next 0.3.4 / imap-codec 2.0.0-alpha.10 / imap-types 2.0.0-alpha.8");

    println!("\n-- transports (LOGIN, CAPABILITY, LOGOUT over each)");
    for kind in transport::Kind::all() {
        let r: anyhow::Result<usize> = async {
            let mut c = open(kind).await?;
            let o = c.run(CommandBody::Capability).await?;
            let n = o
                .data
                .iter()
                .map(|d| {
                    if let Data::Capability(v) = d {
                        v.as_ref().len()
                    } else {
                        0
                    }
                })
                .sum();
            c.run(CommandBody::Logout).await?;
            Ok(n)
        }
        .await;
        println!(
            "  {}: {:?}",
            transport::describe(kind),
            r.map(|n| format!("OK, {n} capabilities"))
        );
    }

    println!("\n-- AUTHENTICATE PLAIN (challenge/response, no SASL-IR)");
    {
        let stream = transport::connect(transport::Kind::Plain).await?;
        let (mut c, _) = NextConn::connect(stream, Options::default()).await?;
        let cmd = Command::new("A1", CommandBody::authenticate(AuthMechanism::Plain)).unwrap();
        c.client.enqueue_command(cmd);
        loop {
            match c.next_event().await? {
                Ok(Event::AuthenticateContinuationRequestReceived { .. }) => {
                    let data = format!("\0{USER}\0{PASS}").into_bytes();
                    c.client
                        .set_authenticate_data(AuthenticateData::r#continue(data))
                        .unwrap();
                }
                Ok(Event::AuthenticateStatusReceived { status, .. }) => {
                    let s = match status {
                        Status::Tagged(t) => format!("{:?} {:?}", t.body.kind, t.body.text.inner()),
                        other => format!("{other:?}"),
                    };
                    println!("  AUTHENTICATE PLAIN: {s}");
                    break;
                }
                Ok(_) => {}
                Err(e) => anyhow::bail!(e),
            }
        }
    }

    let mut c = open(transport::Kind::Plain).await?;
    println!("\n-- NAMESPACE");
    let o = c.run(CommandBody::Namespace).await?;
    println!("  data={:?}\n  tagged={}", o.data, tagged(&o));
    println!("\n-- LIST \"\" \"*\" (no LIST-EXTENDED in this version, so no `(SPECIAL-USE)` selector)");
    let o = c.run(CommandBody::list("", "*").unwrap()).await?;
    for d in &o.data {
        if let Data::List {
            items,
            delimiter,
            mailbox,
        } = d
        {
            println!("    {mailbox:?} delim={delimiter:?} attrs={items:?}");
        }
    }

    let folder = format!("SpikeNext{}", std::process::id());
    let o = c.run(CommandBody::create(folder.as_str()).unwrap()).await?;
    println!("\n-- CREATE {folder}: {}", tagged(&o));
    let o = c.run(CommandBody::create("Spike-&AOk-t&AOk-x").unwrap()).await?;
    println!("-- CREATE \"Spike-&AOk-t&AOk-x\" (hand-encoded mUTF-7): {}", tagged(&o));
    let r = CommandBody::create("Spike-Café");
    println!(
        "-- CommandBody::create(\"Spike-Café\") (raw UTF-8): {:?}",
        r.as_ref().map(|_| "accepted by imap-types")
    );
    let raw = Mailbox::from(AString::String(IString::Literal(
        Literal::try_from(&b"Spike-Caf\xe9"[..]).unwrap(),
    )));
    let o = c.run(CommandBody::Create { mailbox: raw }).await?;
    println!("-- CREATE raw 8-bit bytes as a literal: {}", tagged(&o));

    println!("\n-- APPEND (flags + INTERNALDATE); tagged response code read directly");
    let corpus = msgs::corpus();
    let mut uids = Vec::new();
    for m in &corpus {
        let body = match CommandBody::append(folder.as_str(), flags(), Some(date()), m.bytes.as_slice()) {
            Ok(b) => b,
            Err(e) => {
                println!("  {:<18} -> imap-types refused to build APPEND: {e:?}", m.name);
                // Retry with literal8 (RFC 3516 BINARY, Dovecot advertises it).
                let lit8 = Literal8 {
                    data: m.bytes.clone().into(),
                    mode: imap_next::imap_types::core::LiteralMode::Sync,
                };
                let body = CommandBody::Append {
                    mailbox: Mailbox::try_from(folder.as_str()).unwrap(),
                    flags: flags(),
                    date: Some(date()),
                    message: LiteralOrLiteral8::Literal8(lit8),
                };
                let o = c.run(body).await?;
                println!("  {:<18} -> APPEND with literal8 ~{{n}}: {}", m.name, tagged(&o));
                uids.push((m, appenduid(&o)));
                continue;
            }
        };
        let o = c.run(body).await?;
        println!("  {:<18} -> {}", m.name, tagged(&o));
        uids.push((m, appenduid(&o)));
    }

    println!("\n-- EXAMINE + UID FETCH (UID FLAGS INTERNALDATE RFC822.SIZE BODY.PEEK[])");
    let o = c.run(CommandBody::examine(folder.as_str()).unwrap()).await?;
    println!("  EXAMINE: {}", tagged(&o));
    for (m, uid) in &uids {
        let Some(uid) = uid else { continue };
        let items = vec![
            MessageDataItemName::Uid,
            MessageDataItemName::Flags,
            MessageDataItemName::InternalDate,
            MessageDataItemName::Rfc822Size,
            MessageDataItemName::BodyExt {
                section: None,
                partial: None,
                peek: true,
            },
        ];
        let o = c.run(CommandBody::fetch(*uid, items, true).unwrap()).await?;
        if !o.malformed.is_empty() {
            println!("  {:<18} MALFORMED: {:?}", m.name, o.malformed);
        }
        for d in &o.data {
            let Data::Fetch { items, .. } = d else { continue };
            let mut body: &[u8] = &[];
            let mut info = Vec::new();
            for it in items.as_ref() {
                match it {
                    MessageDataItem::BodyExt { data, .. } => {
                        body = data.0.as_ref().map(|s| s.as_ref()).unwrap_or_default();
                    }
                    MessageDataItem::InternalDate(dt) => info.push(format!("date={}", dt.as_ref().to_rfc3339())),
                    MessageDataItem::Rfc822Size(n) => info.push(format!("size={n}")),
                    MessageDataItem::Flags(f) => info.push(format!("flags={f:?}")),
                    MessageDataItem::Uid(u) => info.push(format!("uid={u}")),
                    _ => {}
                }
            }
            println!(
                "  {:<18} {} fetched_len={}\n  {:<18} bytes: {} (sent {} got {})",
                m.name,
                info.join(" "),
                body.len(),
                "",
                diff(&m.bytes, body),
                sha(&m.bytes),
                sha(body)
            );
        }
    }

    println!("\n-- \\Seen after BODY.PEEK[]");
    let o = c
        .run(CommandBody::fetch("1:*", vec![MessageDataItemName::Uid, MessageDataItemName::Flags], true).unwrap())
        .await?;
    for d in &o.data {
        if let Data::Fetch { items, .. } = d {
            let seen = items
                .as_ref()
                .iter()
                .any(|i| matches!(i, MessageDataItem::Flags(f) if f.contains(&FlagFetch::Flag(Flag::Seen))));
            let uid = items.as_ref().iter().find_map(|i| {
                if let MessageDataItem::Uid(u) = i {
                    Some(*u)
                } else {
                    None
                }
            });
            println!("  uid={uid:?} seen={seen}");
        }
    }
    c.run(CommandBody::Logout).await?;
    Ok(())
}

fn appenduid(o: &Outcome) -> Option<std::num::NonZeroU32> {
    match o.tagged.as_ref()?.body.code.as_ref()? {
        Code::AppendUid { uid, .. } => Some(*uid),
        _ => None,
    }
}
