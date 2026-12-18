//! Point 4: memory use for a large literal on APPEND and on FETCH, one operation per process
//! so that the peak RSS (VmHWM) belongs to that operation alone.
//!
//! Usage:
//!   large setup <MiB>                      append one message of that size to folder SpikeLarge<MiB>
//!   large async-imap fetch <MiB>
//!   large async-imap append <MiB>
//!   large imap-next fetch <MiB> [max_response_size_MiB]
//!   large imap-next append <MiB>

use async_imap::Client;
use futures::TryStreamExt;
use imap_next::client::Options;
use imap_next::imap_types::{command::CommandBody, fetch::MessageDataItem, fetch::MessageDataItemName, response::Data};
use spike_imap_client::{PASS, USER, mem_kib, msgs, next_driver::NextConn, sha};
use std::time::Instant;
use tokio::net::TcpStream;

fn report(label: &str, before: (u64, u64), t: Instant) {
    let after = mem_kib();
    println!(
        "{label}: peak RSS before op {} MiB, after op {} MiB (delta {} MiB), RSS now {} MiB, {:.2}s",
        before.0 / 1024,
        after.0 / 1024,
        (after.0 - before.0) / 1024,
        after.1 / 1024,
        t.elapsed().as_secs_f64()
    );
}

async fn async_session() -> anyhow::Result<async_imap::Session<TcpStream>> {
    let mut c = Client::new(TcpStream::connect(spike_imap_client::DOVECOT_ADDR).await?);
    c.read_response().await?;
    Ok(c.login(USER, PASS).await.map_err(|(e, _)| e)?)
}

async fn next_conn(max: Option<u32>) -> anyhow::Result<NextConn<TcpStream>> {
    let mut o = Options::default();
    if let Some(m) = max {
        o.max_response_size = m;
    }
    let (mut c, _) = NextConn::connect(TcpStream::connect(spike_imap_client::DOVECOT_ADDR).await?, o).await?;
    c.run(CommandBody::login(USER, PASS).unwrap()).await?;
    Ok(c)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let lib = a[1].as_str();
    if lib == "setup" {
        let mib: usize = a[2].parse()?;
        let mut s = async_session().await?;
        let folder = format!("SpikeLarge{mib}");
        let _ = s.create(&folder).await;
        let m = msgs::large(mib << 20);
        s.append(&folder, None, None, &m).await?;
        println!("setup: appended {} bytes ({}) to {folder}", m.len(), sha(&m));
        return Ok(());
    }
    let op = a[2].as_str();
    let mib: usize = a[3].parse()?;
    let folder = format!("SpikeLarge{mib}");
    match (lib, op) {
        ("async-imap", "fetch") => {
            let mut s = async_session().await?;
            s.examine(&folder).await?;
            let before = mem_kib();
            let t = Instant::now();
            let f: Vec<_> = s.uid_fetch("1", "(UID BODY.PEEK[])").await?.try_collect().await?;
            let body = f[0].body().unwrap_or_default();
            println!("async-imap fetched {} bytes ({})", body.len(), sha(body));
            report("async-imap fetch", before, t);
        }
        ("async-imap", "append") => {
            let mut s = async_session().await?;
            let m = msgs::large(mib << 20);
            let before = mem_kib();
            let t = Instant::now();
            s.append(&folder, None, None, &m).await?;
            report(
                "async-imap append (message buffer already allocated by caller)",
                before,
                t,
            );
        }
        ("imap-next", "fetch") => {
            let max = a.get(4).map(|m| m.parse::<u32>().unwrap() << 20);
            let mut c = next_conn(max).await?;
            c.run(CommandBody::examine(folder.as_str()).unwrap()).await?;
            let before = mem_kib();
            let t = Instant::now();
            let items = vec![
                MessageDataItemName::Uid,
                MessageDataItemName::BodyExt {
                    section: None,
                    partial: None,
                    peek: true,
                },
            ];
            let o = c.run(CommandBody::fetch("1", items, true).unwrap()).await?;
            for d in &o.data {
                if let Data::Fetch { items, .. } = d {
                    for i in items.as_ref() {
                        if let MessageDataItem::BodyExt { data, .. } = i {
                            let b: &[u8] = data.0.as_ref().map(|s| s.as_ref()).unwrap_or_default();
                            println!("imap-next fetched {} bytes ({})", b.len(), sha(b));
                        }
                    }
                }
            }
            println!(
                "malformed/errors: {:?}",
                o.malformed.iter().map(|m| &m[..m.len().min(120)]).collect::<Vec<_>>()
            );
            println!(
                "tagged: {:?}",
                o.tagged
                    .as_ref()
                    .map(|t| (t.body.kind, t.body.text.inner().to_string()))
            );
            report(
                &format!("imap-next fetch (max_response_size {:?} MiB)", max.map(|m| m >> 20)),
                before,
                t,
            );
            let n = c.run(CommandBody::Noop).await?;
            println!("NOOP afterwards: {:?}", n.tagged.map(|t| t.body.kind));
        }
        ("imap-next", "append") => {
            let mut c = next_conn(None).await?;
            let m = msgs::large(mib << 20);
            let before = mem_kib();
            let t = Instant::now();
            let o = c
                .run(CommandBody::append(folder.as_str(), vec![], None, m.as_slice()).unwrap())
                .await?;
            println!(
                "tagged: {:?}",
                o.tagged.as_ref().map(|t| (t.body.kind, t.body.code.clone()))
            );
            report(
                "imap-next append (message buffer already allocated by caller)",
                before,
                t,
            );
        }
        _ => anyhow::bail!("bad args"),
    }
    Ok(())
}
