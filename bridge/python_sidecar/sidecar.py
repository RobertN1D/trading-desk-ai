#!/usr/bin/env python3
"""MT5 sidecar — localhost ticks only. NO order endpoints by design."""

from __future__ import annotations

import time
from typing import Any

from flask import Flask, jsonify, request

app = Flask(__name__)
SUBSCRIBED: list[str] = []
MT5_OK = False
MT5_ERROR: str | None = None
mt5 = None  # type: ignore
LAST_INIT_ATTEMPT = 0.0  # Track last reconnect attempt

DEFAULT_WATCHLIST = [
    ".DXA-",
    "XAUUSD",
    "EURUSD",
    "GBPUSD",
    "XAGUSD",
    "USDJPY",
    "UKOIL.sp",
]


def try_init_mt5() -> None:
    global mt5, MT5_OK, MT5_ERROR
    try:
        import MetaTrader5 as _mt5  # type: ignore

        mt5 = _mt5
        if not mt5.initialize():
            MT5_OK = False
            err = mt5.last_error()
            MT5_ERROR = f"MetaTrader5.initialize() failed: {err}"
            return
        MT5_OK = True
        MT5_ERROR = None
    except ImportError as e:
        MT5_OK = False
        MT5_ERROR = (
            f"MetaTrader5 package not importable ({e}). "
            "Install on Windows beside MT5: pip install MetaTrader5. "
            "Sidecar stays in stub mode — still NO orders."
        )
    except Exception as e:  # noqa: BLE001
        MT5_OK = False
        MT5_ERROR = f"MetaTrader5 init error: {e}"


try_init_mt5()

_LAST_RECONNECT_ATTEMPT = 0.0
_RECONNECT_EVERY_SEC = 15.0


def ensure_mt5() -> bool:
    """Auto-reconnect if MT5 dropped (terminal restart / transient init failure)."""
    global MT5_OK, MT5_ERROR, _LAST_RECONNECT_ATTEMPT
    if MT5_OK and mt5 is not None:
        try:
            # Cheap liveness: terminal_info() is None when the session died.
            info = mt5.terminal_info()
            if info is not None:
                return True
            MT5_OK = False
            MT5_ERROR = "MT5 terminal_info() became None — reconnecting"
        except Exception as e:  # noqa: BLE001
            MT5_OK = False
            MT5_ERROR = f"MT5 liveness check failed: {e}"
    now = time.time()
    if now - _LAST_RECONNECT_ATTEMPT < _RECONNECT_EVERY_SEC:
        return False
    _LAST_RECONNECT_ATTEMPT = now
    try:
        if mt5 is not None:
            try:
                mt5.shutdown()
            except Exception:  # noqa: BLE001
                pass
    except Exception:  # noqa: BLE001
        pass
    try_init_mt5()
    return bool(MT5_OK)


@app.get("/")
def root():
    """Avoid confusing Flask 404 when someone opens the sidecar in a browser."""
    return jsonify(
        {
            "service": "mt5-scalp-desk sidecar",
            "role": "tick & read-only telemetry bridge — NEVER places orders",
            "mt5_connected": MT5_OK,
            "endpoints": {
                "health": "GET /health",
                "subscribe": "POST /subscribe",
                "ticks": "GET /ticks",
                "account": "GET /account",
                "specs": "GET /specs",
            },
            "dashboard": "http://127.0.0.1:8790/  ← open THIS for the desk UI",
            "note": "Sidecar is not the dashboard. The Rust engine serves the UI on :8790.",
        }
    )


@app.get("/health")
def health():
    ensure_mt5()
    return jsonify(
        {
            "ok": True,
            "mt5_connected": MT5_OK,
            "mode": "mt5" if MT5_OK else "stub",
            "error": MT5_ERROR,
            "orders": False,
            "note": "tick feed only — no order endpoints",
            "dashboard": "http://127.0.0.1:8790/",
        }
    )


@app.get("/account")
def account():
    """Read-only MT5 account equity/balance/free-margin for honest risk & Kelly sizing."""
    global LAST_INIT_ATTEMPT
    
    # Reconnect logic if MT5 disconnected
    if not MT5_OK or mt5 is None:
        current_time = time.time()
        if current_time - LAST_INIT_ATTEMPT > 30.0:
            LAST_INIT_ATTEMPT = current_time
            try_init_mt5()
        
        return jsonify(
            {
                "mt5_connected": MT5_OK,
                "balance": 0.0,
                "equity": 0.0,
                "margin_free": 0.0,
                "currency": "USD",
            }
        )
    try:
        info = mt5.account_info()
        if info is None:
            return jsonify({"mt5_connected": True, "error": "account_info unavailable"})
        return jsonify(
            {
                "mt5_connected": True,
                "balance": float(getattr(info, "balance", 0.0)),
                "equity": float(getattr(info, "equity", 0.0)),
                "margin_free": float(getattr(info, "margin_free", 0.0)),
                "currency": str(getattr(info, "currency", "USD")),
            }
        )
    except Exception as e:  # noqa: BLE001
        return jsonify({"mt5_connected": MT5_OK, "error": str(e)})


