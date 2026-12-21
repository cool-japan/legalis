//! The embedded protobuf descriptor set (built by `build.rs` with the Pure
//! Rust `protox` compiler) and the reflection and health services that are
//! served from it.
//!
//! The descriptor is decoded with minimal, test-only mirrors of the
//! `google.protobuf` descriptor messages so that no extra dependency is
//! needed; unknown fields are skipped by prost.

use std::net::SocketAddr;
use std::time::Duration;

use legalis_api::grpc::service::{GrpcServiceState, create_grpc_server_full, pb};
use prost::Message;
use tonic_health::pb::health_check_response::ServingStatus;
use tonic_health::pb::{HealthCheckRequest, health_client::HealthClient};
use tonic_reflection::pb::v1::server_reflection_client::ServerReflectionClient;
use tonic_reflection::pb::v1::server_reflection_request::MessageRequest;
use tonic_reflection::pb::v1::server_reflection_response::MessageResponse;
use tonic_reflection::pb::v1::{ServerReflectionRequest, ServerReflectionResponse};

/// Upper bound for every network step of these tests.
const DEADLINE: Duration = Duration::from_secs(10);

#[derive(Clone, PartialEq, Message)]
struct FileDescriptorSet {
    #[prost(message, repeated, tag = "1")]
    file: Vec<FileDescriptorProto>,
}

#[derive(Clone, PartialEq, Message)]
struct FileDescriptorProto {
    #[prost(string, optional, tag = "1")]
    name: Option<String>,
    #[prost(string, optional, tag = "2")]
    package: Option<String>,
    #[prost(message, repeated, tag = "6")]
    service: Vec<ServiceDescriptorProto>,
}

#[derive(Clone, PartialEq, Message)]
struct ServiceDescriptorProto {
    #[prost(string, optional, tag = "1")]
    name: Option<String>,
    #[prost(message, repeated, tag = "2")]
    method: Vec<MethodDescriptorProto>,
}

#[derive(Clone, PartialEq, Message)]
struct MethodDescriptorProto {
    #[prost(string, optional, tag = "1")]
    name: Option<String>,
    #[prost(bool, optional, tag = "5")]
    client_streaming: Option<bool>,
    #[prost(bool, optional, tag = "6")]
    server_streaming: Option<bool>,
}

const EXPECTED_METHODS: [&str; 14] = [
    "ListStatutes",
    "GetStatute",
    "CreateStatute",
    "UpdateStatute",
    "DeleteStatute",
    "BatchCreateStatutes",
    "VerifyStatutes",
    "StreamVerifyStatutes",
    "RunSimulation",
    "CollaborateOnStatute",
    "StreamSimulation",
    "SearchStatutes",
    "VerifyCondition",
    "HealthCheck",
];

fn assert_legalis_file(file: &FileDescriptorProto) {
    assert_eq!(file.name.as_deref(), Some("legalis.proto"));
    assert_eq!(file.package.as_deref(), Some("legalis.v1"));
    assert_eq!(file.service.len(), 1, "exactly one service is declared");
    let service = &file.service[0];
    assert_eq!(service.name.as_deref(), Some("LegalisService"));
    let names: Vec<&str> = service
        .method
        .iter()
        .filter_map(|m| m.name.as_deref())
        .collect();
    assert_eq!(names, EXPECTED_METHODS);

    let collaborate = service
        .method
        .iter()
        .find(|m| m.name.as_deref() == Some("CollaborateOnStatute"));
    let collaborate = collaborate.map(|m| (m.client_streaming, m.server_streaming));
    assert_eq!(collaborate, Some((Some(true), Some(true))));
}

#[test]
fn embedded_descriptor_set_describes_the_legalis_service() {
    let set = FileDescriptorSet::decode(pb::FILE_DESCRIPTOR_SET)
        .unwrap_or_else(|e| panic!("embedded descriptor set must decode: {e}"));
    let file = set
        .file
        .iter()
        .find(|f| f.name.as_deref() == Some("legalis.proto"))
        .unwrap_or_else(|| panic!("legalis.proto missing from {:?}", set.file));
    assert_legalis_file(file);
}

