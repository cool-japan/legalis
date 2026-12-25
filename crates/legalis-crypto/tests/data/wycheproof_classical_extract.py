"""Trims C2SP Wycheproof JSON files into the line-oriented vector files used
by the classical (ECDSA / RSA) known-answer tests.

Source: https://github.com/C2SP/wycheproof/tree/main/testvectors_v1
  ecdsa_secp256r1_sha256_test.json, ecdsa_secp256r1_sha256_p1363_test.json,
  ecdsa_secp384r1_sha384_test.json, ecdsa_secp384r1_sha384_p1363_test.json,
  rsa_signature_{2048_sha256,3072_sha384,4096_sha512}_test.json,
  rsa_pss_{2048_sha256_mgf1_32,4096_sha384_mgf1_48,
           4096_sha512_mgf1_64}_test.json,
  rsa_oaep_2048_sha256_mgf1sha256_test.json

Usage: python3 -I wycheproof_classical_extract.py <dir with the JSON files> <commit> <out dir>

Output (fields separated by one space, '-' = empty):
  wycheproof_ecdsa.txt   G <curve> <der|p1363> <SPKI DER hex>
                         T <tcId> <valid|invalid|acceptable> <msg> <sig>
  wycheproof_rsa_sig.txt G <pkcs1|pss> <SHA-n> <sLen or -> <SPKI DER hex>
                         T <tcId> <result> <msg> <sig>
  wycheproof_rsa_oaep.txt G <PKCS#8 DER hex>
                         T <tcId> <result> <msg> <ct>   (empty label only)
"""
import json
import os
import sys


def h(v):
    return v if v else "-"


def main():
    src, commit, out = sys.argv[1:4]
    load = lambda n: json.load(open(os.path.join(src, n + ".json")))
    with open(os.path.join(out, "wycheproof_ecdsa.txt"), "w") as f:
        f.write("# C2SP Wycheproof %s testvectors_v1\n" % commit)
        for name, curve, fmt in [
            ("ecdsa_secp256r1_sha256_test", "P-256", "der"),
            ("ecdsa_secp256r1_sha256_p1363_test", "P-256", "p1363"),
            ("ecdsa_secp384r1_sha384_test", "P-384", "der"),
            ("ecdsa_secp384r1_sha384_p1363_test", "P-384", "p1363"),
        ]:
            for g in load(name)["testGroups"]:
                f.write("G %s %s %s\n" % (curve, fmt, g["publicKeyDer"]))
                for t in g["tests"]:
                    f.write("T %d %s %s %s\n" % (t["tcId"], t["result"], h(t["msg"]), h(t["sig"])))
    with open(os.path.join(out, "wycheproof_rsa_sig.txt"), "w") as f:
        f.write("# C2SP Wycheproof %s testvectors_v1\n" % commit)
        for name, scheme in [
            ("rsa_signature_2048_sha256_test", "pkcs1"),
            ("rsa_signature_3072_sha384_test", "pkcs1"),
            ("rsa_signature_4096_sha512_test", "pkcs1"),
            ("rsa_pss_2048_sha256_mgf1_32_test", "pss"),
            ("rsa_pss_4096_sha384_mgf1_48_test", "pss"),
            ("rsa_pss_4096_sha512_mgf1_64_test", "pss"),
        ]:
            for g in load(name)["testGroups"]:
                if scheme == "pss" and g["mgfSha"] != g["sha"]:
                    continue
                f.write("G %s %s %s %s\n" % (scheme, g["sha"], g.get("sLen", "-"), g["publicKeyDer"]))
                for t in g["tests"]:
                    f.write("T %d %s %s %s\n" % (t["tcId"], t["result"], h(t["msg"]), h(t["sig"])))
    with open(os.path.join(out, "wycheproof_rsa_oaep.txt"), "w") as f:
        f.write("# C2SP Wycheproof %s testvectors_v1\n" % commit)
        for g in load("rsa_oaep_2048_sha256_mgf1sha256_test")["testGroups"]:
            f.write("G %s\n" % g["privateKeyPkcs8"])
            for t in g["tests"]:
                f.write("T %d %s %s %s" % (t["tcId"], t["result"], h(t["msg"]), h(t["ct"])))
                f.write(" %s\n" % t["label"] if t["label"] else "\n")


main()
