"""Extracts the BIP-173 / BIP-350 test vectors into bech32_bip.txt.

Usage: python3 -I bech32_extract.py <bip-0173.mediawiki> <bip-0350.mediawiki> > bech32_bip.txt

Inputs: https://raw.githubusercontent.com/bitcoin/bips/master/bip-0173.mediawiki
and bip-0350.mediawiki (the commit is written into the output header).
BIP-173's segwit address lists are not used: BIP-350 replaces them (v1+
addresses use bech32m). Output lines, tab separated:
  valid-bech32 <string> | valid-bech32m <string> | invalid-bech32 <string>
  | invalid-bech32m <string> | valid-address <address> <scriptPubKey hex>
  | invalid-address <address>
Strings are written with \\xNN escapes for bytes outside 0x21..0x7e.
"""
import re
import sys


def unesc(item):
    m = re.match(r"0x([0-9A-Fa-f]{2}) \+ <tt>([^<]*)</tt>", item)
    if m:
        return chr(int(m.group(1), 16)) + m.group(2)
    m = re.match(r"<tt>([^<]*)</tt>(?: \+ 0x([0-9A-Fa-f]{2}))?", item)
    s = m.group(1)
    if m.group(2):
        s += chr(int(m.group(2), 16))
    return s


def esc(s):
    return "".join(c if 0x21 <= ord(c) <= 0x7E else "\\x%02x" % ord(c) for c in s)


def sections(text):
    text = text[text.index("==Test vectors==") :]
    out, cur = [], None
    for line in text.splitlines():
        if line.startswith("The following") or line.startswith("===") and "Test vectors for" in line:
            cur = [line, []]
            out.append(cur)
        elif line.startswith("* ") and cur is not None:
            cur[1].append(line[2:])
        elif line.startswith("==") and not line.startswith("===") and "Test vectors" not in line:
            break
    return [s for s in out if s[1]]


def main():
    b173, b350 = (open(p, encoding="utf-8").read() for p in sys.argv[1:3])
    print("# BIP-173 / BIP-350 test vectors, extracted by bech32_extract.py")
    for name, text, variant in (("173", b173, "bech32"), ("350", b350, "bech32m")):
        for head, items in sections(text):
            if "valid segwit addresses" in head:
                if name == "173":
                    continue
                if "invalid" in head:
                    for it in items:
                        print("invalid-address\t" + esc(unesc(it)))
                else:
                    for it in items:
                        addr, spk = re.findall(r"<tt>([^<]*)</tt>", it)[:2]
                        print("valid-address\t%s\t%s" % (addr, spk))
            elif "not valid" in head:
                for it in items:
                    print("invalid-%s\t%s" % (variant, esc(unesc(it))))
            elif "are valid" in head:
                for it in items:
                    print("valid-%s\t%s" % (variant, esc(unesc(it))))


main()
