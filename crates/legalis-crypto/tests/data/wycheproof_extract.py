"""Trims C2SP Wycheproof JSON files into the line-oriented vector files used
by the ML-DSA-65 and ML-KEM-768 known-answer tests.

Source: https://github.com/C2SP/wycheproof/tree/main/testvectors_v1
  mldsa_65_sign_seed_test.json, mldsa_65_verify_test.json, mlkem_768_test.json

Usage: python3 -I wycheproof_extract.py <dir with the three JSON files> <out dir>

Output formats (one vector per line, fields separated by one space, empty
fields written as '-'):
  mldsa65_sign_seed.txt  tcId seed pk msg ctx sig
  mldsa65_verify.txt     tcId result pk msg ctx sig
  mlkem768.txt           tcId result seed ek c K
"""
import json, os, sys

src, out = sys.argv[1], sys.argv[2]
h = lambda v: v if v else '-'

d = json.load(open(os.path.join(src, 'mldsa_65_sign_seed_test.json')))
lines = []
for g in d['testGroups']:
    for t in g['tests']:
        flags = set(t['flags'])
        if t['result'] != 'valid' or 'Internal' in flags or 'Randomized' in flags or 'msg' not in t:
            continue
        if len(lines) >= 10:
            break
        lines.append(' '.join([str(t['tcId']), g['privateSeed'], g['publicKey'], h(t['msg']), h(t.get('ctx', '')), t['sig']]))
open(os.path.join(out, 'mldsa65_sign_seed.txt'), 'w').write('\n'.join(lines) + '\n')

d = json.load(open(os.path.join(src, 'mldsa_65_verify_test.json')))
seen, lines = {}, []
for g in d['testGroups']:
    for t in g['tests']:
        key = (t['result'], tuple(sorted(t['flags'])))
        if seen.get(key, 0) >= 2 or 'msg' not in t:
            continue
        seen[key] = seen.get(key, 0) + 1
        lines.append(' '.join([str(t['tcId']), t['result'], h(g['publicKey']), h(t['msg']), h(t.get('ctx', '')), h(t['sig'])]))
open(os.path.join(out, 'mldsa65_verify.txt'), 'w').write('\n'.join(lines) + '\n')

d = json.load(open(os.path.join(src, 'mlkem_768_test.json')))
lines = []
for g in d['testGroups']:
    n = 0
    for t in g['tests']:
        if n >= 6:
            break
        n += 1
        lines.append(' '.join([str(t['tcId']), t['result'], h(t.get('seed', '')), h(t.get('ek', '')), h(t.get('c', '')), h(t.get('K', ''))]))
open(os.path.join(out, 'mlkem768.txt'), 'w').write('\n'.join(lines) + '\n')
