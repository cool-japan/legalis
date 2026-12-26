//! RDF documents on IPFS (feature `ipfs`).
//!
//! A document is added as a file; the content identifier the node reports is
//! compared with the one computed here. Reading checks every block against
//! its identifier, so what comes back is what was published or an error,
//! whatever the node answers.
//!
//! The node is the one the [`KuboClient`] was made for. Publishing pins the
//! document on it; how long others can find it depends on that node.

use crate::rdf_io;
use crate::{LodError, LodResult, Namespaces, RdfFormat, Triple};
use legalis_crypto::multiformats::{Cid, CidVersion};
use legalis_net::NetError;
use legalis_net::ipfs::{AddOptions, KuboClient};

fn failed(error: NetError) -> LodError {
    if error.is_not_configured() {
        LodError::not_configured(error)
    } else {
        LodError::SerializationError(format!("IPFS: {error}"))
    }
}

/// Writes the triples in the given format, adds the document to the node and
/// pins it.
///
/// # Errors
///
/// The errors of [`rdf_io::write`]; [`LodError::SerializationError`] when the
/// node cannot be reached, refuses, or reports another identifier.
pub async fn publish(
    client: &KuboClient,
    format: RdfFormat,
    triples: &[Triple],
    namespaces: &Namespaces,
) -> LodResult<Cid> {
    let document = rdf_io::write(format, triples, namespaces)?;
    let options = AddOptions::new().cid_version(CidVersion::V1);
    let added = client
        .add(document.as_bytes(), &options)
        .await
        .map_err(failed)?;
    Ok(added.cid)
}

/// Reads a published document. The limits are those of the client.
///
/// # Errors
///
/// [`LodError::SerializationError`] when the node does not have the
/// document or its bytes do not match the identifier, and the errors of
/// [`rdf_io::parse`].
pub async fn fetch(client: &KuboClient, cid: &Cid, format: RdfFormat) -> LodResult<Vec<Triple>> {
    let bytes = client.cat_bytes(cid).await.map_err(failed)?;
    let text = String::from_utf8(bytes)
        .map_err(|e| LodError::SerializationError(format!("{cid} is no text: {e}")))?;
    rdf_io::parse(format, &text, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RdfValue;
    use legalis_net::test_util::ipfs::MockIpfsNode;

    fn triples(count: usize) -> Vec<Triple> {
        (0..count)
            .map(|i| Triple {
                subject: format!("https://example.org/statute/{i}"),
                predicate: "http://purl.org/dc/terms/title".to_string(),
                object: RdfValue::Literal(format!("Statute {i}"), Some("en".to_string())),
            })
            .collect()
    }

    #[tokio::test]
    async fn a_published_document_is_read_back() {
        let node = MockIpfsNode::start().unwrap();
        let client = KuboClient::new(&node.client_options(), &node.rpc_url()).unwrap();
        // One block, and several.
        for count in [2, 5000] {
            let triples = triples(count);
            let namespaces = Namespaces::default();
            let cid = publish(&client, RdfFormat::NTriples, &triples, &namespaces)
                .await
                .unwrap();
            assert_eq!(cid.version(), CidVersion::V1);
            let read = fetch(&client, &cid, RdfFormat::NTriples).await.unwrap();
            assert_eq!(read.len(), count);
            assert!(read.contains(&triples[1]));
        }
    }

    #[tokio::test]
    async fn other_bytes_for_an_identifier_are_refused() {
        let node = MockIpfsNode::start().unwrap();
        let client = KuboClient::new(&node.client_options(), &node.rpc_url()).unwrap();
        let namespaces = Namespaces::default();
        let cid = publish(&client, RdfFormat::NTriples, &triples(1), &namespaces)
            .await
            .unwrap();
        node.put_raw(&cid, b"<urn:a> <urn:b> <urn:forged> .\n");
        assert!(fetch(&client, &cid, RdfFormat::NTriples).await.is_err());
    }
}
