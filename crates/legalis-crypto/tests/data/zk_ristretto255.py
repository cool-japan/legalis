#!/usr/bin/env python3
"""Independent reference for legalis_crypto::zk.

A from-scratch Python implementation of ristretto255 (RFC 9496: decode,
encode, the element-derivation one-way map) on top of plain integer
arithmetic, plus the derivations that are specific to legalis-crypto:

* the generators (SHA-512 transcript -> one-way map),
* Pedersen commitments `value*G + blinding*H`,
* the text-attribute hash to a scalar,
* a verifier for version-1 proofs: the Fiat-Shamir transcript, the sigma
  protocols with AND / OR composition, the aggregated Bulletproofs range
  proof (checked the textbook way: the two equations of the paper and a
  generator-folding inner-product argument, not the single multi-scalar
  multiplication the Rust code uses), and the statement layer for the
  predicates of the vectors.

It writes `zk_ristretto255.txt`, which the Rust tests compare against
curve25519-dalek and the crate's own code. The proofs in PROOF_VECTORS
were made by the Rust prover (`print_proof_vectors` in `tests/zk.rs`);
this script refuses to write them unless its own verifier accepts each of
them and rejects a damaged copy. Nothing here imports a cryptography
library; only `hashlib.sha512` is used.

    python3 zk_ristretto255.py > zk_ristretto255.txt
"""

import hashlib

P = 2**255 - 19
L = 2**252 + 27742317777372353535851937790883648493


def inv(x):
    return pow(x, P - 2, P)


