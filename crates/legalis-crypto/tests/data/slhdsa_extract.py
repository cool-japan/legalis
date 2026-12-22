"""Trims the NIST ACVP SLH-DSA (FIPS 205) JSON files into the line-oriented
vector files used by the SLH-DSA known-answer tests.

Source: https://github.com/usnistgov/ACVP-Server/tree/master/gen-val/json-files
  SLH-DSA-keyGen-FIPS205/internalProjection.json
  SLH-DSA-sigGen-FIPS205/internalProjection.json
  SLH-DSA-sigVer-FIPS205/internalProjection.json
(these are NIST's published ACVP sample vectors; the commit is written into
each output header).

Usage: python3 -I slhdsa_extract.py <keyGen.json> <sigGen.json> <sigVer.json> <commit> <out dir>

Output (one vector per line, fields separated by one space, '-' = empty):
  slhdsa_keygen.txt  set tcId skSeed skPrf pkSeed pk               (2 per set)
  slhdsa_siggen.txt  set tcId deterministic sk msg ctx addRand sig
      external / pure only: one deterministic vector for every set, plus one
      hedged (additionalRandomness) vector for the 128s / 128f sets
  slhdsa_sigver.txt  set tcId passed pk msg ctx sig
      external / pure only, 128s / 128f sets: for 128s one vector per
      distinct NIST reason (valid, modified message, modified signature,
      too small, too large, ...), for 128f one valid and one invalid
"""
import json
import os
import sys


def h(v):
    return v.lower() if v else "-"


def main():
    kg, sg, sv, commit, out = sys.argv[1:6]
    head = "# NIST ACVP-Server %s, %s\n"
    with open(os.path.join(out, "slhdsa_keygen.txt"), "w") as f:
        f.write(head % (commit, "SLH-DSA-keyGen-FIPS205/internalProjection.json"))
        for g in json.load(open(kg))["testGroups"]:
            for t in g["tests"][:2]:
                f.write(" ".join([g["parameterSet"], str(t["tcId"]), h(t["skSeed"]), h(t["skPrf"]), h(t["pkSeed"]), h(t["pk"])]) + "\n")
    with open(os.path.join(out, "slhdsa_siggen.txt"), "w") as f:
        f.write(head % (commit, "SLH-DSA-sigGen-FIPS205/internalProjection.json"))
        for g in json.load(open(sg))["testGroups"]:
            if g["signatureInterface"] != "external" or g["preHash"] != "pure":
                continue
            small = "128" in g["parameterSet"]
            if not g["deterministic"] and not small:
                continue
            t = g["tests"][0]
            f.write(" ".join([g["parameterSet"], str(t["tcId"]), "1" if g["deterministic"] else "0", h(t["sk"]), h(t["message"]), h(t.get("context")), h(t.get("additionalRandomness")), h(t["signature"])]) + "\n")
    with open(os.path.join(out, "slhdsa_sigver.txt"), "w") as f:
        f.write(head % (commit, "SLH-DSA-sigVer-FIPS205/internalProjection.json"))
        for g in json.load(open(sv))["testGroups"]:
            if g["signatureInterface"] != "external" or g["preHash"] != "pure" or "128" not in g["parameterSet"]:
                continue
            seen = set()
            for t in g["tests"]:
                # One vector per distinct reason; the "f" sets only a valid
                # and an invalid one (their signatures are large).
                reason = t.get("reason", "")
                key = reason if g["parameterSet"].endswith("s") else t["testPassed"]
                if key in seen:
                    continue
                seen.add(key)
                f.write("# tcId %d: %s\n" % (t["tcId"], t.get("reason", "")))
                f.write(" ".join([g["parameterSet"], str(t["tcId"]), "1" if t["testPassed"] else "0", h(t["pk"]), h(t["message"]), h(t.get("context")), h(t["signature"])]) + "\n")


main()
