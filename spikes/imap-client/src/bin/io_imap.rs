//! io-imap 0.12.0 (pimalaya, on imap-codec 2.0.0-alpha.10): the streaming FETCH and APPEND
//! coroutines, found during the spike. Blocking std sockets for brevity; the coroutines are
//! I/O-free, so the same code runs over any async stream.
//!
//! Usage:
//!   io_imap dovecot <MiB>        stream-fetch SpikeLarge<MiB> UID 1 and stream-append a file
//!   io_imap mailbox              EXAMINE a folder whose wire name is already modified UTF-7
//!   io_imap fake <transcript>    stream-fetch UID 1 from a scripted fake server

use io_imap::codec::fragmentizer::Fragmentizer;
use io_imap::coroutine::{ImapCoroutine, ImapCoroutineState, ImapYield};
use io_imap::rfc3501::{
    append::ImapMessageAppendOptions,
    append_stream::{ImapMessageAppendStream, ImapMessageAppendStreamYield},
    examine::{ImapMailboxExamine, ImapMailboxExamineOptions},
    fetch_stream::{ImapMessageFetchStream, ImapMessageFetchStreamOptions, ImapMessageFetchStreamYield},
    greeting::{ImapGreetingGet, ImapGreetingGetOptions},
    login::{ImapLogin, ImapLoginOptions},
    raw::ImapRaw,
};
use io_imap::types::core::TagGenerator;
use sha2::{Digest, Sha256};
use spike_imap_client::{PASS, USER, mem_kib};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::num::NonZeroU32;
use std::time::Instant;

struct Conn {
    s: TcpStream,
    frag: Fragmentizer,
    tags: TagGenerator,
    buf: Vec<u8>,
}

impl Conn {
    fn new(addr: &str) -> Self {
        Self {
            s: TcpStream::connect(addr).unwrap(),
            frag: Fragmentizer::new(64 << 20),
            tags: TagGenerator::new(),
            buf: vec![0; 64 * 1024],
        }
    }

    /// Drive a coroutine that only yields the basic I/O requests.
    fn drive<C: ImapCoroutine<Yield = ImapYield>>(&mut self, mut co: C) -> C::Return {
        let mut tag = String::new();
        let mut arg: Option<Vec<u8>> = None;
        loop {
            match co.resume(&mut self.frag, arg.take().as_deref()) {
                ImapCoroutineState::Yielded(ImapYield::WantsTag) => {
                    tag = self.tags.generate().as_ref().to_string();
                    arg = Some(tag.clone().into_bytes());
                }
                ImapCoroutineState::Yielded(ImapYield::WantsWrite(b)) => self.s.write_all(&b).unwrap(),
                ImapCoroutineState::Yielded(ImapYield::WantsRead) => {
                    let n = self.s.read(&mut self.buf).unwrap();
                    arg = Some(self.buf[..n].to_vec());
                }
                ImapCoroutineState::Complete(r) => {
                    let _ = &tag;
                    return r;
                }
            }
        }
    }

    fn login(&mut self) {
        let g = self.drive(ImapGreetingGet::new(ImapGreetingGetOptions::default()));
        println!("  greeting: {:?}", g.map(|g| g.capability.len()));
        let l = self.drive(ImapLogin::new(USER, PASS, ImapLoginOptions::default()).unwrap());
        println!("  login: {:?}", l.map(|c| c.len()).map_err(|e| e.to_string()));
    }

