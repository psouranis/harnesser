# Eval: hard

Profile: `minimal`  Model: `local/qwen4`  Total: 6  Passed: 6  Failed: 0

- stats run 1: **PASS** (exit Some(0), 8498 ms)
  tool calls: 5
  - shell: ok — `python3 -m unittest -q test_stats.py` passed
- csv run 1: **PASS** (exit Some(0), 6992 ms)
  tool calls: 4
  - shell: ok — `python3 -m unittest -q test_parse.py` passed
- bank run 1: **PASS** (exit Some(0), 16296 ms)
  tool calls: 8
  - shell: ok — `python3 -m unittest -q test_bank.py` passed
- logs run 1: **PASS** (exit Some(0), 4967 ms)
  tool calls: 2
  - shell: ok — `python3 -c "import json; d=json.load(open('report.json')); assert d['total']==9; assert d['by_status']=={'200':5,'404':1,'500':3}; assert d['top_path']=='/a'"` passed
- dupes run 1: **PASS** (exit Some(0), 7610 ms)
  tool calls: 8
  - shell: ok — `sh -c 'grep -q "one/a.txt" duplicates.txt && grep -q "two/b.txt" duplicates.txt && ! grep -q "one/c.txt" duplicates.txt'` passed
- archive run 1: **PASS** (exit Some(0), 6712 ms)
  tool calls: 5
  - shell: ok — `sh -c 'tar tf out.tar | grep -q "docs/a.txt" && tar tf out.tar | grep -q "docs/b.txt" && ! tar tf out.tar | grep -q "skip.md" && sha256sum -c SHA256SUM'` passed
