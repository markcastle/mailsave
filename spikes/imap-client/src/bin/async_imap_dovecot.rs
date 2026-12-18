//! async-imap 0.12.0 against the throwaway Dovecot.
//!
//! Points 1, 2, 3 and 6 of the spike: APPENDUID, exact bytes, flags and INTERNALDATE,
//! transports, CAPABILITY / NAMESPACE / LIST (SPECIAL-USE), AUTHENTICATE PLAIN.
//!
//! Run: `cargo run --bin async_imap_dovecot`

use async_imap::imap_proto::{Response, ResponseCode, rfc4315::UidSetMember};
use async_imap::{Client, Session};
use futures::TryStreamExt;
use spike_imap_client::{PASS, USER, diff, msgs, sha, transport};
use std::pin::Pin;
use tokio::io::AsyncWriteExt;

type S = Pin<Box<dyn transport::Conn>>;

const FLAGS: &str = r"(\Flagged \Answered $SpikeKeyword)";
const DATE: &str = "\"01-Feb-2020 12:34:56 +0100\"";

struct Plain;
impl async_imap::Authenticator for Plain {
    type Response = Vec<u8>;
    fn process(&mut self, _challenge: &[u8]) -> Vec<u8> {
        format!("\0{USER}\0{PASS}").into_bytes()
    }
}

async fn open(kind: transport::Kind, use_authenticate: bool) -> anyhow::Result<Session<S>> {
    let stream = transport::connect(kind).await?;
    let mut client = Client::new(stream);
    if !kind.greeting_consumed() {
        let _greeting = client.read_response().await?.expect("greeting");
    }
    let session = if use_authenticate {
        client.authenticate("PLAIN", Plain).await.map_err(|(e, _)| e)?
    } else {
        client.login(USER, PASS).await.map_err(|(e, _)| e)?
    };
    Ok(session)
}

/// APPEND through the public low-level API so the tagged response code can be read.
/// Returns (UIDVALIDITY, UID) from `[APPENDUID ...]` or the tagged text on failure.
async fn raw_append(
    session: &mut Session<S>,
    mailbox: &str,
    flags: &str,
    date: &str,
    bytes: &[u8],
) -> anyhow::Result<Result<Option<(u32, u32)>, String>> {
    // MailSave would encode the mailbox itself (IM-5); here the name is a plain atom.
    let id = session
        .run_command(format!("APPEND \"{mailbox}\" {flags} {date} {{{}}}", bytes.len()))
        .await?;
    loop {
        let r = session
            .read_response()
            .await?
            .ok_or_else(|| anyhow::anyhow!("closed"))?;
        match r.parsed() {
            Response::Continue { .. } => break,
            Response::Done { tag, status, outcome } if *tag == id => {
                return Ok(Err(format!("{status:?} {:?} {:?}", outcome.code, outcome.information)));
            }
            _ => {}
        }
    }
    let w = session.get_mut();
    w.write_all(bytes).await?;
    w.write_all(b"\r\n").await?;
    w.flush().await?;
    loop {
        let r = session
            .read_response()
            .await?
            .ok_or_else(|| anyhow::anyhow!("closed"))?;
        if let Response::Done { tag, status, outcome } = r.parsed() {
            if *tag != id {
                continue;
            }
            if !matches!(status, async_imap::imap_proto::Status::Ok) {
                return Ok(Err(format!("{status:?} {:?} {:?}", outcome.code, outcome.information)));
            }
            return Ok(Ok(match &outcome.code {
                Some(ResponseCode::AppendUid(v, set)) => match set.as_slice() {
                    [UidSetMember::Uid(u)] => Some((*v, *u)),
                    other => panic!("unexpected uid set {other:?}"),
                },
                _ => None,
            }));
        }
    }
}

