//! Build script for `mailsave-core`.
//!
//! It does nothing at build time. It exists so that the optional
//! build-dependency on `openssl-src` is part of the build graph: that is the
//! only place where its `weak-crypto` and `legacy` features reach the
//! vendored OpenSSL that `openssl-sys` compiles (ADR 0002, "Build
//! configuration findings").

fn main() {}
