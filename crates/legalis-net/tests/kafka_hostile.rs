//! The Kafka client against a broker that announces hostile values during
//! SASL. Each client runs on its own task and is joined, so a panic is
//! caught, and every wait has a deadline. (The replay of mutated broker
//! answers at every step of a session is in the crate's unit tests,
//! `kafka::fuzz_session`, which can record the mock's frames.)
#![cfg(all(feature = "kafka", feature = "test-util"))]

use std::time::Duration;

use legalis_net::NetError;
use legalis_net::http::RetryPolicy;
use legalis_net::kafka::{KafkaClient, KafkaTimeouts, SaslCredentials, SaslMechanism};
use legalis_net::test_util::kafka::MockKafkaBroker;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const CEILING: Duration = Duration::from_secs(20);

/// `session_lifetime_ms` is an `i64` the broker chooses. Absurd values
/// (`i64::MAX` milliseconds is about 292 million years; negative values)
/// must neither panic the connecting task while the client computes the
/// session expiry nor make the connection unusable: every value connects
/// and the session is used.
#[tokio::test(flavor = "multi_thread")]
async fn an_absurd_sasl_session_lifetime_connects() -> TestResult {
    for lifetime in [i64::MAX, i64::MAX / 2, u32::MAX.into(), -1, i64::MIN] {
        let broker = MockKafkaBroker::builder()
            .topic("t", 1)
            .sasl_user("dave", "pw")
            .sasl_mechanisms(&[SaslMechanism::ScramSha256])
            .sasl_session_lifetime_ms(lifetime)
            .start()?;
        let bootstrap = broker.bootstrap();
        let task = tokio::spawn(async move {
            let client = KafkaClient::builder([bootstrap])
                .sasl(SaslCredentials::scram_sha256("dave", "pw"))
                .allow_sasl_without_tls(true)
                .timeouts(KafkaTimeouts::new().request(Duration::from_secs(5)))
                .retry_policy(RetryPolicy::no_retries())
                .connect()
                .await?;
            let partitions = client.partitions("t").await?;
            client.close();
            Ok::<usize, NetError>(partitions.len())
        });
        let joined = tokio::time::timeout(CEILING, task)
            .await
            .map_err(|_| format!("lifetime {lifetime}: no answer within the deadline"))?
            .map_err(|e| format!("lifetime {lifetime}: the client task panicked: {e}"))?;
        assert_eq!(joined.map_err(|e| format!("{lifetime}: {e}"))?, 1);
    }
    Ok(())
}
