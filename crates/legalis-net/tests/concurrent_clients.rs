//! Many threads building clients and installing the provider at once must
//! never panic. Its own test binary so the global state is isolated.

use std::sync::{Arc, Barrier};

#[test]
fn concurrent_client_construction_never_panics() {
    const THREADS: usize = 32;
    let barrier = Arc::new(Barrier::new(THREADS));
    let handles: Vec<_> = (0..THREADS)
        .map(|i| {
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || -> Result<(), String> {
                barrier.wait();
                if i % 2 == 0 {
                    legalis_net::install_default_crypto_provider().map_err(|e| e.to_string())?;
                }
                legalis_net::client().map_err(|e| e.to_string())?;
                legalis_net::client_builder()
                    .map_err(|e| e.to_string())?
                    .build()
                    .map_err(|e| e.to_string())?;
                Ok(())
            })
        })
        .collect();
    for handle in handles {
        let outcome = handle.join();
        assert!(matches!(outcome, Ok(Ok(()))), "thread failed: {outcome:?}");
    }
    assert!(rustls::crypto::CryptoProvider::get_default().is_some());
    // Plain reqwest clients now find the process-wide provider.
    assert!(reqwest::Client::builder().build().is_ok());
}
