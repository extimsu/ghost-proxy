//! TLS for listeners and chain hops (cargo feature "tls", on by default).

pub use imp::*;

#[cfg(feature = "tls")]
mod imp {
    use crate::{Node, Stream, err, split_host_port};
    use std::{io, sync::Arc};
    use tokio::net::TcpStream;
    use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, pem::PemObject};
    use tokio_rustls::rustls::server::WebPkiClientVerifier;
    use tokio_rustls::rustls::{self, ClientConfig, RootCertStore, ServerConfig};
    use tokio_rustls::{TlsAcceptor, TlsConnector};

    pub type Server = Arc<ServerConfig>;
    pub type Client = Arc<ClientConfig>;

    fn load_certs(path: &str) -> Result<Vec<CertificateDer<'static>>, String> {
        let certs: Vec<_> = CertificateDer::pem_file_iter(path)
            .and_then(|i| i.collect())
            .map_err(|e| format!("{path}: {e}"))?;
        if certs.is_empty() {
            return Err(format!("{path}: no certificates found"));
        }
        Ok(certs)
    }

    fn load_key(path: &str) -> Result<PrivateKeyDer<'static>, String> {
        PrivateKeyDer::from_pem_file(path).map_err(|e| format!("{path}: {e}"))
    }

    fn load_roots(path: &str) -> Result<RootCertStore, String> {
        let mut roots = RootCertStore::empty();
        for c in load_certs(path)? {
            roots.add(c).map_err(|e| format!("{path}: {e}"))?;
        }
        Ok(roots)
    }

    /// Load the listener's certificate and store the TLS config on the node.
    pub fn setup_server(n: &mut Node) -> Result<(), String> {
        n.server_tls = Some(server(n)?);
        Ok(())
    }

    /// Build the chain hop's trust store and store the TLS config on the node.
    pub fn setup_client(n: &mut Node) -> Result<(), String> {
        n.client_tls = Some(client(n)?);
        Ok(())
    }

    /// certFile + keyFile; caFile also requires clients to present a certificate it signed.
    fn server(n: &Node) -> Result<Server, String> {
        let (Some(cert), Some(key)) = (n.param("cert"), n.param("key")) else {
            return Err(format!("{}://{} needs certFile= and keyFile=", n.name(), n.addr));
        };
        let builder = ServerConfig::builder_with_protocol_versions(&[&rustls::version::TLS13]);
        let builder = match n.param("ca") {
            Some(ca) => builder.with_client_cert_verifier(
                WebPkiClientVerifier::builder(Arc::new(load_roots(ca)?))
                    .build()
                    .map_err(|e| format!("{ca}: {e}"))?,
            ),
            None => builder.with_no_client_auth(),
        };
        let mut cfg = builder
            .with_single_cert(load_certs(cert)?, load_key(key)?)
            .map_err(|e| format!("{cert}: {e}"))?;
        cfg.alpn_protocols = alpn(n);
        Ok(Arc::new(cfg))
    }

    /// HTTP/2 for h2, HTTP/1.1 for everything else that is HTTP underneath.
    fn alpn(n: &Node) -> Vec<Vec<u8>> {
        match n.transport {
            crate::Transport::H2 => vec![b"h2".to_vec()],
            crate::Transport::Quic => vec![b"h3".to_vec(), b"quic/v1".to_vec()],
            crate::Transport::Tcp if n.scheme != "http" => vec![],
            _ => vec![b"http/1.1".to_vec()],
        }
    }

    /// caFile (default: public CAs) to trust the hop; certFile + keyFile as a client certificate.
    fn client(n: &Node) -> Result<Client, String> {
        let roots = match n.param("ca") {
            Some(ca) => load_roots(ca)?,
            None => RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned()),
        };
        let builder = ClientConfig::builder().with_root_certificates(roots);
        let mut cfg = match (n.param("cert"), n.param("key")) {
            (Some(cert), Some(key)) => builder
                .with_client_auth_cert(load_certs(cert)?, load_key(key)?)
                .map_err(|e| format!("{cert}: {e}"))?,
            (None, None) => builder.with_no_client_auth(),
            _ => return Err(format!("chain node {}: certFile= and keyFile= go together", n.addr)),
        };
        cfg.alpn_protocols = alpn(n);
        Ok(Arc::new(cfg))
    }

    pub async fn accept(cfg: &Server, c: TcpStream) -> io::Result<Stream> {
        let s = TlsAcceptor::from(cfg.clone())
            .accept(c)
            .await
            .map_err(|e| err(format!("tls: {e}")))?;
        Ok(Box::new(s))
    }

    pub async fn connect(cfg: &Client, node: &Node, s: Stream) -> io::Result<Stream> {
        let host = split_host_port(&node.addr).map_or("", |(h, _)| h);
        let name =
            ServerName::try_from(host.to_string()).map_err(|_| err(format!("tls {}: bad server name", node.addr)))?;
        let s = TlsConnector::from(cfg.clone())
            .connect(name, s)
            .await
            .map_err(|e| err(format!("tls {}: {e}", node.addr)))?;
        Ok(Box::new(s))
    }
}

/// Built without TLS: the config types are uninhabited, so Node never holds one and the
/// TLS branches in dial()/handshake() compile to nothing.
#[cfg(not(feature = "tls"))]
mod imp {
    use crate::{Node, Stream};
    use std::convert::Infallible;
    use std::io;
    use tokio::net::TcpStream;

    pub type Server = Infallible;
    pub type Client = Infallible;
    const OFF: &str = "this binary was built without TLS support (cargo feature \"tls\")";

    pub fn setup_server(_: &mut Node) -> Result<(), String> {
        Err(OFF.into())
    }
    pub fn setup_client(_: &mut Node) -> Result<(), String> {
        Err(OFF.into())
    }
    pub async fn accept(cfg: &Server, _: TcpStream) -> io::Result<Stream> {
        match *cfg {}
    }
    pub async fn connect(cfg: &Client, _: &Node, _: Stream) -> io::Result<Stream> {
        match *cfg {}
    }
}
