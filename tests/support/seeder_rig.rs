//! `block` served over REAL TLS through `serve::builder`, the one function
//! `main` builds its server with, wired to a `DbStub` (seeds SD-B3).
//!
//! The `SyncBlocks` caller check reads the common name off the client leaf the
//! listener verified, so a cleartext rig can only ever be refused. Every leaf
//! here comes from ONE authority and verifies; only the common name differs,
//! which is the estate's shape: mTLS says "one of ours", the name says "which
//! one". Copied in shape from `block-db`'s `tests/sync_caller.rs`.
//!
//! The listener runs `optional` so the no-certificate caller completes its
//! handshake and reaches the handler: the refusal then comes from the caller
//! check, not from the transport. Certificates are minted per run.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rcgen::{
    BasicConstraints, CertificateParams, CertifiedIssuer, DnType, ExtendedKeyUsagePurpose, IsCa,
    KeyPair, KeyUsagePurpose,
};
use tokio::net::TcpListener;
use tokio_stream::wrappers::TcpListenerStream;
use tonic::transport::{Certificate, Channel, ClientTlsConfig, Endpoint, Identity};
use yadgar_block::pb::yadgar::blockapi::v1::block_service_client::BlockServiceClient;
use yadgar_block::pb::yadgar::blockapi::v1::block_service_server::BlockServiceServer;
use yadgar_block::serve;

use super::db_stub::{wire, Script, Seen};

/// The name the serving leaf is issued for.
const SERVED_NAME: &str = "localhost";

/// The seeder's leaf name and principal (ADR-1886, ADR-1623), written out
/// here so a test does not take them from the code under test.
pub const SEEDER: &str = "seeder-caller";
pub const U0: &str = "yadgar:user:01938a6e-2c00-7000-8000-000000000001";

/// A PEM file removed on drop, unique within the process.
struct TempPem(PathBuf);

impl TempPem {
    fn new(body: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "yadgar-block-seeder-rig-{}-{}.pem",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&path, body).expect("the PEM is written");
        Self(path)
    }
}

impl Drop for TempPem {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// `block`, listening over TLS with client auth `optional`, and its stub.
pub struct Rig {
    issuer: CertifiedIssuer<'static, KeyPair>,
    port: u16,
    pub seen: Arc<Mutex<Seen>>,
    _files: [TempPem; 3],
}

impl Rig {
    /// Serve `block` over a `DbStub` answering as `script`.
    pub async fn start(script: Script) -> Self {
        let key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        params
            .distinguished_name
            .push(DnType::CommonName, "block seeder-rig authority");
        let issuer = CertifiedIssuer::self_signed(params, key).unwrap();

        let key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::new(vec![SERVED_NAME.to_string()]).unwrap();
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        let cert = params.signed_by(&key, &issuer).unwrap();

        let files = [
            TempPem::new(&cert.pem()),
            TempPem::new(&key.serialize_pem()),
            TempPem::new(&issuer.pem()),
        ];
        let vars = [
            ("LISTEN_TLS_ENABLED", "1".to_string()),
            ("LISTEN_TLS_CERT_FILE", files[0].0.display().to_string()),
            ("LISTEN_TLS_KEY_FILE", files[1].0.display().to_string()),
            ("LISTEN_TLS_CLIENT_AUTH", "optional".to_string()),
            (
                "LISTEN_TLS_CLIENT_CA_FILE",
                files[2].0.display().to_string(),
            ),
        ];
        let tls = serve::from_lookup(|k| {
            vars.iter()
                .find(|(name, _)| *name == k)
                .map(|(_, v)| v.clone())
        })
        .expect("a complete configuration")
        .expect("TLS is on");
        let limits = serve::limits_from_lookup(|key| {
            match key {
                "LISTEN_MAX_CONCURRENT_STREAMS" => Some("256"),
                "LISTEN_KEEPALIVE_INTERVAL_SECS" => Some("30"),
                "LISTEN_KEEPALIVE_TIMEOUT_SECS" => Some("10"),
                "LISTEN_MAX_HEADER_LIST_BYTES" => Some("16384"),
                "LISTEN_MAX_CONNECTION_AGE_SECS" => Some("1800"),
                _ => None,
            }
            .map(str::to_string)
        })
        .expect("the chart's shipped limits are in range");

        let (service, seen) = wire(script).await;
        let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let router = serve::builder(Some(&tls), &limits)
            .expect("the server builds")
            .add_service(BlockServiceServer::new(service));
        tokio::spawn(async move {
            let _ = router
                .serve_with_incoming(TcpListenerStream::new(listener))
                .await;
        });
        Self {
            issuer,
            port,
            seen,
            _files: files,
        }
    }

    /// A client presenting a leaf named `common_name`, or no leaf for `None`.
    pub async fn client(&self, common_name: Option<&str>) -> BlockServiceClient<Channel> {
        let mut tls = ClientTlsConfig::new()
            .ca_certificate(Certificate::from_pem(self.issuer.pem()))
            .domain_name(SERVED_NAME);
        if let Some(name) = common_name {
            let key = KeyPair::generate().unwrap();
            let mut params = CertificateParams::new(vec![name.to_string()]).unwrap();
            params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
            params.distinguished_name.push(DnType::CommonName, name);
            let cert = params.signed_by(&key, &self.issuer).unwrap();
            tls = tls.identity(Identity::from_pem(cert.pem(), key.serialize_pem()));
        }
        let channel = Endpoint::from_shared(format!("https://127.0.0.1:{}", self.port))
            .unwrap()
            .connect_timeout(Duration::from_secs(10))
            .tls_config(tls)
            .unwrap()
            .connect()
            .await
            .expect("the handshake completes");
        BlockServiceClient::new(channel)
    }
}
