//! The gRPC service: paging without overflow, and writes only for
//! authenticated callers.

use super::*;
use legalis_core::{Effect, EffectType, Statute};

const TOKEN: &str = "a-bearer-token-that-is-long-enough-0001";

fn entry(id: &str, jurisdiction: &str) -> StatuteEntry {
    StatuteEntry::new(
        Statute::new(
            id,
            format!("Title {id}"),
            Effect::new(EffectType::Grant, "grant"),
        ),
        jurisdiction,
    )
}

fn service() -> GrpcStatuteService {
    let mut registry = StatuteRegistry::new();
    for (id, j) in [("a", "JP"), ("b", "JP"), ("c", "US")] {
        assert!(registry.register(entry(id, j)).is_ok());
    }
    GrpcStatuteService::new(Arc::new(Mutex::new(registry)))
}

#[test]
fn huge_page_numbers_do_not_overflow() {
    let page = service().list_statutes(ListStatutesRequest {
        page: u32::MAX,
        page_size: u32::MAX,
        jurisdiction: None,
        tags: Vec::new(),
    });
    assert!(page.statutes.is_empty());
    assert_eq!(page.total_count, 3);
    assert!(!page.has_more);
}

#[test]
fn bearer_tokens_are_checked() {
    assert!(BearerTokenAuthenticator::new(["short"]).is_err());
    assert!(BearerTokenAuthenticator::new(Vec::<String>::new()).is_err());
    let auth = BearerTokenAuthenticator::new([TOKEN]).unwrap_or_else(|e| panic!("{e}"));
    assert!(auth.authorize(Some(&format!("Bearer {TOKEN}"))).is_ok());
    assert!(auth.authorize(Some(TOKEN)).is_err());
    assert!(
        auth.authorize(Some("Bearer wrong-token-wrong-token-wrong-token"))
            .is_err()
    );
    assert!(auth.authorize(None).is_err());
    assert!(!format!("{auth:?}").contains(TOKEN));

    let read_only = service();
    assert!(
        read_only
            .authorize_write(Some(&format!("Bearer {TOKEN}")))
            .is_err_and(|e| e.is_not_configured())
    );
}

#[cfg(feature = "grpc")]
mod over_the_wire {
    use super::*;
    use proto::registry_service_client::RegistryServiceClient;
    use std::time::Duration;
    use tonic::Code;

    async fn start(service: GrpcStatuteService) -> (String, tokio::sync::oneshot::Sender<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        let addr = listener.local_addr().unwrap_or_else(|e| panic!("{e}"));
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(service.serve(listener, async move {
            let _ = stopped.await;
        }));
        (format!("http://{addr}"), stop)
    }

    fn register(
        json: String,
        token: Option<&str>,
    ) -> tonic::Request<proto::RegisterStatuteRequest> {
        let mut request = tonic::Request::new(proto::RegisterStatuteRequest { statute_json: json });
        if let Some(token) = token
            && let Ok(value) = format!("Bearer {token}").parse()
        {
            request.metadata_mut().insert("authorization", value);
        }
        request.set_timeout(Duration::from_secs(5));
        request
    }

    /// A loopback port whose connections are carried over TLS to `server`
    /// (tonic's channel is built without a TLS stack of its own here).
    async fn tls_tunnel(server: std::net::SocketAddr, options: &legalis_net::TlsOptions) -> String {
        let config = options
            .client_config(&[b"h2"])
            .unwrap_or_else(|e| panic!("{e}"));
        let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
        let entry = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        let url = format!(
            "http://{}",
            entry.local_addr().unwrap_or_else(|e| panic!("{e}"))
        );
        tokio::spawn(async move {
            while let Ok((mut plain, _)) = entry.accept().await {
                let connector = connector.clone();
                tokio::spawn(async move {
                    let tcp = tokio::net::TcpStream::connect(server).await?;
                    let name = legalis_net::rustls::pki_types::ServerName::try_from("localhost")
                        .map_err(std::io::Error::other)?;
                    let mut tls = connector.connect(name, tcp).await?;
                    tokio::io::copy_bidirectional(&mut plain, &mut tls).await
                });
            }
        });
        url
    }

