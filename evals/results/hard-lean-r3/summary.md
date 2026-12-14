# Eval: hard

Profile: `lean`  Model: `local/qwen4`  Total: 18  Passed: 17  Failed: 1

- stats run 1: **PASS** (exit Some(0), 17901 ms)
  tool calls: 4
  - shell: ok — `python3 -m unittest -q test_stats.py` passed
- stats run 2: **PASS** (exit Some(0), 16802 ms)
  tool calls: 4
  - shell: ok — `python3 -m unittest -q test_stats.py` passed
- stats run 3: **PASS** (exit Some(0), 16999 ms)
  tool calls: 4
  - shell: ok — `python3 -m unittest -q test_stats.py` passed
- csv run 1: **PASS** (exit Some(0), 17400 ms)
  tool calls: 4
  - shell: ok — `python3 -m unittest -q test_parse.py` passed
- csv run 2: **PASS** (exit Some(0), 16802 ms)
  tool calls: 4
  - shell: ok — `python3 -m unittest -q test_parse.py` passed
- csv run 3: **PASS** (exit Some(0), 17197 ms)
  tool calls: 4
  - shell: ok — `python3 -m unittest -q test_parse.py` passed
- bank run 1: **PASS** (exit Some(0), 19099 ms)
  tool calls: 4
  - shell: ok — `python3 -m unittest -q test_bank.py` passed
- bank run 2: **PASS** (exit Some(0), 19099 ms)
  tool calls: 4
  - shell: ok — `python3 -m unittest -q test_bank.py` passed
- bank run 3: **PASS** (exit Some(0), 19200 ms)
  tool calls: 4
  - shell: ok — `python3 -m unittest -q test_bank.py` passed
- logs run 1: **PASS** (exit Some(0), 15775 ms)
  tool calls: 2
  - shell: ok — `python3 -c "import json; d=json.load(open('report.json')); assert d['total']==9; assert d['by_status']=={'200':5,'404':1,'500':3}; assert d['top_path']=='/a'"` passed
- logs run 2: **PASS** (exit Some(0), 16972 ms)
  tool calls: 3
  - shell: ok — `python3 -c "import json; d=json.load(open('report.json')); assert d['total']==9; assert d['by_status']=={'200':5,'404':1,'500':3}; assert d['top_path']=='/a'"` passed
- logs run 3: **PASS** (exit Some(0), 17074 ms)
  tool calls: 3
  - shell: ok — `python3 -c "import json; d=json.load(open('report.json')); assert d['total']==9; assert d['by_status']=={'200':5,'404':1,'500':3}; assert d['top_path']=='/a'"` passed
- dupes run 1: **PASS** (exit Some(0), 14614 ms)
  tool calls: 5
  - shell: ok — `sh -c 'grep -q "one/a.txt" duplicates.txt && grep -q "two/b.txt" duplicates.txt && ! grep -q "one/c.txt" duplicates.txt'` passed
- dupes run 2: **PASS** (exit Some(0), 20618 ms)
  tool calls: 12
  - shell: ok — `sh -c 'grep -q "one/a.txt" duplicates.txt && grep -q "two/b.txt" duplicates.txt && ! grep -q "one/c.txt" duplicates.txt'` passed
- dupes run 3: **PASS** (exit Some(0), 19318 ms)
  tool calls: 7
  - shell: ok — `sh -c 'grep -q "one/a.txt" duplicates.txt && grep -q "two/b.txt" duplicates.txt && ! grep -q "one/c.txt" duplicates.txt'` passed
- archive run 1: **FAIL** (exit Some(0), 14012 ms)
  tool calls: 3
  - shell: fail — `sh -c 'tar tf out.tar | grep -q "docs/a.txt" && tar tf out.tar | grep -q "docs/b.txt" && ! tar tf out.tar | grep -q "skip.md" && sha256sum -c SHA256SUM'` failed: no output
- archive run 2: **PASS** (exit Some(0), 13016 ms)
  tool calls: 2
  - shell: ok — `sh -c 'tar tf out.tar | grep -q "docs/a.txt" && tar tf out.tar | grep -q "docs/b.txt" && ! tar tf out.tar | grep -q "skip.md" && sha256sum -c SHA256SUM'` passed
- archive run 3: **PASS** (exit Some(0), 13416 ms)
  tool calls: 3
  - shell: ok — `sh -c 'tar tf out.tar | grep -q "docs/a.txt" && tar tf out.tar | grep -q "docs/b.txt" && ! tar tf out.tar | grep -q "skip.md" && sha256sum -c SHA256SUM'` passed
