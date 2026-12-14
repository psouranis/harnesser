# Eval: hard

Profile: `minimal`  Model: `local/qwen4`  Total: 18  Passed: 18  Failed: 0

- stats run 1: **PASS** (exit Some(0), 10397 ms)
  tool calls: 4
  - shell: ok — `python3 -m unittest -q test_stats.py` passed
- stats run 2: **PASS** (exit Some(0), 12699 ms)
  tool calls: 5
  - shell: ok — `python3 -m unittest -q test_stats.py` passed
- stats run 3: **PASS** (exit Some(0), 10498 ms)
  tool calls: 5
  - shell: ok — `python3 -m unittest -q test_stats.py` passed
- csv run 1: **PASS** (exit Some(0), 9193 ms)
  tool calls: 4
  - shell: ok — `python3 -m unittest -q test_parse.py` passed
- csv run 2: **PASS** (exit Some(0), 10992 ms)
  tool calls: 6
  - shell: ok — `python3 -m unittest -q test_parse.py` passed
- csv run 3: **PASS** (exit Some(0), 10998 ms)
  tool calls: 6
  - shell: ok — `python3 -m unittest -q test_parse.py` passed
- bank run 1: **PASS** (exit Some(0), 11497 ms)
  tool calls: 4
  - shell: ok — `python3 -m unittest -q test_bank.py` passed
- bank run 2: **PASS** (exit Some(0), 19004 ms)
  tool calls: 7
  - shell: ok — `python3 -m unittest -q test_bank.py` passed
- bank run 3: **PASS** (exit Some(0), 9104 ms)
  tool calls: 4
  - shell: ok — `python3 -m unittest -q test_bank.py` passed
- logs run 1: **PASS** (exit Some(0), 6468 ms)
  tool calls: 2
  - shell: ok — `python3 -c "import json; d=json.load(open('report.json')); assert d['total']==9; assert d['by_status']=={'200':5,'404':1,'500':3}; assert d['top_path']=='/a'"` passed
- logs run 2: **PASS** (exit Some(0), 4264 ms)
  tool calls: 2
  - shell: ok — `python3 -c "import json; d=json.load(open('report.json')); assert d['total']==9; assert d['by_status']=={'200':5,'404':1,'500':3}; assert d['top_path']=='/a'"` passed
- logs run 3: **PASS** (exit Some(0), 4865 ms)
  tool calls: 2
  - shell: ok — `python3 -c "import json; d=json.load(open('report.json')); assert d['total']==9; assert d['by_status']=={'200':5,'404':1,'500':3}; assert d['top_path']=='/a'"` passed
- dupes run 1: **PASS** (exit Some(0), 7610 ms)
  tool calls: 7
  - shell: ok — `sh -c 'grep -q "one/a.txt" duplicates.txt && grep -q "two/b.txt" duplicates.txt && ! grep -q "one/c.txt" duplicates.txt'` passed
- dupes run 2: **PASS** (exit Some(0), 6309 ms)
  tool calls: 5
  - shell: ok — `sh -c 'grep -q "one/a.txt" duplicates.txt && grep -q "two/b.txt" duplicates.txt && ! grep -q "one/c.txt" duplicates.txt'` passed
- dupes run 3: **PASS** (exit Some(0), 12814 ms)
  tool calls: 10
  - shell: ok — `sh -c 'grep -q "one/a.txt" duplicates.txt && grep -q "two/b.txt" duplicates.txt && ! grep -q "one/c.txt" duplicates.txt'` passed
- archive run 1: **PASS** (exit Some(0), 4511 ms)
  tool calls: 3
  - shell: ok — `sh -c 'tar tf out.tar | grep -q "docs/a.txt" && tar tf out.tar | grep -q "docs/b.txt" && ! tar tf out.tar | grep -q "skip.md" && sha256sum -c SHA256SUM'` passed
- archive run 2: **PASS** (exit Some(0), 8113 ms)
  tool calls: 5
  - shell: ok — `sh -c 'tar tf out.tar | grep -q "docs/a.txt" && tar tf out.tar | grep -q "docs/b.txt" && ! tar tf out.tar | grep -q "skip.md" && sha256sum -c SHA256SUM'` passed
- archive run 3: **PASS** (exit Some(0), 4311 ms)
  tool calls: 2
  - shell: ok — `sh -c 'tar tf out.tar | grep -q "docs/a.txt" && tar tf out.tar | grep -q "docs/b.txt" && ! tar tf out.tar | grep -q "skip.md" && sha256sum -c SHA256SUM'` passed
