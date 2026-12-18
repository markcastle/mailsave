//! Point 5: run one quirks transcript against one library and print what happened.
//!
//! Usage: quirk <async-imap|imap-next> <transcript.imap>
//!
//! For each transcript the client logs in, runs the scenario command (FETCH, LIST or
//! NAMESPACE), then sends a NOOP that must be answered by a tagged OK. The NOOP shows whether
//! the session is still usable after the odd response.

use async_imap::imap_proto::Response;
use futures::StreamExt;
use imap_next::client::Options;
use imap_next::imap_types::{
    command::CommandBody,
    fetch::{MessageDataItem, MessageDataItemName},
    response::Data,
};
use spike_imap_client::{diff, fake_server, mem_kib, next_driver::NextConn};
use tokio::net::TcpStream;

fn trunc(s: String) -> String {
    if s.len() > 300 { format!("{}...", &s[..300]) } else { s }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let (lib, path) = (a[1].as_str(), a[2].as_str());
    let text = std::fs::read_to_string(path)?;
    let expect = text
        .lines()
        .find_map(|l| l.strip_prefix("# expect-body: "))
        .map(fake_server::unescape);
    let (scenario, steps) = fake_server::parse(&text);
    let port = fake_server::serve_once(steps).await;
    let addr = format!("127.0.0.1:{port}");
    let before = mem_kib();
    println!("[{lib}] {} (scenario {scenario})", path.rsplit('/').next().unwrap());

    match lib {
        "async-imap" => {
            let mut c = async_imap::Client::new(TcpStream::connect(&addr).await?);
            println!(
                "  greeting: {:?}",
                c.read_response().await.map(|r| r.map(|r| format!("{:?}", r.parsed())))
            );
            if scenario == "xoauth2" {
                struct X;
                impl async_imap::Authenticator for X {
                    type Response = Vec<u8>;
                    fn process(&mut self, _: &[u8]) -> Vec<u8> {
                        b"user=spike@example.test\x01auth=Bearer synthetic-token\x01\x01".to_vec()
                    }
                }
                match c.authenticate("XOAUTH2", X).await {
                    Ok(mut s) => {
                        println!("  AUTHENTICATE XOAUTH2: Ok");
                        let strict = s.run_command_and_check_ok("NOOP").await;
                        println!(
                            "  follow-up NOOP (run_command_and_check_ok): {:?}",
                            strict.map_err(|e| e.to_string())
                        );
                    }
                    Err((e, _)) => println!("  AUTHENTICATE XOAUTH2: Err({e})"),
                }
                return Ok(());
            }
            let mut s = match c.login("spike", "spike-pass").await {
                Ok(s) => s,
                Err((e, _)) => {
                    println!("  LOGIN: Err({e})");
                    return Ok(());
                }
            };
            match scenario.as_str() {
                "fetch" => match s.examine("INBOX").await {
                    Err(e) => println!("  EXAMINE: Err({e})"),
                    Ok(_) => match s
                        .uid_fetch("1", "(UID FLAGS INTERNALDATE RFC822.SIZE BODY.PEEK[])")
                        .await
                    {
                        Err(e) => println!("  UID FETCH: Err({e})"),
                        Ok(mut st) => {
                            while let Some(item) = st.next().await {
                                match item {
                                    Ok(f) => {
                                        let flags: Vec<_> = f.flags().map(|x| format!("{x:?}")).collect();
                                        println!(
                                            "  FETCH item: uid={:?} size={:?} date={:?} flags={flags:?}",
                                            f.uid,
                                            f.size,
                                            f.internal_date()
                                        );
                                        let body = f.body().unwrap_or_default();
                                        match &expect {
                                            Some(e) => println!("  body vs expected: {}", diff(e, body)),
                                            None => println!("  body: {:?}", f.body().map(|b| b.len())),
                                        }
                                    }
                                    Err(e) => println!("  FETCH item: Err({})", trunc(e.to_string())),
                                }
                            }
                        }
                    },
                },
                "list" => match s.list(Some(""), Some("*")).await {
                    Err(e) => println!("  LIST: Err({e})"),
                    Ok(mut st) => {
                        while let Some(item) = st.next().await {
                            match item {
                                Ok(n) => println!(
                                    "  LIST item: name={:?} bytes=\"{}\" delim={:?} attrs={:?}",
                                    n.name(),
                                    n.name().as_bytes().escape_ascii(),
                                    n.delimiter(),
                                    n.attributes()
                                ),
                                Err(e) => println!("  LIST item: Err({})", trunc(e.to_string())),
                            }
                        }
                    }
                },
                "append" => {
                    use tokio::io::AsyncWriteExt;
                    let msg = b"Subject: q\r\n\r\nbody";
                    let id = s
                        .run_command(format!("APPEND INBOX (\\Seen) {{{}}}", msg.len()))
                        .await?;
                    let mut sent = false;
                    loop {
                        match s.read_response().await {
                            Ok(Some(r)) => {
                                println!("  response: {}", trunc(format!("{:?}", r.parsed())));
                                if matches!(r.parsed(), Response::Continue { .. }) && !sent {
                                    let w = s.get_mut();
                                    w.write_all(msg).await?;
                                    w.write_all(b"\r\n").await?;
                                    w.flush().await?;
                                    sent = true;
                                }
                                if matches!(r.parsed(), Response::Done { tag, .. } if *tag == id) {
                                    break;
                                }
                            }
                            Ok(None) => {
                                println!("  response: end of stream");
                                break;
                            }
                            Err(e) => {
                                println!("  response: Err({})", trunc(e.to_string()));
                                break;
                            }
                        }
                    }
                }
                "namespace" => {
                    let id = s.run_command("NAMESPACE").await?;
                    loop {
                        match s.read_response().await {
                            Ok(Some(r)) => {
                                println!("  response: {:?}", r.parsed());
                                if matches!(r.parsed(), Response::Done { tag, .. } if *tag == id) {
                                    break;
                                }
                            }
                            Ok(None) => {
                                println!("  response: end of stream");
                                break;
                            }
                            Err(e) => {
                                println!("  response: Err({})", trunc(e.to_string()));
                                break;
                            }
                        }
                    }
                }
                _ => unreachable!(),
            }
            // `Session::noop` treats end of stream as success, so use the strict check.
            let strict = s.run_command_and_check_ok("NOOP").await;
            println!(
                "  follow-up NOOP (run_command_and_check_ok): {:?}",
                strict.map_err(|e| e.to_string())
            );
        }
        "imap-next" => {
            let mut o = Options::default();
            o.max_response_size = 64 << 20; // what MailSave would set: a bounded literal size
            o.crlf_relaxed = std::env::var("CRLF_RELAXED").is_ok();
            if o.crlf_relaxed {
                println!("  (crlf_relaxed = true)");
            }
            let (mut c, g) = match NextConn::connect(TcpStream::connect(&addr).await?, o).await {
                Ok(x) => x,
                Err(e) => {
                    println!("  greeting: Err({e})");
                    return Ok(());
                }
            };
            println!("  greeting: {:?} {:?}", g.kind, g.code);
            if scenario == "xoauth2" {
                use imap_next::client::Event;
                use imap_next::imap_types::{
                    auth::{AuthMechanism, AuthenticateData},
                    command::Command,
                };
                c.client
                    .enqueue_command(Command::new("X1", CommandBody::authenticate(AuthMechanism::XOAuth2)).unwrap());
                loop {
                    match c.next_event().await? {
                        Ok(Event::AuthenticateContinuationRequestReceived { .. }) => {
                            let d = b"user=spike@example.test\x01auth=Bearer synthetic-token\x01\x01".to_vec();
                            c.client.set_authenticate_data(AuthenticateData::r#continue(d)).unwrap();
                        }
                        Ok(Event::AuthenticateStatusReceived { status, .. }) => {
                            println!("  AUTHENTICATE XOAUTH2: {status:?}");
                            break;
                        }
                        Ok(_) => {}
                        Err(e) => anyhow::bail!(e),
                    }
                }
                let n = c.run(CommandBody::Noop).await;
                println!(
                    "  follow-up NOOP: {:?}",
                    n.map(|o| o.tagged.map(|t| t.body.kind)).map_err(|e| e.to_string())
                );
                return Ok(());
            }
            let login = c.run(CommandBody::login("spike", "spike-pass").unwrap()).await?;
            println!(
                "  LOGIN: {:?} untagged={:?}",
                login.tagged.map(|t| t.body.kind),
                login
                    .untagged
                    .iter()
                    .map(|u| (u.kind, u.code.clone()))
                    .collect::<Vec<_>>()
            );
            let out = match scenario.as_str() {
                "fetch" => {
                    let e = c.run(CommandBody::examine("INBOX").unwrap()).await?;
                    println!("  EXAMINE: {:?}", e.tagged.map(|t| t.body.kind));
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
                    c.run(CommandBody::fetch(1, items, true).unwrap()).await
                }
                "list" => c.run(CommandBody::list("", "*").unwrap()).await,
                "namespace" => c.run(CommandBody::Namespace).await,
                "append" => {
                    let flags = vec![imap_next::imap_types::flag::Flag::Seen];
                    c.run(CommandBody::append("INBOX", flags, None, &b"Subject: q\r\n\r\nbody"[..]).unwrap())
                        .await
                }
                _ => unreachable!(),
            };
            match out {
                Err(e) => println!("  command: transport error {e}"),
                Ok(out) => {
                    for d in &out.data {
                        match d {
                            Data::Fetch { items, .. } => {
                                for it in items.as_ref() {
                                    match it {
                                        MessageDataItem::BodyExt { data, .. } => {
                                            let b: &[u8] = data.0.as_ref().map(|s| s.as_ref()).unwrap_or_default();
                                            match &expect {
                                                Some(e) => println!("  body vs expected: {}", diff(e, b)),
                                                None => {
                                                    println!("  body: {:?}", data.0.as_ref().map(|s| s.as_ref().len()))
                                                }
                                            }
                                        }
                                        other => println!("  FETCH item: {other:?}"),
                                    }
                                }
                            }
                            other => println!("  data: {}", trunc(format!("{other:?}"))),
                        }
                    }
                    for u in &out.untagged {
                        println!("  untagged status: {:?} {:?}", u.kind, u.code);
                    }
                    for m in &out.malformed {
                        println!("  MALFORMED (recorded, session continues): {}", trunc(m.clone()));
                    }
                    println!("  tagged: {:?}", out.tagged.map(|t| (t.body.kind, t.body.code)));
                    if let Some(raw) = &out.tagged_unparsed {
                        println!(
                            "  tagged line unparsable, recognised by our tag (driver check): \"{}\"",
                            raw.escape_ascii()
                        );
                    }
                }
            }
            let n = c.run(CommandBody::Noop).await;
            println!(
                "  follow-up NOOP: {:?}",
                n.map(|o| o.tagged.map(|t| t.body.kind)).map_err(|e| e.to_string())
            );
        }
        _ => anyhow::bail!("unknown lib"),
    }
    let after = mem_kib();
    println!(
        "  peak RSS: {} MiB before, {} MiB after",
        before.0 / 1024,
        after.0 / 1024
    );
    Ok(())
}