    /// Stream-fetch one UID into a hashing sink; returns (bytes, sha256 prefix, result).
    fn fetch_stream(&mut self, uid: u32, size: Option<u32>) -> (u64, String, String) {
        let opts = ImapMessageFetchStreamOptions {
            uid: true,
            size,
            ..Default::default()
        };
        let mut co = ImapMessageFetchStream::new(NonZeroU32::new(uid).unwrap(), opts);
        let mut hasher = Sha256::new();
        let mut kept = Vec::new(); // small bodies only, for the exactness check
        let mut total = 0u64;
        let mut arg: Option<Vec<u8>> = None;
        let mut sink = |b: &[u8], total: &mut u64, kept: &mut Vec<u8>| {
            hasher.update(b);
            *total += b.len() as u64;
            if kept.len() < 4096 {
                kept.extend_from_slice(b);
            }
        };
        let result = loop {
            match co.resume(&mut self.frag, arg.take().as_deref()) {
                ImapCoroutineState::Yielded(ImapMessageFetchStreamYield::WantsTag) => {
                    arg = Some(self.tags.generate().as_ref().as_bytes().to_vec())
                }
                ImapCoroutineState::Yielded(ImapMessageFetchStreamYield::WantsWrite(b)) => {
                    self.s.write_all(&b).unwrap()
                }
                ImapCoroutineState::Yielded(ImapMessageFetchStreamYield::WantsRead) => {
                    let n = self.s.read(&mut self.buf).unwrap();
                    arg = Some(self.buf[..n].to_vec());
                }
                ImapCoroutineState::Yielded(ImapMessageFetchStreamYield::BodyChunk(b)) => {
                    sink(&b, &mut total, &mut kept)
                }
                ImapCoroutineState::Yielded(ImapMessageFetchStreamYield::WantsStream { len }) => {
                    let mut left = len as usize;
                    let mut short = false;
                    while left > 0 {
                        let want = left.min(self.buf.len());
                        let n = self.s.read(&mut self.buf[..want]).unwrap();
                        if n == 0 {
                            short = true;
                            break;
                        }
                        let chunk = self.buf[..n].to_vec();
                        sink(&chunk, &mut total, &mut kept);
                        left -= n;
                    }
                    arg = if short { Some(Vec::new()) } else { None };
                }
                ImapCoroutineState::Complete(r) => break format!("{r:?}"),
            }
        };
        let d = hasher.finalize();
        let _ = kept;
        (total, d.iter().take(8).map(|b| format!("{b:02x}")).collect(), result)
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    match a[1].as_str() {
        "dovecot" => {
            let mib: u32 = a[2].parse().unwrap();
            let mut c = Conn::new(spike_imap_client::DOVECOT_ADDR);
            c.login();
            let folder = format!("SpikeLarge{mib}");
            let e = c.drive(ImapMailboxExamine::new(
                folder.clone().try_into().unwrap(),
                ImapMailboxExamineOptions::default(),
            ));
            println!("  examine: {:?}", e.map(|_| "OK").map_err(|e| e.to_string()));
            let before = mem_kib();
            let t = Instant::now();
            let (n, h, r) = c.fetch_stream(1, None);
            let after = mem_kib();
            println!(
                "  stream FETCH: {n} bytes sha {h} result {r}; peak RSS before {} MiB after {} MiB; {:.2}s",
                before.0 / 1024,
                after.0 / 1024,
                t.elapsed().as_secs_f64()
            );

            // Stream-APPEND from a file so the caller never holds the message in memory.
            let path = "/tmp/mailsave-spike-dovecot/large.eml";
            std::fs::write(path, spike_imap_client::msgs::large((mib as usize) << 20)).unwrap();
            let len = std::fs::metadata(path).unwrap().len() as u32;
            let before = mem_kib();
            let opts = ImapMessageAppendOptions::default();
            let mut co = ImapMessageAppendStream::new(folder.clone().try_into().unwrap(), len, opts);
            let mut arg: Option<Vec<u8>> = None;
            let r = loop {
                match co.resume(&mut c.frag, arg.take().as_deref()) {
                    ImapCoroutineState::Yielded(ImapMessageAppendStreamYield::WantsTag) => {
                        arg = Some(c.tags.generate().as_ref().as_bytes().to_vec())
                    }
                    ImapCoroutineState::Yielded(ImapMessageAppendStreamYield::WantsWrite(b)) => {
                        c.s.write_all(&b).unwrap()
                    }
                    ImapCoroutineState::Yielded(ImapMessageAppendStreamYield::WantsRead) => {
                        let n = c.s.read(&mut c.buf).unwrap();
                        arg = Some(c.buf[..n].to_vec());
                    }
                    ImapCoroutineState::Yielded(ImapMessageAppendStreamYield::WantsStream) => {
                        let mut f = std::fs::File::open(path).unwrap();
                        std::io::copy(&mut f, &mut c.s).unwrap();
                    }
                    ImapCoroutineState::Complete(r) => break r,
                }
            };
            let after = mem_kib();
            println!(
                "  stream APPEND from file: (EXISTS, APPENDUID)={:?}; peak RSS before {} MiB after {} MiB",
                r.map_err(|e| e.to_string()),
                before.0 / 1024,
                after.0 / 1024
            );
            let _ = std::fs::remove_file(path);
        }
        "mailbox" => {
            let mut c = Conn::new(spike_imap_client::DOVECOT_ADDR);
            c.login();
            for name in ["Spike-&AOk-t&AOk-", "Spike-été"] {
                let e = c.drive(ImapMailboxExamine::new(
                    name.try_into().unwrap(),
                    ImapMailboxExamineOptions::default(),
                ));
                println!(
                    "  EXAMINE via typed coroutine, name {name:?}: {:?}",
                    e.map(|_| "OK").map_err(|e| e.to_string())
                );
            }
            let raw = c.drive(ImapRaw::new(b"r1 EXAMINE \"Spike-&AOk-t&AOk-\"\r\n").unwrap());
            match raw {
                Ok(v) => {
                    for resp in v {
                        println!("  raw: \"{}\"", resp.escape_ascii());
                    }
                }
                Err(e) => println!("  raw: Err({e})"),
            }
        }
        "fake" => {
            let text = std::fs::read_to_string(&a[2]).unwrap();
            let (_, steps) = spike_imap_client::fake_server::parse(&text);
            let rt = tokio::runtime::Runtime::new().unwrap();
            let port = rt.block_on(spike_imap_client::fake_server::serve_once(steps));
            let mut c = Conn::new(&format!("127.0.0.1:{port}"));
            c.login();
            let e = c.drive(ImapMailboxExamine::new(
                "INBOX".try_into().unwrap(),
                ImapMailboxExamineOptions::default(),
            ));
            println!("  examine: {:?}", e.map(|_| "OK").map_err(|e| e.to_string()));
            let (n, h, r) = c.fetch_stream(1, None);
            println!("  stream FETCH: {n} bytes sha {h} result {r}");
            drop(rt);
        }
        _ => panic!("bad args"),
    }
}
