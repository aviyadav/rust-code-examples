Search recursively with a case-insensitive phrase or a case-sensitive regular expression. Each matching JSON record is printed once, with its file path and record number. JSONL and plain-text output use line numbers.

```
uv run findfile.py "Connection refused" ./logs

uv run python findfile.py --regex "ERROR|FATAL" ./logs

uv run python findfile.py --regex "ERROR|CRITICAL" ./logs
```



```
uv run python generate_logs.py 100                      # 100 files: logs/log_20261130T101500_000001.json ...
uv run python generate_logs.py 5000 --mode jsonl        # one file: logs/log_..._.jsonl (5000 lines)
uv run python generate_logs.py 250 --mode single        # one file: a JSON array of 250 objects
uv run python generate_logs.py 1000 --seed 42 --hours 6 # reproducible, timestamps in the last 6h
uv run python generate_logs.py 10 -o /tmp/logs --indent 4
```


### Benchmaek:

```powershell

$elapsed = Measure-Command {
    uv run python findfile.py "connection refused" .\logs > python-results.txt
}

"real {0:F3}" -f $elapsed.TotalSeconds

```


```bash

/usr/bin/time -p \
  uv run python findfile.py "connection refused" ./logs > python-results.txt

```