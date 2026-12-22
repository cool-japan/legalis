# Writes rsa_2048_private_jwk.json: the RSA private JWK (RFC 7518 6.3.2)
# of test_rsa_2048.pk8.pem, computed by python `cryptography`, as an
# independent check of ClassicalPrivateKey::to_jwk / from_jwk.
# Usage: python3 -I rsa_private_jwk.py test_rsa_2048.pk8.pem > rsa_2048_private_jwk.json
import base64
import json
import sys

from cryptography.hazmat.primitives import serialization

k = serialization.load_pem_private_key(open(sys.argv[1], "rb").read(), None)
pn = k.private_numbers()
pub = pn.public_numbers


def b(x):
    n = (x.bit_length() + 7) // 8
    return base64.urlsafe_b64encode(x.to_bytes(n, "big")).rstrip(b"=").decode()


print(json.dumps({"d": b(pn.d), "dp": b(pn.dmp1), "dq": b(pn.dmq1), "e": b(pub.e),
                  "kty": "RSA", "n": b(pub.n), "p": b(pn.p), "q": b(pn.q),
                  "qi": b(pn.iqmp)}, separators=(",", ":"), sort_keys=True))
