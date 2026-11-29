


## Run command - generate logs

```
# from the folder containing Cargo.toml
cargo run --bin generate_logs -- 100
cargo run --bin generate_logs -- 5000 --mode jsonl --seed 42
cargo run --bin generate_logs -- 250 -o logs --mode single --indent 2 --hours 6
cargo run --bin generate_logs -- --help

cargo test --bin generate_logs          # the #[cfg(test)] module

cargo build --release
./target/release/generate_logs 10000 -m jsonl --prefix app    # Windows: .exe

```

## Search logs

From the directory containing `Cargo.toml`, use `--bin filefind-rs` to run `src/main.rs`. The project also includes a `generate_logs` binary. The `--` separator passes the remaining arguments to `filefind-rs`.

```sh
cargo run --bin filefind-rs -- --help
cargo run --bin filefind-rs -- "connection refused" ./logs
cargo run --bin filefind-rs -- --regex "ERROR|FATAL" ./logs
```

To build the release binaries, run `cargo build --release`. Then run the search binary directly.

On Windows (PowerShell)

```powershell
.\target\release\filefind-rs.exe "connection refused" .\logs
.\target\release\filefind-rs.exe --regex "ERROR|FATAL" .\logs
```

On Linux or macOS

```sh
./target/release/filefind-rs "connection refused" ./logs
./target/release/filefind-rs --regex "ERROR|FATAL" ./logs
```



### Benchmaek:

```powershell

$elapsed = Measure-Command {
    .\target\release\filefind-rs.exe "connection refused" .\logs > rust-results.txt
}

"real {0:F3}" -f $elapsed.TotalSeconds

```


```bash

/usr/bin/time -p \
  ./target/wsl/release/filefind-rs "connection refused" ./logs \
  > rust-results.txt

```