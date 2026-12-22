"""Cross-check helper for tests/opentimestamps_interop.rs.

Runs the reference implementation (python-opentimestamps, installed with
`pip install opentimestamps-client`) on proofs written by legalis-net and
writes proofs for legalis-net to read.

  check <proof.ots> <header_hex> <height>
      Deserialize the proof, re-serialize it (must be byte-identical),
      find the Bitcoin attestation at <height>, and check it against the
      80-byte header with the reference verify_against_blockheader.
      Prints "ok <file digest hex> <block time>".

  make <out.ots> <document>
      Build a proof for <document> offline: nonce, a Merkle tree with two
      other leaves, every operation kind, a pending attestation and an
      unknown attestation; print the hex of the message the Bitcoin
      attestation at height 777 is attached to.
"""

import sys

from bitcoin.core import CBlockHeader
from opentimestamps.core.notary import (
    BitcoinBlockHeaderAttestation,
    PendingAttestation,
    UnknownAttestation,
)
from opentimestamps.core.op import (
    OpAppend,
    OpHexlify,
    OpKECCAK256,
    OpPrepend,
    OpReverse,
    OpRIPEMD160,
    OpSHA1,
    OpSHA256,
)
from opentimestamps.core.serialize import (
    BytesDeserializationContext,
    BytesSerializationContext,
)
from opentimestamps.core.timestamp import (
    DetachedTimestampFile,
    Timestamp,
    make_merkle_tree,
)


def check(path, header_hex, height):
    data = open(path, "rb").read()
    proof = DetachedTimestampFile.deserialize(BytesDeserializationContext(data))
    ctx = BytesSerializationContext()
    proof.serialize(ctx)
    if ctx.getbytes() != data:
        print("reserialization differs")
        return 1
    header = CBlockHeader.deserialize(bytes.fromhex(header_hex))
    for msg, attestation in proof.timestamp.all_attestations():
        if isinstance(attestation, BitcoinBlockHeaderAttestation) and attestation.height == height:
            block_time = attestation.verify_against_blockheader(msg, header)
            print("ok", proof.file_digest.hex(), block_time)
            return 0
    print("no bitcoin attestation at", height)
    return 1


def make(out, document):
    with open(document, "rb") as fd:
        proof = DetachedTimestampFile.from_fd(OpSHA256(), fd)
    leaf = proof.timestamp.ops.add(OpAppend(b"\x01" * 16)).ops.add(OpSHA256())
    others = [Timestamp(bytes([i]) * 32) for i in (2, 3)]
    tip = make_merkle_tree([leaf] + others)
    # Every other operation kind on a side branch with a pending attestation.
    side = (
        tip.ops.add(OpRIPEMD160())
        .ops.add(OpSHA1())
        .ops.add(OpKECCAK256())
        .ops.add(OpHexlify())
        .ops.add(OpReverse())
        .ops.add(OpPrepend(b"side"))
    )
    side.attestations.add(PendingAttestation("https://alice.btc.calendar.opentimestamps.org"))
    side.attestations.add(UnknownAttestation(b"\x01\x02\x03\x04\x05\x06\x07\x08", b"payload"))
    final = tip.ops.add(OpSHA256())
    final.attestations.add(BitcoinBlockHeaderAttestation(777))
    ctx = BytesSerializationContext()
    proof.serialize(ctx)
    open(out, "wb").write(ctx.getbytes())
    print(final.msg.hex())
    return 0


if __name__ == "__main__":
    if sys.argv[1] == "check":
        sys.exit(check(sys.argv[2], sys.argv[3], int(sys.argv[4])))
    sys.exit(make(sys.argv[2], sys.argv[3]))