    async fn found_over(url: String) -> Result<bool, String> {
        let call = async {
            let mut client = RegistryServiceClient::connect(url)
                .await
                .map_err(|e| e.to_string())?;
            let answer = client
                .get_statute(proto::GetStatuteRequest {
                    statute_id: "a".into(),
                })
                .await
                .map_err(|e| e.to_string())?;
            Ok(answer.into_inner().found)
        };
        tokio::time::timeout(Duration::from_secs(10), call)
            .await
            .map_err(|e| e.to_string())?
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tls_serves_only_clients_that_complete_the_handshake() {
        use legalis_net::test_util::TestPki;
        use legalis_net::tls::TlsServerOptions;

        let pki = TestPki::generate().unwrap_or_else(|e| panic!("{e}"));
        let tls = TlsServerOptions::from_pem(
            pki.server_cert_pem().as_bytes(),
            pki.server_key_pem().as_bytes(),
        )
        .and_then(|o| o.require_client_certificates_pem(pki.ca_pem().as_bytes()))
        .unwrap_or_else(|e| panic!("{e}"));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        let addr = listener.local_addr().unwrap_or_else(|e| panic!("{e}"));
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            service()
                .serve_tls(listener, &tls, async move {
                    let _ = stopped.await;
                })
                .await
        });

        let identity = pki
            .client_certificate("reader")
            .and_then(|c| c.identity())
            .unwrap_or_else(|e| panic!("{e}"));
        let known = pki.tls_options().client_identity(identity);
        assert_eq!(found_over(tls_tunnel(addr, &known).await).await, Ok(true));
        // Without a client certificate, and without TLS: nothing is served.
        let anonymous = found_over(tls_tunnel(addr, &pki.tls_options()).await).await;
        assert!(anonymous.is_err(), "{anonymous:?}");
        let plain = found_over(format!("http://{addr}")).await;
        assert!(plain.is_err(), "{plain:?}");

        let _ = stop.send(());
        let ended = tokio::time::timeout(Duration::from_secs(10), server).await;
        assert!(matches!(ended, Ok(Ok(Ok(())))), "{ended:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn reads_work_and_writes_need_an_authenticator() {
        let (url, stop) = start(service()).await;
        let mut client =
            tokio::time::timeout(Duration::from_secs(5), RegistryServiceClient::connect(url))
                .await
                .unwrap_or_else(|e| panic!("{e}"))
                .unwrap_or_else(|e| panic!("{e}"));

        let got = client
            .get_statute(proto::GetStatuteRequest {
                statute_id: "a".into(),
            })
            .await
            .unwrap_or_else(|e| panic!("{e}"))
            .into_inner();
        assert!(got.found);
        let back: StatuteEntry =
            serde_json::from_str(&got.statute_json).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(back.statute.id, "a");
        assert_eq!(back.jurisdiction, "JP");

        let missing = client
            .get_statute(proto::GetStatuteRequest {
                statute_id: "zz".into(),
            })
            .await
            .unwrap_or_else(|e| panic!("{e}"))
            .into_inner();
        assert!(!missing.found);

        let page = client
            .list_statutes(proto::ListStatutesRequest {
                page: 0,
                page_size: 0,
                jurisdiction: Some("JP".into()),
                tags: Vec::new(),
            })
            .await
            .unwrap_or_else(|e| panic!("{e}"))
            .into_inner();
        assert_eq!(page.total_count, 2);
        assert_eq!(page.statutes_json.len(), 2);

        let json = serde_json::to_string(&entry("d", "UK")).unwrap_or_else(|e| panic!("{e}"));
        let refused = client
            .register_statute(register(json.clone(), Some(TOKEN)))
            .await;
        assert_eq!(
            refused.err().map(|s| s.code()),
            Some(Code::PermissionDenied)
        );
        let _ = stop.send(());

        // With an authenticator: no token, a wrong token, then the right one.
        let auth = BearerTokenAuthenticator::new([TOKEN]).unwrap_or_else(|e| panic!("{e}"));
        let writable = service().with_write_authenticator(Arc::new(auth));
        let registry = Arc::clone(&writable.registry);
        let (url, stop) = start(writable).await;
        let mut client =
            tokio::time::timeout(Duration::from_secs(5), RegistryServiceClient::connect(url))
                .await
                .unwrap_or_else(|e| panic!("{e}"))
                .unwrap_or_else(|e| panic!("{e}"));
        let anonymous = client.register_statute(register(json.clone(), None)).await;
        assert_eq!(
            anonymous.err().map(|s| s.code()),
            Some(Code::Unauthenticated)
        );
        let wrong = client
            .register_statute(register(
                json.clone(),
                Some("not-the-token-not-the-token-not-the"),
            ))
            .await;
        assert_eq!(wrong.err().map(|s| s.code()), Some(Code::Unauthenticated));
        assert!(lock(&registry).get("d").is_none());
        let accepted = client
            .register_statute(register(json, Some(TOKEN)))
            .await
            .unwrap_or_else(|e| panic!("{e}"))
            .into_inner();
        assert!(!accepted.statute_id.is_empty());
        assert!(lock(&registry).get("d").is_some());
        let malformed = client
            .register_statute(register("{".into(), Some(TOKEN)))
            .await;
        assert_eq!(
            malformed.err().map(|s| s.code()),
            Some(Code::InvalidArgument)
        );
        let _ = stop.send(());
    }
}
