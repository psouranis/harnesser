# Eval: hard

Profile: `slim`  Model: `local/qwen4`  Total: 18  Passed: 18  Failed: 0

- stats run 1: **PASS** (exit Some(0), 16399 ms)
  tool calls: 4
  - shell: ok — `python3 -m unittest -q test_stats.py` passed
- stats run 2: **PASS** (exit Some(0), 15799 ms)
  tool calls: 4
  - shell: ok — `python3 -m unittest -q test_stats.py` passed
- stats run 3: **PASS** (exit Some(0), 16100 ms)
  tool calls: 4
  - shell: ok — `python3 -m unittest -q test_stats.py` passed
- csv run 1: **PASS** (exit Some(0), 17902 ms)
  tool calls: 5
  - shell: ok — `python3 -m unittest -q test_parse.py` passed
- csv run 2: **PASS** (exit Some(0), 26704 ms)
  tool calls: 7
  - shell: ok — `python3 -m unittest -q test_parse.py` passed
- csv run 3: **PASS** (exit Some(0), 18701 ms)
  tool calls: 6
  - shell: ok — `python3 -m unittest -q test_parse.py` passed
- bank run 1: **PASS** (exit Some(0), 18200 ms)
  tool calls: 4
  - shell: ok — `python3 -m unittest -q test_bank.py` passed
- bank run 2: **PASS** (exit Some(0), 17900 ms)
  tool calls: 4
  - shell: ok — `python3 -m unittest -q test_bank.py` passed
- bank run 3: **PASS** (exit Some(0), 19299 ms)
  tool calls: 4
  - shell: ok — `python3 -m unittest -q test_bank.py` passed
- logs run 1: **PASS** (exit Some(0), 16872 ms)
  tool calls: 5
  - shell: ok — `python3 -c "import json; d=json.load(open('report.json')); assert d['total']==9; assert d['by_status']=={'200':5,'404':1,'500':3}; assert d['top_path']=='/a'"` passed
- logs run 2: **PASS** (exit Some(0), 15872 ms)
  tool calls: 2
  - shell: ok — `python3 -c "import json; d=json.load(open('report.json')); assert d['total']==9; assert d['by_status']=={'200':5,'404':1,'500':3}; assert d['top_path']=='/a'"` passed
- logs run 3: **PASS** (exit Some(0), 16674 ms)
  tool calls: 3
  - shell: ok — `python3 -c "import json; d=json.load(open('report.json')); assert d['total']==9; assert d['by_status']=={'200':5,'404':1,'500':3}; assert d['top_path']=='/a'"` passed
- dupes run 1: **PASS** (exit Some(0), 16816 ms)
  tool calls: 8
  - shell: ok — `sh -c 'grep -q "one/a.txt" duplicates.txt && grep -q "two/b.txt" duplicates.txt && ! grep -q "one/c.txt" duplicates.txt'` passed
- dupes run 2: **PASS** (exit Some(0), 13614 ms)
  tool calls: 5
  - shell: ok — `sh -c 'grep -q "one/a.txt" duplicates.txt && grep -q "two/b.txt" duplicates.txt && ! grep -q "one/c.txt" duplicates.txt'` passed
- dupes run 3: **PASS** (exit Some(0), 14114 ms)
  tool calls: 5
  - shell: ok — `sh -c 'grep -q "one/a.txt" duplicates.txt && grep -q "two/b.txt" duplicates.txt && ! grep -q "one/c.txt" duplicates.txt'` passed
- archive run 1: **PASS** (exit Some(0), 12516 ms)
  tool calls: 2
  - shell: ok — `sh -c 'tar tf out.tar | grep -q "docs/a.txt" && tar tf out.tar | grep -q "docs/b.txt" && ! tar tf out.tar | grep -q "skip.md" && sha256sum -c SHA256SUM'` passed
- archive run 2: **PASS** (exit Some(0), 14117 ms)
  tool calls: 4
  - shell: ok — `sh -c 'tar tf out.tar | grep -q "docs/a.txt" && tar tf out.tar | grep -q "docs/b.txt" && ! tar tf out.tar | grep -q "skip.md" && sha256sum -c SHA256SUM'` passed
- archive run 3: **PASS** (exit Some(0), 13617 ms)
  tool calls: 2
  - shell: ok — `sh -c 'tar tf out.tar | grep -q "docs/a.txt" && tar tf out.tar | grep -q "docs/b.txt" && ! tar tf out.tar | grep -q "skip.md" && sha256sum -c SHA256SUM'` passed
