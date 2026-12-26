//! The expected bytes were computed with a separate program (Python) from the
//! specifications; the readers of legalis-net check the rest.

use super::*;
use crate::ipld::IpldStore;
use crate::{RdfValue, Triple};
use legalis_crypto::encoding::hex_encode;
use legalis_net::ipfs::{KuboClient, Verification, parse_car};
use legalis_net::test_util::ipfs::MockIpfsNode;
use proptest::prelude::*;
use std::collections::HashMap;

const TRIPLE_CID: &str = "baguqeerap6qh3kgzr44gugvtqd7wetavxsbadpfjrbxljfn77h6ugks54xua";
const LONG_CID: &str = "baguqeeratzs7a7io46dxg55v5f7wzexzrg6cflqgsljnwcztv3y2fyf6rdda";
const GRAPH_CID: &str = "baguqeeraxlmh2plzp7bardxiess6q2xyt6bxy5iczllasyqel5tbcwsoqrua";

fn triple(predicate: &str, value: &str, lang: Option<&str>) -> Triple {
    Triple {
        subject: "ex:s".to_string(),
        predicate: predicate.to_string(),
        object: RdfValue::Literal(value.to_string(), lang.map(str::to_string)),
    }
}

/// A graph that has one triple twice, and one long enough for a length of
/// two bytes.
fn store() -> (IpldStore, Cid) {
    let mut store = IpldStore::new();
    let one = triple("ex:p", "民法 \"1\"\n", Some("ja"));
    let long = triple("ex:q", &"x".repeat(300), None);
    let graph = store.put_graph(&[one.clone(), long, one]).unwrap();
    (store, graph)
}

fn text(cid: &Cid) -> String {
    cid.to_multiformats().unwrap().to_string()
}

fn data<'a>(store: &'a IpldStore, cid: &str) -> &'a IpldData {
    &store.get(&Cid::parse(cid).unwrap()).unwrap().data
}

#[test]
fn a_triple_is_encoded_as_specified() {
    let (store, _) = store();
    let data = data(&store, TRIPLE_CID);
    assert_eq!(
        String::from_utf8(dag_json(data).unwrap()).unwrap(),
        r#"{"object":{"lang":"ja","value":"民法 \"1\"\n","value_type":"Literal"},"predicate":"ex:p","subject":"ex:s","type":"Triple"}"#
    );
    assert_eq!(
        hex_encode(&dag_cbor(data).unwrap()),
        "a4647479706566547269706c65666f626a656374a3646c616e67626a616576616c75656be6b091e6b3952022\
         31220a6a76616c75655f74797065674c69746572616c677375626a6563746465783a73697072656469636174\
         656465783a70"
    );
}

#[test]
fn a_link_is_encoded_as_specified() {
    let (store, graph) = store();
    assert_eq!(text(&graph), GRAPH_CID);
    let data = data(&store, GRAPH_CID);
    assert_eq!(
        String::from_utf8(dag_json(data).unwrap()).unwrap(),
        format!(
            r#"{{"triples":[{{"/":"{TRIPLE_CID}"}},{{"/":"{LONG_CID}"}},{{"/":"{TRIPLE_CID}"}}],"type":"Graph"}}"#
        )
    );
    let cbor = dag_cbor(data).unwrap();
    assert_eq!(
        text(&Cid::from_bytes(&cbor, "dag-cbor")),
        "bafyreibswlo7sh22coek3qncnpwwbgwxzhmxqjfmpfzjbnx4ijwq24upeu"
    );
}

