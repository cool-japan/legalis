# Independent RFC 6962 reference (straight from the recursive definitions in
# RFC 6962 §2.1 / RFC 9162 §2.1). Writes vectors for the Rust tests.
import hashlib, sys
def H(b): return hashlib.sha256(b).digest()
CT = [b"", b"\x00", b"\x10", b"\x20\x21", b"\x30\x31", b"\x40\x41\x42\x43",
      bytes(range(0x50,0x58)), bytes(range(0x60,0x70))]
def leaf(i): return CT[i] if i < len(CT) else b"leaf-%d" % i
def k_of(n):
    k = 1
    while k * 2 < n: k *= 2
    return k
def mth(D):
    n = len(D)
    if n == 0: return H(b"")
    if n == 1: return H(b"\x00" + D[0])
    k = k_of(n)
    return H(b"\x01" + mth(D[:k]) + mth(D[k:]))
def path(m, D):
    n = len(D)
    if n <= 1: return []
    k = k_of(n)
    if m < k: return path(m, D[:k]) + [mth(D[k:])]
    return path(m - k, D[k:]) + [mth(D[:k])]
def subproof(m, D, b):
    n = len(D)
    if m == n: return [] if b else [mth(D)]
    k = k_of(n)
    if m <= k: return subproof(m, D[:k], b) + [mth(D[k:])]
    return subproof(m - k, D[k:], False) + [mth(D[:k])]
out = []
N = 64
D = [leaf(i) for i in range(N)]
for n in range(0, N + 1):
    out.append("root %d %s" % (n, mth(D[:n]).hex()))
for n in range(1, 17):
    for m in range(n):
        out.append("incl %d %d %s" % (n, m, ",".join(h.hex() for h in path(m, D[:n]))))
for n in range(2, 17):
    for m in range(1, n):
        out.append("cons %d %d %s" % (m, n, ",".join(h.hex() for h in subproof(m, D[:n], True))))
for (n, m) in [(64, 0), (64, 63), (37, 20), (50, 49)]:
    out.append("incl %d %d %s" % (n, m, ",".join(h.hex() for h in path(m, D[:n]))))
for (m, n) in [(1, 64), (31, 64), (32, 64), (33, 63), (17, 40)]:
    out.append("cons %d %d %s" % (m, n, ",".join(h.hex() for h in subproof(m, D[:n], True))))
print("\n".join(out))