D = (-121665 * inv(121666)) % P
SQRT_M1 = pow(2, (P - 1) // 4, P)
assert SQRT_M1 * SQRT_M1 % P == P - 1


def is_neg(x):
    return (x % P) & 1


def ct_abs(x):
    x %= P
    return (P - x) % P if is_neg(x) else x


def sqrt_ratio_m1(u, v):
    u %= P
    v %= P
    v3 = v * v * v % P
    v7 = v3 * v3 * v % P
    r = (u * v3) * pow(u * v7, (P - 5) // 8, P) % P
    check = v * r * r % P
    correct = check == u
    flipped = check == (P - u) % P
    flipped_i = check == (P - u) * SQRT_M1 % P
    if flipped or flipped_i:
        r = r * SQRT_M1 % P
    return (correct or flipped), ct_abs(r)


# RFC 9496 section 4.1 constants, each checked against its definition.
SQRT_AD_MINUS_ONE = 25063068953384623474111414158702152701244531502492656460079210482610430750235
INVSQRT_A_MINUS_D = 54469307008909316920995813868745141605393597292927456921205312896311721017578
ONE_MINUS_D_SQ = 1159843021668779879193775521855586647937357759715417654439879720876111806838
D_MINUS_ONE_SQ = 40440834346308536858101042469323190826248399146238708352240133220865137265952
assert D == 37095705934669439343138083508754565189542113879843219016388785533085940283555
assert SQRT_M1 == 19681161376707505956807079304988542015446066515923890162744021073123829784752
assert SQRT_AD_MINUS_ONE * SQRT_AD_MINUS_ONE % P == (-D - 1) % P
assert INVSQRT_A_MINUS_D * INVSQRT_A_MINUS_D % P * ((-1 - D) % P) % P == 1
assert ONE_MINUS_D_SQ == (1 - D * D) % P
assert D_MINUS_ONE_SQ == (D - 1) * (D - 1) % P


def decode(data):
    """RFC 9496 section 4.3.1; returns None for an invalid encoding."""
    if len(data) != 32:
        return None
    s = int.from_bytes(data, "little")
    if s >= P or is_neg(s):
        return None
    ss = s * s % P
    u1 = (1 - ss) % P
    u2 = (1 + ss) % P
    u2_sqr = u2 * u2 % P
    v = (-(D * u1 * u1) - u2_sqr) % P
    was_square, invsqrt = sqrt_ratio_m1(1, v * u2_sqr)
    den_x = invsqrt * u2 % P
    den_y = invsqrt * den_x * v % P
    x = ct_abs(2 * s * den_x)
    y = u1 * den_y % P
    t = x * y % P
    if (not was_square) or is_neg(t) or y == 0:
        return None
    return (x, y, 1, t)


def encode(point):
    """RFC 9496 section 4.3.2."""
    x0, y0, z0, t0 = point
    u1 = (z0 + y0) * (z0 - y0) % P
    u2 = x0 * y0 % P
    _, invsqrt = sqrt_ratio_m1(1, u1 * u2 * u2)
    den1 = invsqrt * u1 % P
    den2 = invsqrt * u2 % P
    z_inv = den1 * den2 * t0 % P
    ix0 = x0 * SQRT_M1 % P
    iy0 = y0 * SQRT_M1 % P
    enchanted_denominator = den1 * INVSQRT_A_MINUS_D % P
    rotate = is_neg(t0 * z_inv)
    if rotate:
        x, y, den_inv = iy0, ix0, enchanted_denominator
    else:
        x, y, den_inv = x0, y0, den2
    z = z0
    if is_neg(x * z_inv):
        y = (P - y) % P
    s = ct_abs(den_inv * (z - y))
    return s.to_bytes(32, "little")


def add(p1, p2):
    x1, y1, z1, t1 = p1
    x2, y2, z2, t2 = p2
    a = (y1 - x1) * (y2 - x2) % P
    b = (y1 + x1) * (y2 + x2) % P
    c = t1 * 2 * D * t2 % P
    d = z1 * 2 * z2 % P
    e, f, g, h = (b - a) % P, (d - c) % P, (d + c) % P, (b + a) % P
    return (e * f % P, g * h % P, f * g % P, e * h % P)


IDENTITY = (0, 1, 1, 0)


def mul(k, point):
    k %= L
    acc = IDENTITY
    addend = point
    while k:
        if k & 1:
            acc = add(acc, addend)
        addend = add(addend, addend)
        k >>= 1
    return acc


def elligator_map(t):
    """RFC 9496 section 4.3.4, MAP."""
    r = SQRT_M1 * t * t % P
    u = (r + 1) * ONE_MINUS_D_SQ % P
    v = (-1 - r * D) * (r + D) % P
    was_square, s = sqrt_ratio_m1(u, v)
    s_prime = (P - ct_abs(s * t)) % P
    if not was_square:
        s = s_prime
    c = (P - 1) if was_square else r
    n = (c * (r - 1) * D_MINUS_ONE_SQ - v) % P
    w0 = 2 * s * v % P
    w1 = n * SQRT_AD_MINUS_ONE % P
    w2 = (1 - s * s) % P
    w3 = (1 + s * s) % P
    return (w0 * w3 % P, w2 * w1 % P, w1 * w3 % P, w0 * w2 % P)


def one_way_map(data):
    """RFC 9496 section 4.3.4: 64 uniform bytes to a group element."""
    assert len(data) == 64
    t1 = int.from_bytes(data[:32], "little") & ((1 << 255) - 1)
    t2 = int.from_bytes(data[32:], "little") & ((1 << 255) - 1)
    return add(elligator_map(t1 % P), elligator_map(t2 % P))


BASE_Y = 4 * inv(5) % P
BASE_X = 15112221349535400772501151409588531511454012693041857206046113283949847762202
assert (-BASE_X * BASE_X + BASE_Y * BASE_Y - 1 - D * BASE_X * BASE_X * BASE_Y * BASE_Y) % P == 0
BASE = (BASE_X, BASE_Y, 1, BASE_X * BASE_Y % P)

# Anchors: RFC 9496 Appendix A.1 (the base point) and A.3 (one-way map).
assert encode(BASE).hex() == "e2f2ae0a6abc4e71a884a961c500515f58e30b6aa582dd8db6a65945e08d2d76"
assert encode(IDENTITY) == bytes(32)
ONE_WAY = [
    (
        hashlib.sha512(b"Ristretto is traditionally a short shot of espresso coffee").hexdigest(),
        "3066f82a1a747d45120d1740f14358531a8f04bbffe6a819f86dfe50f44a0a46",
    ),
    (
        "f116b34b8f17ceb56e8732a60d913dd10cce47a6d53bee9204be8b44f6678b27"
        "0102a56902e2488c46120e9276cfe54638286b9e4b3cdb470b542d46c2068d38",
        "f26e5b6f7d362d2d2a94c5d0e7602cb4773c95a2e5c31a64f133189fa76ed61b",
    ),
    (
        "8422e1bbdaab52938b81fd602effb6f89110e1e57208ad12d9ad767e2e25510c"
        "27140775f9337088b982d83d7fcf0b2fa1edffe51952cbe7365e95c86eaf325c",
        "006ccd2a9e6867e6a2c5cea83d3302cc9de128dd2a9a57dd8ee7b9d7ffe02826",
    ),
    (
        "ac22415129b61427bf464e17baee8db65940c233b98afce8d17c57beeb7876c2"
        "150d15af1cb1fb824bbd14955f2b57d08d388aab431a391cfc33d5bafb5dbbaf",
        "f8f0c87cf237953c5890aec3998169005dae3eca1fbb04548c635953c817f92a",
    ),
    (
        "165d697a1ef3d5cf3c38565beefcf88c0f282b8e7dbd28544c483432f1cec767"
        "5debea8ebb4e5fe7d6f6e5db15f15587ac4d4d4a1de7191e0c1ca6664abcc413",
        "ae81e7dedf20a497e10c304a765c1767a42d6e06029758d2d7e8ef7cc4c41179",
    ),
]
for wide, expected in ONE_WAY:
    assert encode(one_way_map(bytes.fromhex(wide))).hex() == expected, wide


def frame(data):
    return len(data).to_bytes(8, "big") + data


def transcript_sha512(domain, fields):
    """legalis_crypto::hash::Transcript with SHA-512."""
    buf = frame(b"legalis-crypto/transcript/v1") + frame(domain.encode())
    for label, value in fields:
        buf += frame(label.encode()) + frame(value)
    return hashlib.sha512(buf).digest()


GENERATORS_DOMAIN = "legalis-crypto/zk/generators/v1"


def generator(family, index):
    digest = transcript_sha512(
        GENERATORS_DOMAIN, [("family", family.encode()), ("index", index.to_bytes(8, "big"))]
    )
    return one_way_map(digest)


def scalar_bytes(k):
    return (k % L).to_bytes(32, "little")


def stream(seed, count):
    out = []
    for i in range(count):
        out.append(hashlib.sha512(seed + i.to_bytes(4, "big")).digest()[:32])
    return out


# ---------------------------------------------------------------------------
# Protocol layer: a verifier for version-1 proofs.
# ---------------------------------------------------------------------------


def neg(point):
    x, y, z, t = point
    return ((-x) % P, y, z, (-t) % P)


def same(p1, p2):
    return encode(p1) == encode(p2)


class Reader:
    """Strict reader: canonical scalars and elements, no trailing bytes."""

    def __init__(self, data):
        self.data, self.at = data, 0

    def take(self, n):
        if self.at + n > len(self.data):
            raise ValueError("truncated")
        out = self.data[self.at : self.at + n]
        self.at += n
        return out

    def u8(self):
        return self.take(1)[0]

    def u16(self):
        return int.from_bytes(self.take(2), "big")

    def u32(self):
        return int.from_bytes(self.take(4), "big")

    def header(self, magic):
        if self.take(4) != magic or self.u8() != 1:
            raise ValueError("magic or version")

    def scalar(self):
        k = int.from_bytes(self.take(32), "little")
        if k >= L:
            raise ValueError("non-canonical scalar")
        return k

    def point(self):
        """An element as (its encoding, the point)."""
        data = self.take(32)
        point = decode(data)
        if point is None:
            raise ValueError("invalid element")
        return (data, point)

    def finish(self):
        if self.at != len(self.data):
            raise ValueError("trailing bytes")


class ZkTranscript:
    """The Fiat-Shamir transcript every protocol uses."""

    def __init__(self, family, protocol):
        self.buf = frame(b"legalis-crypto/transcript/v1") + frame(family.encode())
        self.append("protocol", protocol.encode())
        self.append_u64("version", 1)
        self.append("generators", GENERATORS_DOMAIN.encode())

    def append(self, label, value):
        self.buf += frame(label.encode()) + frame(value)

    def append_u64(self, label, value):
        self.append(label, value.to_bytes(8, "big"))

    def append_scalar(self, label, k):
        self.append(label, scalar_bytes(k))

    def challenge(self, label):
        self.append("challenge", label.encode())
        return int.from_bytes(hashlib.sha512(self.buf).digest(), "little") % L


def absorb_context(t, context):
    domain, subject, nonce = context
    t.append("context-domain", domain)
    t.append("context-subject", subject)
    t.append_u64("context-nonce-present", 0 if nonce is None else 1)
    t.append("context-nonce", nonce or b"")


def element(point):
    return (encode(point), point)


G = element(generator("pedersen-value", 0))
H = element(generator("pedersen-blinding", 0))
Q = generator("inner-product-q", 0)


# A formula is ("leaf", witness count, [(target, [(witness index, base)])]),
# ("and", [children]) or ("or", [children]); targets and bases are elements.


def sigma_absorb(t, formula):
    if formula[0] == "leaf":
        t.append_u64("sigma-leaf", formula[1])
        t.append_u64("sigma-equations", len(formula[2]))
        for target, terms in formula[2]:
            t.append("sigma-target", target[0])
            t.append_u64("sigma-terms", len(terms))
            for index, base in terms:
                t.append_u64("sigma-witness", index)
                t.append("sigma-base", base[0])
    else:
        t.append_u64("sigma-and" if formula[0] == "and" else "sigma-or", len(formula[1]))
        for child in formula[1]:
            sigma_absorb(t, child)


def sigma_recompute(formula, challenge, branch_challenges, responses, out):
    """The commitments a prover must have sent: sum z_j*B_j - c*P."""
    if formula[0] == "leaf":
        z = [next(responses) for _ in range(formula[1])]
        for target, terms in formula[2]:
            acc = mul(-challenge, target[1])
            for index, base in terms:
                acc = add(acc, mul(z[index], base[1]))
            out.append(acc)
    elif formula[0] == "and":
        for child in formula[1]:
            sigma_recompute(child, challenge, branch_challenges, responses, out)
    else:
        own = [next(branch_challenges) for _ in range(len(formula[1]) - 1)]
        own.append((challenge - sum(own)) % L)
        for child, c in zip(formula[1], own):
            sigma_recompute(child, c, branch_challenges, responses, out)


def read_sigma(r):
    challenge = r.scalar()
    branch_challenges = [r.scalar() for _ in range(r.u16())]
    responses = [r.scalar() for _ in range(r.u16())]
    return challenge, branch_challenges, responses


def sigma_verify(t, formula, body):
    challenge, branch_challenges, responses = body
    sigma_absorb(t, formula)
    out = []
    branch_iter, response_iter = iter(branch_challenges), iter(responses)
    try:
        sigma_recompute(formula, challenge, branch_iter, response_iter, out)
    except StopIteration:
        return False
    if next(branch_iter, None) is not None or next(response_iter, None) is not None:
        return False
    t.append_u64("sigma-commitments", len(out))
    for commitment in out:
        t.append("sigma-commitment", encode(commitment))
    return t.challenge("sigma") == challenge


def read_bulletproof(r):
    a, s, t1, t2 = r.point(), r.point(), r.point(), r.point()
    t_x, tau_x, mu = r.scalar(), r.scalar(), r.scalar()
    rounds = r.u8()
    if not 3 <= rounds <= 12:
        raise ValueError("rounds")
    halvings = [(r.point(), r.point()) for _ in range(rounds)]
    return a, s, t1, t2, t_x, tau_x, mu, halvings, r.scalar(), r.scalar()


def bulletproof_verify(t, bits, commitments, body):
    """Bunz et al., "Bulletproofs", section 4.3 (aggregated), checked as
    written: equation (65), then the inner-product argument by folding the
    generators round by round."""
    a_point, s_point, t1, t2, t_x, tau_x, mu, halvings, a, b = body
    padded = 1
    while padded < len(commitments):
        padded *= 2
    size = bits * padded
    if 2 ** len(halvings) != size:
        return False

    t.append_u64("range-bits", bits)
    t.append_u64("range-values", len(commitments))
    t.append_u64("range-padded", padded)
    for commitment in commitments:
        t.append("range-commitment", commitment[0])
    t.append("range-a", a_point[0])
    t.append("range-s", s_point[0])
    y = t.challenge("range-y")
    z = t.challenge("range-z")
    t.append("range-t1", t1[0])
    t.append("range-t2", t2[0])
    x = t.challenge("range-x")
    t.append_scalar("range-t", t_x)
    t.append_scalar("range-tau", tau_x)
    t.append_scalar("range-mu", mu)
    w = t.challenge("range-w")
    if 0 in (y, z, x, w):
        return False

    # t_x*G + tau_x*H = sum_j z^(2+j)*V_j + delta(y,z)*G + x*T1 + x^2*T2
    delta = (z - z * z) * sum(pow(y, i, L) for i in range(size))
    delta -= sum(pow(z, 3 + j, L) for j in range(padded)) * (2**bits - 1)
    left = add(mul(t_x, G[1]), mul(tau_x, H[1]))
    right = add(mul(delta, G[1]), add(mul(x, t1[1]), mul(x * x, t2[1])))
    for j, commitment in enumerate(commitments):
        right = add(right, mul(pow(z, 2 + j, L), commitment[1]))
    if not same(left, right):
        return False

    # P = A + x*S - z*sum G_i + sum (z*y^i + z^(2+j)*2^k)*H'_i - mu*H,
    # with H'_i = y^(-i)*H_i and i = j*bits + k.
    y_inverse = pow(y, L - 2, L)
    g = [generator("bulletproof-g", i) for i in range(size)]
    h = [mul(pow(y_inverse, i, L), generator("bulletproof-h", i)) for i in range(size)]
    p = add(a_point[1], mul(x, s_point[1]))
    for i in range(size):
        j, k = divmod(i, bits)
        p = add(p, mul(-z, g[i]))
        p = add(p, mul(z * pow(y, i, L) + pow(z, 2 + j, L) * 2**k, h[i]))
    p = add(p, mul(-mu, H[1]))

    # Inner-product argument for <l, r> = t_x over (g, h, w*Q).
    q = mul(w, Q)
    p = add(p, mul(t_x, q))
    t.append_u64("ipa-size", size)
    for left_point, right_point in halvings:
        t.append("ipa-l", left_point[0])
        t.append("ipa-r", right_point[0])
        u = t.challenge("ipa-u")
        if u == 0:
            return False
        u_inverse = pow(u, L - 2, L)
        half = len(g) // 2
        g = [add(mul(u_inverse, g[i]), mul(u, g[half + i])) for i in range(half)]
        h = [add(mul(u, h[i]), mul(u_inverse, h[half + i])) for i in range(half)]
        p = add(p, add(mul(u * u, left_point[1]), mul(u_inverse * u_inverse, right_point[1])))
    t.append_scalar("ipa-a", a)
    t.append_scalar("ipa-b", b)
    return same(p, add(add(mul(a, g[0]), mul(b, h[0])), mul(a * b, q)))


def verify_sigma_opening(context, commitment, proof):
    try:
        r = Reader(proof)
        r.header(b"LGZG")
        body = read_sigma(r)
        r.finish()
        target = Reader(commitment).point()
    except ValueError:
        return False
    t = ZkTranscript("legalis-crypto/zk/sigma/v1", "opening")
    absorb_context(t, context)
    t.append("commitment", target[0])
    return sigma_verify(t, ("leaf", 2, [(target, [(0, G), (1, H)])]), body)


def verify_range(context, bits, commitments, proof):
    try:
        r = Reader(proof)
        r.header(b"LGZR")
        if r.u8() != bits or r.u8() != len(commitments):
            return False
        body = read_bulletproof(r)
        r.finish()
        elements = [Reader(c).point() for c in commitments]
    except ValueError:
        return False
    t = ZkTranscript("legalis-crypto/zk/range/v1", "bulletproof")
    absorb_context(t, context)
    return bulletproof_verify(t, bits, elements, body)


def read_context(r):
    domain = r.take(r.u8())
    subject = r.take(r.u16())
    marker = r.u8()
    if marker not in (0, 1):
        raise ValueError("nonce marker")
    nonce = r.take(r.u8()) if marker else None
    return domain, subject, nonce


def verify_statement(statement, attributes, proof):
    """The statement layer, for the two predicates of the vectors:
    `<unsigned attribute> >= <constant>` and `knows <attribute>`."""
    try:
        r = Reader(statement)
        r.header(b"LGZS")
        context = read_context(r)
        predicate = r.take(r.u32())
        r.finish()

        r = Reader(attributes)
        r.header(b"LGZA")
        committed = {}
        for _ in range(r.u16()):
            name = r.take(r.u8())
            kind = r.take(1)
            if kind == b"\x03":  # an amount carries its scale
                kind += r.take(1)
            committed[name] = (kind, r.point())
        r.finish()

        r = Reader(proof)
        r.header(b"LGZP")
        aux = [r.point() for _ in range(r.u16())]
        marker = r.u8()
        if marker not in (0, 1):
            raise ValueError("range marker")
        range_body = read_bulletproof(r) if marker else None
        sigma_body = read_sigma(r)
        r.finish()

        r = Reader(predicate)
        tag = r.u8()
        name = r.take(r.u8())
        kind, commitment = committed[name]
        if tag == 0x06:  # knows
            r.finish()
            if aux or range_body is not None:
                return False
            ranged = []
            formula = ("leaf", 2, [(commitment, [(0, G), (1, H)])])
        elif tag == 0x01:  # compare
            if r.u8() != 6 or r.u8() != 0x01 or kind != b"\x01":
                raise ValueError("only >= on an unsigned attribute is implemented here")
            bound = int.from_bytes(r.take(8), "big")
            r.finish()
            if len(aux) != 1 or range_body is None:
                return False
            # V commits to x - bound; V and (2^64 - 1 - bound)*G - V are
            # both in [0, 2^64), and V - (C - bound*G) is a multiple of H.
            width = 2**64 - 1 - bound
            ranged = [aux[0], element(add(mul(width, G[1]), neg(aux[0][1])))]
            shifted = add(commitment[1], mul(-bound, G[1]))
            link = element(add(aux[0][1], neg(shifted)))
            formula = ("leaf", 1, [(link, [(0, H)])])
        else:
            raise ValueError("predicate not implemented here")
    except (ValueError, KeyError):
        return False

    t = ZkTranscript("legalis-crypto/zk/statement/v1", "statement")
    absorb_context(t, context)
    t.append_u64("binding-present", 0)
    t.append("binding", b"")
    t.append("predicate", predicate)
    t.append_u64("attributes", 1)
    t.append("attribute-name", name)
    t.append("attribute-kind", kind)
    t.append("attribute-commitment", commitment[0])
    t.append_u64("aux-commitments", len(aux))
    for commitment in aux:
        t.append("aux-commitment", commitment[0])
    if range_body is not None and not bulletproof_verify(t, 64, ranged, range_body):
        return False
    return sigma_verify(t, formula, sigma_body)


# Proofs made by the Rust prover (`print_proof_vectors` in tests/zk.rs).
PROOF_VECTORS = [
    "sigma-opening legalis-crypto/test-vector/v1 4a502d434956494c2d373039 - 9018d008c1273f3a650d48cd6de4a4fffae9ddce9da064c4ddeb8b2f93747542 4c475a4701dc406b36cca2ead6f8c4ad70b1cc29ea4e78c92dda9bcbd3343a5837b9f2ca0000000002941260475413d7fc9a62accd97e97a1cfb842a99fd298cc0d1374b13c08bc40a8af6e8ac7ee18bc390caef6a37bd724844767ce19f8838d9bd6c32aec0b94a04",
    "sigma-opening legalis-crypto/test-vector/v1 4a502d434956494c2d373039 5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a a06399bc8cf0536cc0f16bff6822403a3616c44b2b2b0bd0e8ba7711f5d5b73c 4c475a4701d9d4e61192ae339ac560d8837c88c0f809d42b01ea4778c45cb92285f438d90b000000023296560b7fe91d79f285a340299ff3036a8c00b2ace504a91599a5e163e8c00415c1beaf0eed5d04b03bdacffe62f2d1cdda270474ffc469cc4a5f80edb0f103",
    "range legalis-crypto/test-vector/v1 4a502d434956494c2d373039 - 8 a25b279016cf8fe737d9cc7716545bf926327b7a3826ce12f2058b4537f09811 4c475a52010801328323fb6c9dff3e487b577fd62a45dbb28d123e8e942297f402df402d56e35d1244aec6b21744f8b568d2308273c5a102661fce00b5aacbf3d140cdc0a09338827d072a7a05a9285722c379a4e0be9eeafc51a09951b4f5c675a671169b8f08a263605644b7c0d3056be8af41a7282e9bf96ba90ab2e709e49098f3e1b8f80f62f731e49c8cb7ca3eaec8da7b0d54b1b6892ef8b3d93307fd767c37c171c00de17cb20f43744ae0509f189127faf947237be934d7489e10c8a7b24bc0845a0d4d2355d8bde7e361daf03e015fb92f696bb457b18d7c6ca64f81e688f84bd90e039e10643f35c7edfe23be21ffe2641ede1aa29952c6be4fb72fc5e4fbfdf404688430026ac3c0adfd09b9863bb51c2125f986a64deac7f2afeb5ea0d370bf2720baa288bd4e2c20e7c086c80676329c7bbe8d09ff69d173188d87ad2be2769067c074f77cadc7a8d06be005c021272e4e893b744d1b4f3ced713a8c55edcac6295c759c152b3fecb8b80cdec7d398f668c4e4d190f6dd1ebce9f3675d3b7dce6dd0d3bd62fd8bc06a57bac710d4bc8f1e83c8a66a6b7882e64c732317febcd2374ee6e68e30c07b605924ae933574e032b883acfab2278b840c4de45c90443c0b6740ce7e040bd334646fceac6575e4dc38335ba53437e49d2907e306c59f2f0f",
    "range legalis-crypto/test-vector/v1 4a502d434956494c2d373039 - 8 5e73e6548147b43782e08275c8d96531805377cba635bf8bcf386a318c717268,fc5912a05735895c0603e491c8d52ca953b45df8ed08a3fdb607cb9693f3df7b,ac2f2b54711b3712eefd48212be9f410964b3c3afad3c3400b053b02bda40509 4c475a5201080352fab706526907d37e330918866eefe7c809249e5d0068be82d476fec2846a580a0b03bdc7042253a99f9fdea8d20aacb80ab76a352d9eecabdb2961d3ebf62e4ea5883b795702287ef1c3bc00443e25c9c64ccb6142183adced339176d4e460f0c39363e9424ac9f5b5445a07c4cf2e853defc85429a56cf767a1b7cac56923561bd99321413d9b5f8994b472970bc1455daa6be90ad85c3ec705cd7c702f0da2d5a60987263f10db8e543fddde262dde7c4b0545f78372a7c7af341386a00c56e69579ea41297590d221b67af6f1c815877a50282ddfb86d47565627fa570f05bcfe10d56c2b9b1c18c79dd5e180c7ac629c457242c4b37a062e39331462731bf80177c652d5e86ea6e051fcab734710a2f3db14b2b086285260a14f8703390eaab79a0b3bfacdf0091cc0665330ad901b8b46f94f9b85357df301867b5ff2488637b01ca2950239d31e7f0eccf446fd3459c984682198edee787896ed803c5a8effea97d06c3ba9d1039c6fcf9c5ce05f007850ac86229b1d41c5943694111be67ab5fc7cf0f70efdb03deb04d06cc8bde2bbad0f5e150b68bb607f9a5856363c1f2ed250947cf19938f306abde64d59edbcb842a4b418328173a30726bcf7742de106a7f91e9ed9d8b5e5353a11078bfecf18dc00fae10ed4185c2f879c82cc6d3a415a2c557c0e7940922a1c8af6645751f0121de320c5084caa579bb3d0866d707d523d653f0123a1188570a8fdc607642c5d599d1d559a986dca70edb17b2be7b136f546c77317ffa674726936ae5aba0447d0a477634c5bb88992b0709e0ac10de3fadd802c5dce2eafabadd38d7a897582487e9c41a1d687f832a8200",
    "statement 4c475a53011d6c6567616c69732d63727970746f2f746573742d766563746f722f7631000c4a502d434956494c2d37303901105a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a0000000f010361676506010000000000000012 4c475a410100020361676501d8a376fd3b160ca291b2291ded485be432fe995e1929cd0ee242a29259e0783507636f756e74727906c8cbfccfe5cfea9825f43a044910264b1b38e70e09e96cbf2e567170cbc9666a 4c475a500100017c5e3ad8650d863a929fb4b19f7ac0a560829915cc7d0d896b59e4772783f868014e3854945c4a47c44d8f3b8691407d595d4e68526fc816c3c8c1d27dfdc77447d2788f4ac856ec2cfbb7acf0a983227fb1375ac63733f04cfc7cd01efba67018e2c4a99d2227792ea746487bbd167d0e2f2f492bdb47bb6e246a621a3798bc46320c936616653290adbfb531354c4a8b3b3807e513e75cc4a169839df13ebb32cb4e44b028d34fcc62f4a28287d9148ed36151220234a7c90683fc82c34a880c5e0f71dfd0210b9e2e50e0952f20ec0332d41aac7c00219ff071a7e9469e5b0b694791a9defd25ae5a94c618115e530d96c4713cd4e67858cf9ed1bb9f38e20f07f09f837230a79c50b2797150cdea89a9e3f5cb307f6a43caeed9b05e47cef849b68057885445aa42e42c1f708b3bb23e774d94904abb425a8d232a2267aa0a0972f547af76cb7a53cfac66d81f95eb4e7ca7353e902b9fba95e3159a98af9e15de975aaef79af8117034bb1a4ec3a5405c40caf362c8743268cdaaf627fe61279cda2a00359e85a3d6e9df6d26f6fe08f1365800ee8eba2519f63e0cd053d2516a9ccc41c37942669f964924c9387d1bda911ab6288bbc8ac8354392bfb51707941560569ef2924697731fef6ac1324ee2832102c4a5590f81bd58c238825602d8c8963b60e0941076e255ee092d926f06f8b2fae29279318d9c37f0d4c6110fe8c6a843130fd6755dff00dbadd5a3d049ba2578ad9c1f323d592ef83956f31fb6c44cded109a180fd353870e8701a8b3ba90d89b1d8ff8628fa80823c8eca1394308b0284f9839d8e88b202473d8ef20ae0e7f53e2da6155aa3f32cb5d9d93c1e2db92484dfd2047ab0d8469fae45385287309f5f7a41b0375106d0b91e21600af1c7f20bbbf7972d3026d701310b11fa1bcb78b440584198221c64cd2d1e78fe6e2fe0366a49cbd65b7f07a0be0a1153f0291b92a8628ed9588d9bea32172259037114d07cbbb73f5a2ccebef3c6b314da312f1b9316a127115869d563220d662fff9422b614313d27cc5173f280469136f8266821fd67dee5e67ccda190059d7ba699f9830b66c4f82155e0fd9bb49ef07fbaac1d71c6bcf61135c266d00500000001b48674b22ddba4197c2b5d16a937fc7bee8da1ef93b4f86c6bc3e88db829110e",
    "statement 4c475a53011d6c6567616c69732d63727970746f2f746573742d766563746f722f7631000c4a502d434956494c2d37303901105a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a000000090607636f756e747279 4c475a410100020361676501d8a376fd3b160ca291b2291ded485be432fe995e1929cd0ee242a29259e0783507636f756e74727906c8cbfccfe5cfea9825f43a044910264b1b38e70e09e96cbf2e567170cbc9666a 4c475a5001000000a91fd536801d0541aa519491493000e9eabe0d08fb055e1b88f8530c796d6a07000000020e926506fa5f4c38a604ca2f60c7ef9d34557f52c25255bd94484d7a9843470e95c1d22ed6a72cfe6db48f7e797e3fcb3546ed278ee9748bdb26921811e09c03",
]


def unhex(text):
    return b"" if text == "-" else bytes.fromhex(text)


def check_proof_vector(line):
    """True if this script's verifier accepts the proof of the line."""
    fields = line.split(" ")
    if fields[0] == "statement":
        return verify_statement(*(unhex(f) for f in fields[1:4]))
    context = (fields[1].encode(), unhex(fields[2]), None if fields[3] == "-" else unhex(fields[3]))
    if fields[0] == "sigma-opening":
        return verify_sigma_opening(context, unhex(fields[4]), unhex(fields[5]))
    if fields[0] == "range":
        commitments = [unhex(c) for c in fields[5].split(",")]
        return verify_range(context, int(fields[4]), commitments, unhex(fields[6]))
    raise ValueError(fields[0])


def damage(line):
    """The line with one bit of its proof flipped (in a response scalar,
    so that the encoding stays canonical)."""
    head, _, proof = line.rpartition(" ")
    raw = bytearray.fromhex(proof)
    raw[-20] ^= 0x04
    return head + " " + raw.hex()


def main():
    print("# Generated by zk_ristretto255.py - do not edit by hand.")
    print("# multiple <k> <encoding of k*B>          (RFC 9496 A.1)")
    acc = IDENTITY
    for k in range(17):
        print("multiple", k, encode(acc).hex())
        acc = add(acc, BASE)

    print("# oneway <64 uniform bytes> <encoding>    (RFC 9496 A.3)")
    for wide, expected in ONE_WAY:
        print("oneway", wide, expected)

    print("# generator <family> <index> <encoding>")
    g = generator("pedersen-value", 0)
    h = generator("pedersen-blinding", 0)
    print("generator pedersen-value 0", encode(g).hex())
    print("generator pedersen-blinding 0", encode(h).hex())
    print("generator inner-product-q 0", encode(generator("inner-product-q", 0)).hex())
    for i in range(4):
        print("generator bulletproof-g", i, encode(generator("bulletproof-g", i)).hex())
    for i in range(4):
        print("generator bulletproof-h", i, encode(generator("bulletproof-h", i)).hex())

    print("# commit <value scalar> <blinding scalar> <encoding of value*G + blinding*H>")
    cases = [
        (0, 1),
        (18, 7),
        (2**64 - 1, L - 1),
        (L - 5, 0x1234567890ABCDEF1234567890ABCDEF),
        (
            int.from_bytes(hashlib.sha512(b"value").digest(), "little") % L,
            int.from_bytes(hashlib.sha512(b"blinding").digest(), "little") % L,
        ),
    ]
    for value, blinding in cases:
        point = add(mul(value, g), mul(blinding, h))
        print("commit", scalar_bytes(value).hex(), scalar_bytes(blinding).hex(), encode(point).hex())

    print("# text <utf-8 hex> <scalar>")
    for text in ["", "JP", "active", "\u65e5\u672c", "x" * 200]:
        digest = transcript_sha512(
            "legalis-crypto/zk/attribute-text/v1", [("text", text.encode())]
        )
        scalar = int.from_bytes(digest, "little") % L
        print("text", text.encode().hex() or "-", scalar_bytes(scalar).hex())

    print("# decode <32 bytes> <ok|bad>")
    seen = set()

    def emit(data):
        if data in seen:
            return
        seen.add(data)
        print("decode", data.hex(), "ok" if decode(data) is not None else "bad")

    for data in stream(b"random strings", 150):
        emit(data)
    for i, seed in enumerate(stream(b"multiples", 60)):
        k = int.from_bytes(seed, "little") % L
        valid = encode(mul(k, BASE))
        assert decode(valid) is not None
        emit(valid)
        s = int.from_bytes(valid, "little")
        # The same field element, written non-canonically (s + p).
        if s + P < 2**256:
            emit((s + P).to_bytes(32, "little"))
        # The negative of s.
        emit(((P - s) % P).to_bytes(32, "little"))
        # The top bit set.
        emit((s | (1 << 255)).to_bytes(32, "little"))
        # One low bit flipped.
        emit((s ^ (1 << (1 + i % 200))).to_bytes(32, "little"))
    for s in [0, 1, 2, P - 1, P, P + 1, 2**255 - 1, 2**256 - 1, D, SQRT_M1, 2**255 - 20]:
        emit((s % 2**256).to_bytes(32, "little"))

    print("# sigma-opening <context domain> <subject> <nonce> <commitment> <proof>")
    print("# range <context domain> <subject> <nonce> <bits> <commitment,...> <proof>")
    print("# statement <statement> <committed attributes> <proof>")
    for line in PROOF_VECTORS:
        assert check_proof_vector(line), line[:60]
        assert not check_proof_vector(damage(line)), line[:60]
        print(line)


if __name__ == "__main__":
    main()
