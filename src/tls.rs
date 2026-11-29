//! TLS for listeners and chain hops (cargo feature "tls", on by default).

pub use imp::*;

#[cfg(feature = "tls")]
mod imp {
    use crate::{Node, Stream, err, split_host_port};
    use std::{io, sync::Arc};
    use tokio::net::TcpStream;
    use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, pem::PemObject};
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

    fn server(n: &Node) -> Result<Server, String> {
        let (Some(cert), Some(key), None) = (n.param("cert"), n.param("key"), n.param("ca")) else {
            return Err(format!(
                "{}://{} needs certFile= and keyFile= (and no caFile=)",
                n.name(),
                n.addr
            ));
        };
        let certs = load_certs(cert)?;
        let pkey = PrivateKeyDer::from_pem_file(key).map_err(|e| format!("{key}: {e}"))?;
        let mut cfg = ServerConfig::builder_with_protocol_versions(&[&rustls::version::TLS13])
            .with_no_client_auth()
            .with_single_cert(certs, pkey)
            .map_err(|e| format!("{cert}: {e}"))?;
        if n.scheme == "http" {
            cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
        }
        Ok(Arc::new(cfg))
    }

    fn client(n: &Node) -> Result<Client, String> {
        if n.param("cert").is_some() || n.param("key").is_some() {
            return Err(format!("chain node {}: only caFile= is allowed", n.addr));
        }
        let mut roots = RootCertStore::empty();
        match n.param("ca") {
            Some(ca) => {
                for c in load_certs(ca)? {
                    roots.add(c).map_err(|e| format!("{ca}: {e}"))?;
                }
            }
            None => roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned()),
        }
        let mut cfg = ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        if n.scheme == "http" {
            cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
        }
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
