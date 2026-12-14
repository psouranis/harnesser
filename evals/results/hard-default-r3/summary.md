# Eval: hard

Profile: `default`  Model: `local/qwen4`  Total: 18  Passed: 18  Failed: 0

- stats run 1: **PASS** (exit Some(0), 18801 ms)
  tool calls: 4
  - shell: ok — `python3 -m unittest -q test_stats.py` passed
- stats run 2: **PASS** (exit Some(0), 18300 ms)
  tool calls: 4
  - shell: ok — `python3 -m unittest -q test_stats.py` passed
- stats run 3: **PASS** (exit Some(0), 20055 ms)
  tool calls: 4
  - shell: ok — `python3 -m unittest -q test_stats.py` passed
- csv run 1: **PASS** (exit Some(0), 33320 ms)
  tool calls: 7
  - shell: ok — `python3 -m unittest -q test_parse.py` passed
- csv run 2: **PASS** (exit Some(0), 17605 ms)
  tool calls: 4
  - shell: ok — `python3 -m unittest -q test_parse.py` passed
- csv run 3: **PASS** (exit Some(0), 18309 ms)
  tool calls: 4
  - shell: ok — `python3 -m unittest -q test_parse.py` passed
- bank run 1: **PASS** (exit Some(0), 20809 ms)
  tool calls: 4
  - shell: ok — `python3 -m unittest -q test_bank.py` passed
- bank run 2: **PASS** (exit Some(0), 22024 ms)
  tool calls: 4
  - shell: ok — `python3 -m unittest -q test_bank.py` passed
- bank run 3: **PASS** (exit Some(0), 20708 ms)
  tool calls: 4
  - shell: ok — `python3 -m unittest -q test_bank.py` passed
- logs run 1: **PASS** (exit Some(0), 27887 ms)
  tool calls: 5
  - shell: ok — `python3 -c "import json; d=json.load(open('report.json')); assert d['total']==9; assert d['by_status']=={'200':5,'404':1,'500':3}; assert d['top_path']=='/a'"` passed
- logs run 2: **PASS** (exit Some(0), 23786 ms)
  tool calls: 6
  - shell: ok — `python3 -c "import json; d=json.load(open('report.json')); assert d['total']==9; assert d['by_status']=={'200':5,'404':1,'500':3}; assert d['top_path']=='/a'"` passed
- logs run 3: **PASS** (exit Some(0), 16976 ms)
  tool calls: 2
  - shell: ok — `python3 -c "import json; d=json.load(open('report.json')); assert d['total']==9; assert d['by_status']=={'200':5,'404':1,'500':3}; assert d['top_path']=='/a'"` passed
- dupes run 1: **PASS** (exit Some(0), 17517 ms)
  tool calls: 7
  - shell: ok — `sh -c 'grep -q "one/a.txt" duplicates.txt && grep -q "two/b.txt" duplicates.txt && ! grep -q "one/c.txt" duplicates.txt'` passed
- dupes run 2: **PASS** (exit Some(0), 17716 ms)
  tool calls: 8
  - shell: ok — `sh -c 'grep -q "one/a.txt" duplicates.txt && grep -q "two/b.txt" duplicates.txt && ! grep -q "one/c.txt" duplicates.txt'` passed
- dupes run 3: **PASS** (exit Some(0), 17016 ms)
  tool calls: 5
  - shell: ok — `sh -c 'grep -q "one/a.txt" duplicates.txt && grep -q "two/b.txt" duplicates.txt && ! grep -q "one/c.txt" duplicates.txt'` passed
- archive run 1: **PASS** (exit Some(0), 14116 ms)
  tool calls: 3
  - shell: ok — `sh -c 'tar tf out.tar | grep -q "docs/a.txt" && tar tf out.tar | grep -q "docs/b.txt" && ! tar tf out.tar | grep -q "skip.md" && sha256sum -c SHA256SUM'` passed
- archive run 2: **PASS** (exit Some(0), 13916 ms)
  tool calls: 3
  - shell: ok — `sh -c 'tar tf out.tar | grep -q "docs/a.txt" && tar tf out.tar | grep -q "docs/b.txt" && ! tar tf out.tar | grep -q "skip.md" && sha256sum -c SHA256SUM'` passed
- archive run 3: **PASS** (exit Some(0), 14517 ms)
  tool calls: 3
  - shell: ok — `sh -c 'tar tf out.tar | grep -q "docs/a.txt" && tar tf out.tar | grep -q "docs/b.txt" && ! tar tf out.tar | grep -q "skip.md" && sha256sum -c SHA256SUM'` passed