#[test]
fn keys_have_the_order_of_each_format() {
    // By UTF-16 code units, as in RFC 8785, U+10000 would be before U+FFFF.
    let metadata = [
        ("b", "1"),
        ("aa", "2"),
        ("\u{ffff}", "3"),
        ("\u{10000}", "4"),
    ];
    let node = IpldData::NamedGraph {
        name: "n".to_string(),
        graph_cid: Cid::parse(GRAPH_CID).unwrap(),
        metadata: metadata.map(|(k, v)| (k.to_string(), v.to_string())).into(),
    };
    assert_eq!(
        text(&Cid::from_bytes(&dag_json(&node).unwrap(), "dag-json")),
        "baguqeerarcmmgex3coe2smjfakgccwm6pcftrbcltyrr6fyinastxwqbbvia"
    );
    assert_eq!(
        hex_encode(&dag_cbor(&node).unwrap()),
        "a4646e616d65616e64747970656a4e616d65644772617068686d65746164617461a4616261316261616132\
         63efbfbf613364f090808061346967726170685f636964d82a58260001a9021220bad87d3d797fc2088ee8\
         24a5e86af89f837c7502cad60962045f66115a4e8468"
    );
}

#[test]
fn what_cannot_be_encoded_is_refused() {
    let mut store = IpldStore::new();
    let named = |cid: Cid, key: &str| IpldData::NamedGraph {
        name: "n".to_string(),
        graph_cid: cid,
        metadata: HashMap::from([(key.to_string(), "v".to_string())]),
    };
    let graph = Cid::parse(GRAPH_CID).unwrap();
    assert!(store.put(named(graph.clone(), "/")).is_err());
    assert!(
        store
            .put(named(Cid::new("no-cid", "dag-json"), "k"))
            .is_err()
    );
    assert!(store.is_empty());
    // DAG-CBOR has no reserved key.
    assert!(dag_cbor(&named(graph, "/")).is_ok());
}

#[test]
fn an_archive_is_the_specified_bytes_and_is_read_by_others() {
    let (store, graph) = store();
    let root = graph.to_multiformats().unwrap();
    let blocks = store.blocks(&graph).unwrap();
    let archive = car(&root, &blocks).unwrap();
    assert_eq!(archive.len(), 949);
    assert_eq!(
        legalis_crypto::hash::sha256(&archive).to_hex(),
        "da9dad04c532ccd6e4506edf7782db0849e47a3449cc4baac8794092ff63ee06"
    );

    let read = parse_car(&archive, 1 << 20, 10).unwrap();
    assert_eq!(read.roots, [root]);
    assert_eq!(read.blocks, blocks);
    let cids: Vec<_> = blocks.iter().map(|(cid, _)| cid.to_string()).collect();
    assert_eq!(cids, [GRAPH_CID, TRIPLE_CID, LONG_CID], "each once");

    let mut damaged = archive;
    let last = damaged.len() - 1;
    damaged[last] ^= 1;
    assert!(parse_car(&damaged, 1 << 20, 10).is_err());
}

#[test]
fn a_block_is_of_the_format_its_identifier_names() {
    let (store, _) = store();
    let json = store.export_json().unwrap().replace("dag-json", "dag-cbor");
    assert!(IpldStore::import_json(&json).is_err());
    let relabelled = IpldStore::import_unchecked(&json);
    let mut cid = Cid::parse(TRIPLE_CID).unwrap();
    assert!(store.verify(&cid));
    cid.codec = "dag-cbor".to_string();
    assert!(relabelled.get(&cid).is_some());
    assert!(!relabelled.verify(&cid) && relabelled.blocks(&cid).is_err());
}

/// Written by the code of release 0.1.6 (`ipld.rs` of the tag v0.1.6,
/// compiled in a project of its own): `put_graph` of four triples, a
/// `NamedGraph` with four metadata entries, a `Statute`, `export_json`.
const STORE_V016: &str = include_str!("../../tests/data/ipld-store-v016.json");

#[test]
fn nodes_of_release_0_1_6_keep_their_identifiers() {
    let store = IpldStore::import_json(STORE_V016).unwrap();
    assert_eq!(store.len(), 7);
    for cid in store.list_cids() {
        store.check(&cid).unwrap();
        assert!(cid.matches(&store.block(&cid).unwrap()));
    }
    let named = Cid::new(
        "491058194f24065b2bc9a4b6ae7bb4d4db7ddaf05977ff108e724423c8b2dee0",
        "dag-json",
    );
    let blocks = store.blocks(&named).unwrap();
    assert_eq!(blocks.len(), 6);
    let archive = car(&named.to_multiformats().unwrap(), &blocks).unwrap();
    assert_eq!(parse_car(&archive, 1 << 20, 10).unwrap().blocks, blocks);

    for (from, to) in [("plain", "forged"), ("e-Gov", "forged")] {
        let json = STORE_V016.replace(from, to);
        assert!(IpldStore::import_json(&json).is_err());
        let changed = IpldStore::import_unchecked(&json);
        assert!(changed.check(&named).is_err(), "{from}");
    }
}

