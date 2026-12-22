"""Trims C2SP Wycheproof JSON files into the line-oriented vector files used
by the ML-DSA and ML-KEM known-answer tests.

Source: https://github.com/C2SP/wycheproof/tree/main/testvectors_v1
  mldsa_<L>_sign_seed_test.json, mldsa_<L>_verify_test.json, mlkem_<K>_test.json
  for (L, K) = (65, 768) and (87, 1024)

Usage: python3 -I wycheproof_extract.py <dir with the JSON files> <out dir> <L> <K>
  e.g. ... 65 768   or   ... 87 1024

Output formats (one vector per line, fields separated by one space, empty
fields written as '-'):
  mldsa<L>_sign_seed.txt  tcId seed pk msg ctx sig
  mldsa<L>_verify.txt     tcId result pk msg ctx sig
  mlkem<K>.txt            tcId result seed ek c K
"""
import json, os, sys

src, out, level, kem = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4]
h = lambda v: v if v else '-'

d = json.load(open(os.path.join(src, f'mldsa_{level}_sign_seed_test.json')))
lines = []
for g in d['testGroups']:
    for t in g['tests']:
        flags = set(t['flags'])
        if t['result'] != 'valid' or 'Internal' in flags or 'Randomized' in flags or 'msg' not in t:
            continue
        if len(lines) >= 10:
            break
        lines.append(' '.join([str(t['tcId']), g['privateSeed'], g['publicKey'], h(t['msg']), h(t.get('ctx', '')), t['sig']]))
open(os.path.join(out, f'mldsa{level}_sign_seed.txt'), 'w').write('\n'.join(lines) + '\n')

d = json.load(open(os.path.join(src, f'mldsa_{level}_verify_test.json')))
seen, lines = {}, []
for g in d['testGroups']:
    for t in g['tests']:
        key = (t['result'], tuple(sorted(t['flags'])))
        if seen.get(key, 0) >= 2 or 'msg' not in t:
            continue
        seen[key] = seen.get(key, 0) + 1
        lines.append(' '.join([str(t['tcId']), t['result'], h(g['publicKey']), h(t['msg']), h(t.get('ctx', '')), h(t['sig'])]))
open(os.path.join(out, f'mldsa{level}_verify.txt'), 'w').write('\n'.join(lines) + '\n')

d = json.load(open(os.path.join(src, f'mlkem_{kem}_test.json')))
lines = []
for g in d['testGroups']:
    n = 0
    for t in g['tests']:
        if n >= 6:
            break
        n += 1
        lines.append(' '.join([str(t['tcId']), t['result'], h(t.get('seed', '')), h(t.get('ek', '')), h(t.get('c', '')), h(t.get('K', ''))]))
open(os.path.join(out, f'mlkem{kem}.txt'), 'w').write('\n'.join(lines) + '\n')
