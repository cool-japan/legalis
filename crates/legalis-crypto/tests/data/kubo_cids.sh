#!/bin/sh
# Regenerates kubo_cids.txt with a throwaway kubo (go-ipfs) container. No
# port is published; the node never joins the network (offline commands).
# Usage: sh kubo_cids.sh > kubo_cids.txt
set -eu
docker run --rm --name "legalis-2c-kubo-$$" --entrypoint sh ipfs/kubo:latest -c '
set -eu
ipfs init --profile test >/dev/null 2>&1
echo "# kubo $(ipfs version --number): block put / add outputs for known content"
emit() { # name content-hex codec mhtype
  printf "%s" "$2" | xxd -r -p > /tmp/in
  cid=$(ipfs block put --cid-codec "$3" --mhtype "$4" /tmp/in)
  printf "block\t%s\t%s\t%s\t%s\t%s\n" "$1" "$2" "$3" "$4" "$cid"
}
for mh in sha2-256 sha2-512 sha3-256 keccak-256 blake3; do
  emit empty "" raw "$mh"
  emit hello 68656c6c6f20776f726c640a raw "$mh"
done
emit json 7b2273746174757465223a224a502d434956494c2d373039227d json sha2-256
emit dagcbor a1617801 dag-cbor sha2-256
emit dagjson 7b2261223a317d dag-json sha2-256
# CIDv0 of a small file: the dag-pb node bytes and its CIDv0 / CIDv1 forms.
printf "hello world\n" > /tmp/f
v0=$(ipfs add -Q --cid-version 0 /tmp/f)
node=$(ipfs block get "$v0" | xxd -p | tr -d "\n")
printf "dagpb\tfile-hello\t%s\t%s\t%s\n" "$node" "$v0" "$(ipfs cid format -v 1 -b base32 "$v0")"
raw=$(ipfs add -Q --raw-leaves --cid-version 1 /tmp/f)
printf "rawleaf\tfile-hello\t%s\n" "$raw"
for b in base16 base16upper base32upper base58btc base64 base64url base64pad base64urlpad base32pad; do
  printf "format\t%s\t%s\t%s\n" "$raw" "$b" "$(ipfs cid format -b "$b" "$raw")"
done
'