/// Written by the same code: `put_graph` and two named graphs with five and
/// nine metadata entries; then that text after `import_json` and
/// `export_json` of release 0.1.6, which changed the order.
const METADATA_V016: &str = include_str!("../../tests/data/ipld-metadata-v016.json");
const METADATA_AGAIN_V016: &str = include_str!("../../tests/data/ipld-metadata-again-v016.json");

#[test]
fn metadata_of_an_older_release_keep_the_order_of_the_document() {
    let mut json = METADATA_V016.to_string();
    // The second time from the text that this release writes.
    for _ in 0..2 {
        let store = IpldStore::import_json(&json).unwrap();
        assert_eq!(store.len(), 5);
        for cid in store.list_cids() {
            store.check(&cid).unwrap();
            assert!(cid.matches(&store.block(&cid).unwrap()));
        }
        json = store.export_json().unwrap();
    }
    for text in ["value 8", "key8"] {
        let forged = METADATA_V016.replace(text, "forged");
        assert!(IpldStore::import_json(&forged).is_err(), "{text}");
    }
    let entry = r#""key8": "value 8","#;
    let twice = METADATA_V016.replace(entry, &format!(r#""key8": "x", {entry}"#));
    assert_ne!(twice, METADATA_V016);
    assert!(IpldStore::import_json(&twice).is_err());
}

#[test]
fn a_node_whose_order_is_lost_is_named_and_the_others_are_imported() {
    let error = IpldStore::import_json(METADATA_AGAIN_V016).unwrap_err();
    assert!(error.to_string().contains("do not match"), "{error}");
    let (store, refused) = IpldStore::import_json_partly(METADATA_AGAIN_V016).unwrap();
    assert_eq!((store.len(), refused.len()), (4, 1));
    for cid in store.list_cids() {
        store.check(&cid).unwrap();
        assert!(!refused.contains_key(&cid.to_string()));
    }
}

#[test]
fn a_node_under_another_key_is_not_imported() {
    let (store, _) = store();
    let mut nodes: serde_json::Value = serde_json::from_str(&store.export_json().unwrap()).unwrap();
    let nodes = nodes.as_object_mut().unwrap();
    let keys: Vec<_> = nodes.keys().cloned().collect();
    let node = nodes.remove(&keys[0]).unwrap();
    nodes.insert(keys[1].clone(), node);
    assert!(IpldStore::import_json(&serde_json::to_string(nodes).unwrap()).is_err());
}

#[test]
fn whatever_is_imported_matches() {
    let (store, _) = store();
    let current = store.export_json().unwrap();
    let config = ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::with_cases(300)
    };
    proptest!(config, |(old: bool, at: prop::sample::Index, len in 0usize..4, new in ".{0,3}")| {
        let mut json: Vec<char> = if old { METADATA_V016 } else { &current }.chars().collect();
        let at = at.index(json.len());
        let end = (at + len).min(json.len());
        json.splice(at..end, new.chars());
        let json: String = json.into_iter().collect();
        if let Ok((store, _)) = IpldStore::import_json_partly(&json) {
            for cid in store.list_cids() {
                prop_assert!(store.verify(&cid));
            }
        }
    });
}

#[test]
fn a_link_comes_back_as_the_uri_of_its_cid() {
    let mut store = IpldStore::new();
    let cid = Cid::parse(GRAPH_CID).unwrap();
    let triple = IpldData::Triple {
        subject: "ex:s".to_string(),
        predicate: "ex:p".to_string(),
        object: IpldValue::Link { cid },
    };
    let triples = vec![store.put(triple).unwrap()];
    let graph = store.put(IpldData::Graph { triples }).unwrap();
    let object = store.get_graph(&graph).unwrap().remove(0).object;
    assert_eq!(object, RdfValue::Uri(format!("ipld://{GRAPH_CID}")));
    // A graph is no triple.
    let triples = vec![graph];
    let graph = store.put(IpldData::Graph { triples }).unwrap();
    assert!(store.get_graph(&graph).is_err());
}

#[test]
fn metadata_of_an_older_release_is_matched_in_every_order() {
    let entries: Vec<_> = (0..5).map(|i| (format!("k{i}"), i.to_string())).collect();
    let graph = Cid::parse(GRAPH_CID).unwrap();
    let json = |order: &[usize]| {
        let members: Vec<_> = order
            .iter()
            .map(|i| format!(r#""{}":"{}""#, entries[*i].0, entries[*i].1))
            .collect();
        let graph = serde_json::to_string(&graph).unwrap();
        let members = members.join(",");
        format!(
            r#"{{"type":"NamedGraph","name":"n","graph_cid":{graph},"metadata":{{{members}}}}}"#
        )
    };
    let node = IpldData::NamedGraph {
        name: "n".to_string(),
        graph_cid: graph.clone(),
        metadata: entries.iter().cloned().collect(),
    };
    let mut tried = 0;
    for code in 0..5usize.pow(5) {
        let order: Vec<_> = (0..5).map(|at| code / 5usize.pow(at) % 5).collect();
        if (0..5).all(|i| order.contains(&i)) {
            let json = json(&order);
            let cid = Cid::from_bytes(json.as_bytes(), "dag-json");
            let graph = LegacyNamedGraph::matching(&cid, &node, Entries::default());
            assert_eq!(
                graph.and_then(|graph| graph.block()),
                Some(json.into_bytes()),
                "{order:?}"
            );
            tried += 1;
        }
    }
    assert_eq!(tried, 120);
    assert!(LegacyNamedGraph::matching(&graph, &node, Entries::default()).is_none());
}

fn values() -> impl Strategy<Value = IpldValue> {
    let link = any::<u64>().prop_map(|n| Cid::from_bytes(&n.to_be_bytes(), "dag-cbor"));
    prop_oneof![
        any::<String>().prop_map(|uri| IpldValue::Uri { uri }),
        any::<(String, Option<String>)>()
            .prop_map(|(value, lang)| IpldValue::Literal { value, lang }),
        any::<(String, String)>()
            .prop_map(|(value, datatype)| IpldValue::TypedLiteral { value, datatype }),
        link.prop_map(|cid| IpldValue::Link { cid }),
    ]
}

#[test]
fn both_encodings_are_the_same_node_to_another_reader() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let node = MockIpfsNode::start().unwrap();
    let client = KuboClient::new(&node.client_options(), &node.rpc_url()).unwrap();
    // The reader of legalis-net refuses keys out of order and lengths that
    // are not the shortest, and writes canonical DAG-JSON.
    let same = |data: &IpldData| {
        let cbor = dag_cbor(data).unwrap();
        let cid = Cid::from_bytes(&cbor, "dag-cbor")
            .to_multiformats()
            .unwrap();
        node.put_raw(&cid, &cbor);
        let read = runtime
            .block_on(client.dag_get_json(&cid, Verification::Verify))
            .unwrap();
        assert_eq!(read.into_bytes(), dag_json(data).unwrap());
    };
    let config = ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::with_cases(64)
    };
    let metadata = proptest::collection::hash_map("[^/]{0,30}", any::<String>(), 0..30);
    proptest!(config, |(subject: String, object in values(), metadata in metadata, links in 0u64..300)| {
        let link = |n: u64| Cid::from_bytes(&n.to_be_bytes(), "dag-json");
        same(&IpldData::Triple { subject: subject.clone(), predicate: "p".to_string(), object });
        same(&IpldData::Graph { triples: (0..links).map(link).collect() });
        same(&IpldData::NamedGraph { name: subject.clone(), graph_cid: link(0), metadata });
        same(&IpldData::Statute { id: subject.clone(), title: subject, graph_cid: link(1) });
    });
}