/// Serve the full gRPC stack (service + reflection + health) on an
/// ephemeral 127.0.0.1 port; the server stops when `shutdown` is dropped or
/// fired.
async fn spawn_full_server() -> (SocketAddr, tokio::sync::oneshot::Sender<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap_or_else(|e| panic!("bind 127.0.0.1:0: {e}"));
    let addr = listener
        .local_addr()
        .unwrap_or_else(|e| panic!("local_addr: {e}"));
    let incoming = futures::stream::unfold(listener, |listener| async move {
        let next = listener.accept().await.map(|(stream, _)| stream);
        Some((next, listener))
    });
    let router = create_grpc_server_full(GrpcServiceState::new())
        .unwrap_or_else(|e| panic!("full gRPC server must build: {e}"));
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(async move {
        let _ = router
            .serve_with_incoming_shutdown(incoming, async {
                let _ = rx.await;
            })
            .await;
    });
    (addr, tx)
}

async fn connect(addr: SocketAddr) -> tonic::transport::Channel {
    let endpoint = tonic::transport::Endpoint::from_shared(format!("http://{addr}"))
        .unwrap_or_else(|e| panic!("endpoint: {e}"))
        .connect_timeout(DEADLINE)
        .timeout(DEADLINE);
    tokio::time::timeout(DEADLINE, endpoint.connect())
        .await
        .unwrap_or_else(|_| panic!("connect to {addr} timed out"))
        .unwrap_or_else(|e| panic!("connect to {addr}: {e}"))
}

async fn reflect(
    channel: tonic::transport::Channel,
    request: MessageRequest,
) -> ServerReflectionResponse {
    let mut client = ServerReflectionClient::new(channel);
    let request = ServerReflectionRequest {
        host: String::new(),
        message_request: Some(request),
    };
    let call = async {
        let mut stream = client
            .server_reflection_info(futures::stream::iter([request]))
            .await
            .unwrap_or_else(|e| panic!("reflection call: {e}"))
            .into_inner();
        stream
            .message()
            .await
            .unwrap_or_else(|e| panic!("reflection response: {e}"))
            .unwrap_or_else(|| panic!("reflection stream ended without a response"))
    };
    tokio::time::timeout(DEADLINE, call)
        .await
        .unwrap_or_else(|_| panic!("reflection call timed out"))
}

#[tokio::test]
async fn reflection_lists_and_describes_the_legalis_service() {
    let (addr, shutdown) = spawn_full_server().await;
    let channel = connect(addr).await;

    let listed = reflect(channel.clone(), MessageRequest::ListServices(String::new())).await;
    let services: Vec<String> = match listed.message_response {
        Some(MessageResponse::ListServicesResponse(list)) => {
            list.service.into_iter().map(|s| s.name).collect()
        }
        other => panic!("unexpected list_services answer: {other:?}"),
    };
    assert!(
        services.iter().any(|s| s == "legalis.v1.LegalisService"),
        "reflection must list legalis.v1.LegalisService, got {services:?}"
    );

    let described = reflect(
        channel,
        MessageRequest::FileContainingSymbol("legalis.v1.LegalisService".to_string()),
    )
    .await;
    let protos = match described.message_response {
        Some(MessageResponse::FileDescriptorResponse(files)) => files.file_descriptor_proto,
        other => panic!("unexpected file_containing_symbol answer: {other:?}"),
    };
    let file = protos
        .iter()
        .map(|bytes| {
            FileDescriptorProto::decode(bytes.as_slice())
                .unwrap_or_else(|e| panic!("FileDescriptorProto must decode: {e}"))
        })
        .find(|f| f.name.as_deref() == Some("legalis.proto"))
        .unwrap_or_else(|| panic!("legalis.proto not returned by reflection"));
    assert_legalis_file(&file);

    let _ = shutdown.send(());
}

#[tokio::test]
async fn health_service_reports_the_legalis_service_as_serving() {
    let (addr, shutdown) = spawn_full_server().await;
    let mut client = HealthClient::new(connect(addr).await);
    let check = client.check(HealthCheckRequest {
        service: "legalis.v1.LegalisService".to_string(),
    });
    let response = tokio::time::timeout(DEADLINE, check)
        .await
        .unwrap_or_else(|_| panic!("health check timed out"))
        .unwrap_or_else(|e| panic!("health check: {e}"))
        .into_inner();
    assert_eq!(response.status, ServingStatus::Serving as i32);
    let _ = shutdown.send(());
}
