//! A tiny fake IMAP server for the spike. Test fixture only.
//!
//! Exists because the distro `openssl s_server` cannot offer 3DES or RC4
//! suites (Ubuntu builds without weak ciphers) and has no IMAP STARTTLS
//! server mode. Linked against the vendored OpenSSL with weak-crypto.
//!
//! Usage: fake-imapd --port N --dir CERTDIR --mode implicit|starttls|nostarttls|inject
//!                   [--tls modern|tls1] [--cipher LIST] [--cert NAME] [--dh NAME]

use openssl::provider::Provider;
use openssl::ssl::{SslAcceptor, SslFiletype, SslMethod, SslOptions, SslStream, SslVersion};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;

struct Args {
    port: u16,
    dir: String,
    mode: String,
    tls: String,
    cipher: Option<String>,
    cert: String,
    dh: Option<String>,
}

fn args() -> Args {
    let mut a = Args {
        port: 0,
        dir: ".".into(),
        mode: "implicit".into(),
        tls: "modern".into(),
        cipher: None,
        cert: "good".into(),
        dh: None,
    };
    let v: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i + 1 < v.len() {
        let val = v[i + 1].clone();
        match v[i].as_str() {
            "--port" => a.port = val.parse().unwrap_or(0),
            "--dir" => a.dir = val,
            "--mode" => a.mode = val,
            "--tls" => a.tls = val,
            "--cipher" => a.cipher = Some(val),
            "--cert" => a.cert = val,
            "--dh" => a.dh = Some(val),
            other => eprintln!("ignoring {other}"),
        }
        i += 2;
    }
    a
}

fn acceptor(a: &Args) -> Result<SslAcceptor, Box<dyn std::error::Error>> {
    let mut b = SslAcceptor::mozilla_intermediate_v5(SslMethod::tls_server())?;
    b.set_certificate_chain_file(format!("{}/{}.pem", a.dir, a.cert))?;
    b.set_private_key_file(format!("{}/{}.key", a.dir, a.cert), SslFiletype::PEM)?;
    if a.tls == "tls1" {
        b.set_security_level(0);
        // mozilla_intermediate_v5 sets NO_TLSV1 | NO_TLSV1_1; undo that.
        b.clear_options(SslOptions::NO_TLSV1 | SslOptions::NO_TLSV1_1);
        b.set_min_proto_version(Some(SslVersion::TLS1))?;
        b.set_max_proto_version(Some(SslVersion::TLS1))?;
    }
    if let Some(c) = &a.cipher {
        b.set_cipher_list(c)?;
    }
    if let Some(name) = &a.dh {
        // Security level 0 must already be set, or small groups are refused.
        let pem = std::fs::read(format!("{}/{}.pem", a.dir, name))?;
        let dh = openssl::dh::Dh::params_from_pem(&pem)?;
        b.set_tmp_dh(&dh)?;
    }
    Ok(b.build())
}

fn serve_tls<S: Read + Write>(mut s: S, greet: bool) -> std::io::Result<()> {
    if greet {
        s.write_all(b"* OK [CAPABILITY IMAP4rev1 AUTH=PLAIN] fake-imapd ready (TLS)\r\n")?;
    }
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        if s.read(&mut byte)? == 0 {
            return Ok(());
        }
        buf.push(byte[0]);
        if buf.ends_with(b"\r\n") {
            let line = String::from_utf8_lossy(&buf).to_string();
            buf.clear();
            let tag = line.split_whitespace().next().unwrap_or("*").to_string();
            if line.to_ascii_uppercase().contains("CAPABILITY") {
                s.write_all(b"* CAPABILITY IMAP4rev1 AUTH=PLAIN\r\n")?;
            }
            s.write_all(format!("{tag} OK done\r\n").as_bytes())?;
            if line.to_ascii_uppercase().contains("LOGOUT") {
                return Ok(());
            }
        }
    }
}

fn handle(tcp: TcpStream, a: &Args, acc: &SslAcceptor) -> Result<(), Box<dyn std::error::Error>> {
    if a.mode == "implicit" {
        let s: SslStream<TcpStream> = acc.accept(tcp)?;
        serve_tls(s, true)?;
        return Ok(());
    }
    let offer = a.mode != "nostarttls";
    let caps = if offer {
        "IMAP4rev1 STARTTLS LOGINDISABLED"
    } else {
        "IMAP4rev1 AUTH=PLAIN"
    };
    let mut w = tcp.try_clone()?;
    w.write_all(b"* OK fake-imapd ready (plain)\r\n")?;
    let mut r = BufReader::new(tcp.try_clone()?);
    loop {
        let mut line = String::new();
        if r.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let tag = line.split_whitespace().next().unwrap_or("*").to_string();
        let up = line.to_ascii_uppercase();
        if up.contains("STARTTLS") && offer {
            if a.mode == "inject" {
                // Response injection: plaintext bytes after OK, before TLS.
                w.write_all(format!("{tag} OK Begin TLS\r\n* CAPABILITY IMAP4rev1 AUTH=PLAIN\r\n").as_bytes())?;
            } else {
                w.write_all(format!("{tag} OK Begin TLS\r\n").as_bytes())?;
            }
            let s = acc.accept(tcp)?;
            serve_tls(s, false)?;
            return Ok(());
        } else if up.contains("STARTTLS") {
            w.write_all(format!("{tag} BAD unknown command\r\n").as_bytes())?;
        } else if up.contains("CAPABILITY") {
            w.write_all(format!("* CAPABILITY {caps}\r\n{tag} OK done\r\n").as_bytes())?;
        } else {
            w.write_all(format!("{tag} OK done\r\n").as_bytes())?;
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let a = Arc::new(args());
    // RC4 lives in the legacy provider. Loading any provider explicitly
    // disables the implicit default, so load both.
    let _d = Provider::load(None, "default")?;
    let _l = Provider::load(None, "legacy")?;
    let acc = Arc::new(acceptor(&a)?);
    let listener = TcpListener::bind(("127.0.0.1", a.port))?;
    eprintln!("fake-imapd {} on {} ({})", a.mode, a.port, openssl::version::version());
    for conn in listener.incoming() {
        let Ok(tcp) = conn else { continue };
        let (a, acc) = (a.clone(), acc.clone());
        std::thread::spawn(move || {
            if let Err(e) = handle(tcp, &a, &acc) {
                eprintln!("connection: {e}");
            }
        });
    }
    Ok(())
}
