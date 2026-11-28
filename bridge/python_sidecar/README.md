# Python MT5 sidecar (ticks only)

Localhost JSON feed for the Rust shadow engine. **No order endpoints.**

## Windows (beside open MT5)

```powershell
cd bridge\python_sidecar
pip install -r requirements.txt
# MetaTrader5 package only works on Windows with MT5 terminal installed:
pip install MetaTrader5
python sidecar.py
```

Listen: `http://127.0.0.1:8765` — `/health`, `/subscribe`, `/ticks`.

If `MetaTrader5` import or `initialize()` fails, the sidecar stays in stub mode and returns a clear `error` field. Engine still runs; dashboard shows the note.

## Wire the engine

In `config/desk.toml`:

```toml
[mode]
trading_mode = "shadow"

[bridge]
enabled = true
sidecar_url = "http://127.0.0.1:8765"
```

Then:

```powershell
$env:TG_CYCLES="0"
cargo run -p tg-engine -- config/desk.toml
```

Dashboard: http://127.0.0.1:8787/