@app.get("/specs")
def specs():
    """Read-only MT5 symbol contract specs (tick_size, tick_value, contract_size, min_stop_distance)."""
    global LAST_INIT_ATTEMPT
    symbols = SUBSCRIBED or DEFAULT_WATCHLIST
    out: list[dict[str, Any]] = []
    
    # Reconnect logic if MT5 disconnected
    if not MT5_OK or mt5 is None:
        current_time = time.time()
        if current_time - LAST_INIT_ATTEMPT > 30.0:
            LAST_INIT_ATTEMPT = current_time
            try_init_mt5()
        
        return jsonify({"mt5_connected": MT5_OK, "specs": out})
    for sym in symbols:
        try:
            si = mt5.symbol_info(sym)
            if si is None:
                continue
            point = float(getattr(si, "point", 0.0) or 0.0)
            tick_size = float(getattr(si, "trade_tick_size", 0.0) or point)
            tick_value = float(getattr(si, "trade_tick_value", 0.0) or 0.0)
            contract_size = float(getattr(si, "trade_contract_size", 0.0) or 0.0)
            stops_level = float(getattr(si, "stops_level", 0.0) or 0.0)
            if tick_size > 0.0 and tick_value > 0.0:
                out.append(
                    {
                        "symbol": sym,
                        "tick_size": tick_size,
                        "tick_value": tick_value,
                        "contract_size": contract_size,
                        "min_stop_distance": stops_level * point,
                    }
                )
        except Exception:  # noqa: BLE001
            continue
    return jsonify({"mt5_connected": True, "specs": out})


@app.post("/subscribe")
def subscribe():
    body = request.get_json(silent=True) or {}
    symbols = body.get("symbols") or DEFAULT_WATCHLIST
    SUBSCRIBED.clear()
    SUBSCRIBED.extend([str(s) for s in symbols])

    selected = []
    if MT5_OK and mt5 is not None:
        for sym in SUBSCRIBED:
            # Best-effort select; ignore failures per symbol.
            try:
                mt5.symbol_select(sym, True)
                selected.append(sym)
            except Exception:  # noqa: BLE001
                selected.append(sym)
    else:
        selected = list(SUBSCRIBED)

    return jsonify(
        {
            "subscribed": selected,
            "mt5_connected": MT5_OK,
            "error": MT5_ERROR,
        }
    )


@app.get("/ticks")
def ticks():
    ensure_mt5()
    symbols = SUBSCRIBED or DEFAULT_WATCHLIST
    out: list[dict[str, Any]] = []

    if not MT5_OK or mt5 is None:
        return jsonify(
            {
                "ticks": [],
                "subscribed": symbols,
                "mt5_connected": False,
                "error": MT5_ERROR or "mt5 not connected",
                "note": "stub — open MT5 and pip install MetaTrader5 on this Windows PC",
            }
        )

    for sym in symbols:
        try:
            t = mt5.symbol_info_tick(sym)
            if t is None:
                continue
            # MT5 tick: bid, ask, time, time_msc
            time_msc = int(getattr(t, "time_msc", 0) or (getattr(t, "time", 0) * 1000))
            out.append(
                {
                    "symbol": sym,
                    "bid": float(t.bid),
                    "ask": float(t.ask),
                    "time_msc": time_msc,
                }
            )
        except Exception as e:  # noqa: BLE001
            return jsonify(
                {
                    "ticks": out,
                    "subscribed": symbols,
                    "mt5_connected": MT5_OK,
                    "error": f"tick read failed for {sym}: {e}",
                }
            )

    return jsonify(
        {
            "ticks": out,
            "subscribed": symbols,
            "mt5_connected": True,
            "error": None,
            "ts": time.time(),
        }
    )


# Explicitly NO /order, /trade, /send, /position endpoints.


if __name__ == "__main__":
    print("mt5-scalp-desk sidecar — ticks only, NO ORDERS")
    print(f"  mt5_connected={MT5_OK} error={MT5_ERROR!r}")
    app.run(host="127.0.0.1", port=8765, debug=False)
