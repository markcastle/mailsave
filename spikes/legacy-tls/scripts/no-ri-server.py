"""TLS server that does NOT support RFC 5746 secure renegotiation.

Test fixture for the legacy TLS spike. OpenSSL always sends the
renegotiation_info extension, so it cannot play a pre-2010 server. This uses
tlslite-ng (pure Python TLS) and hides the client's renegotiation_info
extension and SCSV from the server logic, so the ServerHello carries no
renegotiation_info, exactly like an unpatched server from before RFC 5746.

Usage: python no-ri-server.py PORT CERT.pem KEY.pem
Echoes each line back reversed, like `openssl s_server -rev`.
"""

import socket
import sys
import threading

from tlslite import messages, tlsconnection
from tlslite.api import HandshakeSettings, TLSConnection, X509CertChain, parsePEMKey
from tlslite.constants import CipherSuite, ExtensionType

_orig_get = messages.ClientHello.getExtension


def _get_without_ri(self, ext_type):
    if ext_type == ExtensionType.renegotiation_info:
        return None
    return _orig_get(self, ext_type)


messages.ClientHello.getExtension = _get_without_ri
# The server checks for the SCSV by value; move it out of reach.
tlsconnection.CipherSuite.TLS_EMPTY_RENEGOTIATION_INFO_SCSV = 0xFEFE
assert CipherSuite.TLS_EMPTY_RENEGOTIATION_INFO_SCSV == 0xFEFE


def serve(conn, chain, key):
    settings = HandshakeSettings()
    settings.minVersion = (3, 1)  # TLS 1.0
    settings.maxVersion = (3, 3)  # TLS 1.2
    settings.useExtendedMasterSecret = False
    settings.requireExtendedMasterSecret = False
    tls = TLSConnection(conn)
    try:
        tls.handshakeServer(certChain=chain, privateKey=key, settings=settings)
        data = b""
        while not data.endswith(b"\n"):
            chunk = tls.read()
            if not chunk:
                return
            data += chunk
        tls.write(data.rstrip(b"\r\n")[::-1] + b"\n")
        tls.close()
    except Exception as exc:  # fixture: log and move on
        print("connection:", exc, flush=True)
    finally:
        conn.close()


def main():
    port, cert_path, key_path = int(sys.argv[1]), sys.argv[2], sys.argv[3]
    chain = X509CertChain()
    chain.parsePemList(open(cert_path).read())
    key = parsePEMKey(open(key_path).read(), private=True)
    srv = socket.socket()
    srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    srv.bind(("127.0.0.1", port))
    srv.listen(8)
    print("no-RI server on", port, flush=True)
    while True:
        conn, _ = srv.accept()
        threading.Thread(target=serve, args=(conn, chain, key), daemon=True).start()


if __name__ == "__main__":
    main()
