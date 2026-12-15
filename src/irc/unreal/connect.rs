//! TCP and TLS connection factory for the IRC server link.
//!
//! Returns `LineReader`/`LineWriter` halves that abstract over both plain-TCP
//! and TLS transports. IRC servers commonly use self-signed certificates, so
//! the TLS path uses an accept-all certificate verifier — the link password
//! provides the real authentication.

use std::io;
use std::sync::Arc;

use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::client::danger::{
    HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier,
};
use tokio_rustls::rustls::crypto::{
    WebPkiSupportedAlgorithms, aws_lc_rs, verify_tls12_signature, verify_tls13_signature,
};
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use tokio_rustls::rustls::{
    ClientConfig, DigitallySignedStruct, Error as TlsError, SignatureScheme,
};

use super::framing::{LineReader, LineWriter};

/// Erased read half: works for both plain TCP and TLS.
pub(crate) type IrcReader = LineReader<Box<dyn tokio::io::AsyncRead + Unpin + Send>>;
/// Erased write half: works for both plain TCP and TLS.
pub(crate) type IrcWriter = LineWriter<Box<dyn tokio::io::AsyncWrite + Unpin + Send>>;

/// Open a TCP (or TLS) connection to an IRC server and return framed halves.
///
/// - If `tls` is `false`, connects with a plain TCP stream.
/// - If `tls` is `true`, wraps the TCP stream with TLS using an accept-all
///   certificate verifier (see [`AcceptAnyCert`]).
///
/// Returns `Err` if the TCP connection is refused or if the TLS handshake
/// fails.
pub(crate) async fn connect(
    host: &str,
    port: u16,
    tls: bool,
    connect_timeout_secs: u64,
) -> io::Result<(IrcReader, IrcWriter)> {
    let timeout = std::time::Duration::from_secs(connect_timeout_secs);
    let tcp = tokio::time::timeout(timeout, TcpStream::connect((host, port)))
        .await
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                format!("TCP connect timed out after {connect_timeout_secs}s"),
            )
        })??;

    if tls {
        let config = Arc::new(make_accept_any_tls_config()?);
        let connector = TlsConnector::from(config);
        let server_name = ServerName::try_from(host.to_owned())
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
        let tls_stream = tokio::time::timeout(timeout, connector.connect(server_name, tcp))
            .await
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("TLS handshake timed out after {connect_timeout_secs}s"),
                )
            })??;
        let (r, w) = tokio::io::split(tls_stream);
        Ok((
            LineReader::new(Box::new(r) as Box<dyn tokio::io::AsyncRead + Unpin + Send>),
            LineWriter::new(Box::new(w) as Box<dyn tokio::io::AsyncWrite + Unpin + Send>),
        ))
    } else {
        let (r, w) = tcp.into_split();
        Ok((
            LineReader::new(Box::new(r) as Box<dyn tokio::io::AsyncRead + Unpin + Send>),
            LineWriter::new(Box::new(w) as Box<dyn tokio::io::AsyncWrite + Unpin + Send>),
        ))
    }
}

fn make_accept_any_tls_config() -> io::Result<ClientConfig> {
    // Select aws-lc-rs explicitly because serenity pulls in rustls/ring while
    // tokio-rustls enables rustls/aws-lc-rs. Without an explicit provider,
    // ClientConfig::builder() panics at runtime.
    let provider = aws_lc_rs::default_provider();
    let verifier = Arc::new(AcceptAnyCert {
        algorithms: provider.signature_verification_algorithms,
    });
    let builder = ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .map_err(|e| io::Error::other(e.to_string()))?;
    Ok(builder
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth())
}

/// A TLS server-certificate verifier that accepts any certificate.
///
/// IRC servers (including `UnrealIRCd`) commonly use self-signed certificates
/// for server links. The link password is the real authentication mechanism;
/// cert verification would add operator burden without a security benefit
/// in this context. Handshake signatures are still verified against the
/// presented certificate.
#[derive(Debug)]
struct AcceptAnyCert {
    algorithms: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for AcceptAnyCert {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(message, cert, dss, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `AcceptAnyCert` must declare at least one signature scheme so that TLS
    /// negotiation can succeed (an empty list prevents any cipher suite agreement).
    #[test]
    fn accept_any_cert_supports_at_least_one_scheme() {
        let v = AcceptAnyCert {
            algorithms: aws_lc_rs::default_provider().signature_verification_algorithms,
        };
        assert!(
            !v.supported_verify_schemes().is_empty(),
            "supported_verify_schemes must not be empty"
        );
    }

    /// Bind a listener on an ephemeral port, drop it, then attempt to connect —
    /// the connection must be refused and surfaced as Err.
    #[tokio::test]
    async fn refused_connection_returns_error() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener); // nothing listening here now

        let result = connect("127.0.0.1", port, false, 5).await;
        assert!(result.is_err(), "expected connection error, got Ok");
    }

    #[test]
    fn make_accept_any_tls_config_succeeds() {
        let _config =
            make_accept_any_tls_config().expect("TLS config must build without panicking");
    }

    /// A TCP peer that accepts a connection but never sends a TLS `ServerHello`
    /// must time out rather than hanging forever.
    #[tokio::test]
    async fn tls_handshake_times_out_on_silent_peer() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (accepted_tx, mut accepted_rx) = tokio::sync::oneshot::channel();
        let _accept = tokio::spawn(async move {
            let (_stream, _) = listener.accept().await.unwrap();
            let _ = accepted_tx.send(());
            // Hold the socket open silently until dropped.
            std::future::pending::<()>().await;
        });

        let connect_fut = connect("127.0.0.1", port, true, 1);
        tokio::pin!(connect_fut);
        // Wait for the peer to accept the TCP socket before pausing time, so
        // the TCP connect completes on the OS socket and only the TLS
        // handshake timer advances under paused time.
        let early = tokio::select! {
            res = &mut connect_fut => Some(res),
            _ = &mut accepted_rx => None,
        };
        let result = if let Some(res) = early {
            res
        } else {
            tokio::time::pause();
            tokio::time::timeout(std::time::Duration::from_secs(3), connect_fut)
                .await
                .expect("connect() hung past timeout")
        };
        let err = result.err().expect("expected timeout error, got Ok");
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(
            err.to_string().contains("TLS handshake timed out"),
            "expected TLS handshake timeout, got: {err}"
        );
    }

    #[tokio::test]
    #[ignore = "requires a live plain-TCP IRC server"]
    async fn connects_plain() {
        let (_r, _w) = connect("irc.example.org", 6667, false, 15).await.unwrap();
    }

    #[tokio::test]
    #[ignore = "requires a live TLS IRC server"]
    async fn connects_tls() {
        let (_r, _w) = connect("irc.example.org", 6697, true, 15).await.unwrap();
    }
}
