# stratum-solo — Stratum V1 Solo Mining Server

A production-grade **Stratum V1 solo mining server** written in Rust for all
**SHA-256** compatible coins (Bitcoin, Bitcoin Cash, Bitcoin SV, DigiByte-SHA256,
etc.).

Each miner **mines directly for their own address** — when a block is found the
coinbase output pays straight to the winning miner. No pool fee. No intermediary.

---

## Features

| Feature | Detail |
|---|---|
| Protocol | Stratum V1 (JSON-RPC over TCP) |
| Coin support | Bitcoin + any SHA-256 coin with a compatible node |
| Address types | P2PKH (legacy `1…`), P2SH (`3…`), P2WPKH/P2WSH (`bc1q…`), P2TR Taproot (`bc1p…`) |
| SegWit | Full support — witness commitment + coinbase witness nonce |
| Solo payout | Coinbase pays directly to the miner's own address |
| Vardiff | Automatic share difficulty tuning per miner |
| Multiple miners | Unlimited concurrent connections, each with unique extranonce1 |
| Block detection | 500 ms polling interval (configurable) |

---

## Prerequisites

1. **Rust 1.75+** — install via [rustup.rs](https://rustup.rs)
2. A **fully-synced Bitcoin full node** (Bitcoin Core, BTCD, etc.) with RPC enabled

### Bitcoin Core `bitcoin.conf`

```ini
server=1
rpcuser=your_rpc_user
rpcpassword=your_rpc_password
rpcallowip=127.0.0.1
rpcport=8332
```

---

## Build

```bash
cargo build --release
```

The binary will be at `./target/release/stratum-solo`.

---

## Configuration

Copy and edit `config.toml`:

```toml
[server]
host = "0.0.0.0"
port = 3333

[bitcoin]
rpc_url      = "http://127.0.0.1:8332"
rpc_user     = "your_rpc_user"
rpc_password = "your_rpc_password"

[mining]
coin_name                  = "Bitcoin"
network                    = "mainnet"   # mainnet | testnet | signet | regtest
default_difficulty         = 1024.0
vardiff_min                = 64.0
vardiff_max                = 131072.0
vardiff_target_shares_per_min = 20.0
poll_interval_ms           = 500
max_active_jobs            = 8
```

---

## Running

```bash
# Default config file (config.toml in current directory)
./target/release/stratum-solo

# Custom config path
./target/release/stratum-solo --config /etc/stratum/config.toml

# Verbose logging
RUST_LOG=debug ./target/release/stratum-solo
```

---

## Connecting Miners

Set the pool URL in your miner software to:

```
stratum+tcp://<server-ip>:3333
```

### Username format

```
<your_bitcoin_address>
# or with a worker name:
<your_bitcoin_address>.<workername>
```

**Examples:**

| Miner | URL | Username |
|---|---|---|
| CGMiner | `stratum+tcp://127.0.0.1:3333` | `1A1zP1eP5QGefi2DMPTfTL5SLmv7Divf3N` |
| BFGMiner | same | `bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq` |
| Antminer | same | `bc1p5d7rjq7g6rdk2yhzks9smlaqtedr4dekq08ge8ztwac72sfr9rusxg3297` |

Password can be anything (e.g. `x`).

---

## How It Works

```
Miner                    stratum-solo              Bitcoin Node
  │                           │                        │
  │──── mining.subscribe ────>│                        │
  │<─── extranonce1 ──────────│                        │
  │                           │<─── getblocktemplate ──│
  │──── mining.authorize ────>│                        │
  │     (address = payout)    │ build coinbase paying  │
  │<─── mining.notify ────────│ to miner's address     │
  │                           │                        │
  │  [miner hashes block]     │                        │
  │                           │                        │
  │──── mining.submit ───────>│                        │
  │     (nonce found)         │ validate share         │
  │<─── result: true ─────────│                        │
  │                           │ if meets network diff: │
  │                           │──── submitblock ──────>│
  │                           │<─── "accepted" ────────│
  │                           │                        │
  │    BLOCK MINED! Payout goes directly to miner's address
```

### Solo mining payout

In solo mining, there is **no pool**. If your miner finds the winning nonce:

- The coinbase transaction pays the **full block reward + fees** to your address
- The server calls `submitblock` on the Bitcoin node
- Your node propagates the block to the network
- Bitcoin is credited directly to your wallet

There is **no pool fee**. The tradeoff is variance — you may mine for a long
time before finding a block.

---

## Supported Coins

Any SHA-256 PoW coin that implements a Bitcoin-compatible RPC interface:

| Coin | Node | RPC port |
|---|---|---|
| Bitcoin (BTC) | Bitcoin Core | 8332 |
| Bitcoin Cash (BCH) | Bitcoin Cash Node | 8332 |
| Bitcoin SV (BSV) | Bitcoin SV Node | 8332 |
| DigiByte (DGB) SHA256 | DigiByte Core | 14022 |
| Namecoin (NMC) | Namecoin Core | 8336 |

Update `rpc_url` and `network` in `config.toml` accordingly.

---

## Security Notes

- Run on a private network or use firewall rules to restrict stratum port access
- The RPC password grants full node control — keep it secret
- Consider running behind a reverse proxy (nginx) for TLS if exposing publicly

---

## License

MIT