/// Send a raw command and print every parsed response, for NAMESPACE and LIST extensions.
async fn raw_show(session: &mut Session<S>, cmd: &str) -> anyhow::Result<()> {
    let id = session.run_command(cmd).await?;
    loop {
        let r = session
            .read_response()
            .await?
            .ok_or_else(|| anyhow::anyhow!("closed"))?;
        println!("    {:?}", r.parsed());
        if let Response::Done { tag, .. } = r.parsed() {
            if *tag == id {
                return Ok(());
            }
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    println!("== async-imap 0.12.0 (imap-proto 0.17.0), runtime-tokio");

    println!("\n-- transports (LOGIN, CAPABILITY, LOGOUT over each)");
    for kind in transport::Kind::all() {
        match open(kind, false).await {
            Ok(mut s) => {
                let caps = s.capabilities().await?;
                println!(
                    "  {}: OK, {} capabilities, UIDPLUS={}",
                    transport::describe(kind),
                    caps.iter().count(),
                    caps.has_str("UIDPLUS")
                );
                s.logout().await?;
            }
            Err(e) => println!("  {}: FAILED {e}", transport::describe(kind)),
        }
    }

    println!("\n-- AUTHENTICATE PLAIN");
    match open(transport::Kind::Plain, true).await {
        Ok(mut s) => {
            println!("  AUTHENTICATE PLAIN: OK");
            s.logout().await?;
        }
        Err(e) => println!("  AUTHENTICATE PLAIN: FAILED {e}"),
    }

    let mut s = open(transport::Kind::Plain, false).await?;
    let caps = s.capabilities().await?;
    let mut names: Vec<String> = caps.iter().map(|c| format!("{c:?}")).collect();
    names.sort();
    println!("\n-- CAPABILITY after login: {}", names.join(" "));
    println!("\n-- NAMESPACE (no typed API; raw command)");
    if let Err(e) = raw_show(&mut s, "NAMESPACE").await {
        println!("    NAMESPACE response failed to parse: {e}");
        let after = s.noop().await;
        println!("    NOOP on the same session afterwards: {after:?}");
        println!("    reconnecting");
        s = open(transport::Kind::Plain, false).await?;
    }
    println!("\n-- LIST \"\" \"*\" (typed API)");
    {
        let list: Vec<_> = s.list(Some(""), Some("*")).await?.try_collect().await?;
        for n in &list {
            println!(
                "    {:?} delim={:?} attrs={:?}",
                n.name(),
                n.delimiter(),
                n.attributes()
            );
        }
    }
    println!("\n-- LIST (SPECIAL-USE) \"\" \"*\" (raw command)");
    if let Err(e) = raw_show(&mut s, "LIST (SPECIAL-USE) \"\" \"*\"").await {
        println!("    failed: {e}");
        s = open(transport::Kind::Plain, false).await?;
    }

    let folder = format!("SpikeAsync{}", std::process::id());
    s.create(&folder).await?;
    let utf7 = "Spike-&AOk-t&AOk-"; // "Spike-été" in modified UTF-7, encoded by hand
    println!("\n-- CREATE {utf7:?}: {:?}", s.create(utf7).await.map(|_| "OK"));
    println!(
        "-- CREATE raw UTF-8 \"Spike-Café\": {:?}",
        s.create("Spike-Café").await.map(|_| "OK")
    );

    println!("\n-- APPEND via Session::append (flags + INTERNALDATE)");
    let corpus = msgs::corpus();
    for m in &corpus {
        let r = s.append(&folder, Some(FLAGS), Some(DATE), &m.bytes).await;
        println!(
            "  {:<18} -> {:?}",
            m.name,
            r.as_ref().map(|()| "Ok(()) [returns unit: no UID]")
        );
    }
    println!("\n-- APPEND via run_command + read_response + get_mut (raw path)");
    let mut uids = Vec::new();
    for m in &corpus {
        let r = raw_append(&mut s, &folder, FLAGS, DATE, &m.bytes).await?;
        println!("  {:<18} -> {:?}", m.name, r);
        uids.push((m, r.ok().flatten()));
    }

    println!("\n-- EXAMINE + UID FETCH (UID FLAGS INTERNALDATE RFC822.SIZE BODY.PEEK[])");
    let mb = s.examine(&folder).await?;
    println!(
        "  EXAMINE: exists={} uidvalidity={:?} uidnext={:?}",
        mb.exists, mb.uid_validity, mb.uid_next
    );
    for (m, uid) in &uids {
        let Some((_, uid)) = uid else {
            println!("  {:<18} no UID (append failed)", m.name);
            continue;
        };
        let fetched: Vec<_> = s
            .uid_fetch(uid.to_string(), "(UID FLAGS INTERNALDATE RFC822.SIZE BODY.PEEK[])")
            .await?
            .try_collect()
            .await?;
        let f = &fetched[0];
        let body = f.body().unwrap_or_default();
        let flags: Vec<_> = f.flags().map(|x| format!("{x:?}")).collect();
        println!(
            "  {:<18} uid={} size={:?} fetched_len={} date={:?} flags={:?}\n  {:<18} bytes: {} (sent {} got {})",
            m.name,
            uid,
            f.size,
            body.len(),
            f.internal_date().map(|d| d.to_rfc3339()),
            flags,
            "",
            diff(&m.bytes, body),
            sha(&m.bytes),
            sha(body)
        );
    }
    println!("\n-- \\Seen after BODY.PEEK[] (fresh FETCH FLAGS)");
    let all: Vec<_> = s.uid_fetch("1:*", "(UID FLAGS)").await?.try_collect().await?;
    for f in &all {
        let seen = f.flags().any(|x| matches!(x, async_imap::types::Flag::Seen));
        println!("  uid={:?} seen={seen}", f.uid);
    }
    s.logout().await?;
    Ok(())
}
