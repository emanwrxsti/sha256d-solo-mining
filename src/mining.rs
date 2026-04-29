use sha2::{Digest, Sha256};
use anyhow::{Context, Result};
use std::str::FromStr;

// ── SHA-256d ─────────────────────────────────────────────────────────────────

pub fn sha256d(data: &[u8]) -> [u8; 32] {
    let h1 = Sha256::digest(data);
    let h2 = Sha256::digest(h1);
    h2.into()
}

// ── Variable-length integer (Bitcoin varint) ──────────────────────────────────

pub fn encode_varint(n: u64) -> Vec<u8> {
    match n {
        0..=0xfc => vec![n as u8],
        0xfd..=0xffff => {
            let mut v = vec![0xfd];
            v.extend((n as u16).to_le_bytes());
            v
        }
        0x10000..=0xffffffff => {
            let mut v = vec![0xfe];
            v.extend((n as u32).to_le_bytes());
            v
        }
        _ => {
            let mut v = vec![0xff];
            v.extend(n.to_le_bytes());
            v
        }
    }
}

// ── Block-height push for BIP 34 coinbase scriptSig ──────────────────────────

pub fn encode_height_push(height: u32) -> Vec<u8> {
    if height == 0 {
        return vec![0x01, 0x00];
    }
    let mut le_bytes: Vec<u8> = Vec::new();
    let mut h = height;
    while h > 0 {
        le_bytes.push((h & 0xff) as u8);
        h >>= 8;
    }
    // Keep sign bit clear (positive integer)
    if le_bytes.last().copied().unwrap_or(0) & 0x80 != 0 {
        le_bytes.push(0x00);
    }
    let mut out = vec![le_bytes.len() as u8];
    out.extend(le_bytes);
    out
}

// ── Address → scriptPubKey ────────────────────────────────────────────────────

/// Convert any recognised Bitcoin address (P2PKH, P2SH, P2WPKH, P2WSH, P2TR)
/// into raw scriptPubKey bytes.  Network check is deliberately skipped so that
/// alt-coin addresses using the same format are also accepted.
pub fn address_to_script(addr_str: &str) -> Result<Vec<u8>> {
    let addr = bitcoin::Address::from_str(addr_str)
        .with_context(|| format!("Invalid address: {}", addr_str))?
        .assume_checked(); // skip network check → works for alt-coins too
    Ok(addr.script_pubkey().as_bytes().to_vec())
}

// ── Coinbase transaction builder ──────────────────────────────────────────────
//
// Returns (coinbase1_bytes, coinbase2_bytes) for stratum:
//   full_coinbase = coinbase1 ++ extranonce1(4) ++ extranonce2(4) ++ coinbase2
//
// coinbase1 ends immediately before the extranonce placeholder.
// coinbase2 starts immediately after the extranonce placeholder.

pub struct CoinbaseParts {
    pub coinbase1: Vec<u8>,
    pub coinbase2: Vec<u8>,
}

pub fn build_coinbase(
    height: u32,
    miner_address: &str,
    block_value: u64,          // satoshis
    witness_commitment: Option<&str>, // hex scriptPubKey from GBT
    extranonce1_len: usize,    // typically 4
    extranonce2_len: usize,    // typically 4
) -> Result<CoinbaseParts> {
    // --- scriptSig components ---
    let height_push  = encode_height_push(height);
    let pool_tag     = b"/stratum-solo/";       // arbitrary miner tag

    // Total script length = height_push + 8 bytes extranonce + pool_tag
    let script_len = height_push.len() + extranonce1_len + extranonce2_len + pool_tag.len();
    anyhow::ensure!(script_len <= 100, "Coinbase scriptSig too long");

    // --- coinbase1: version + input + partial scriptSig (up to extranonce) ---
    let mut cb1: Vec<u8> = Vec::new();

    // Version (int32 LE) = 1
    cb1.extend(1_u32.to_le_bytes());

    // Input count = 1
    cb1.push(0x01);

    // Previous output hash = all zeros (coinbase input)
    cb1.extend([0u8; 32]);
    // Previous output index = 0xffffffff
    cb1.extend(0xffff_ffff_u32.to_le_bytes());

    // scriptSig length varint (full length including extranonce)
    cb1.extend(encode_varint(script_len as u64));

    // height push bytes
    cb1.extend(&height_push);

    // *** coinbase1 ends here — extranonce1 + extranonce2 go here ***

    // --- coinbase2: pool_tag + sequence + outputs + locktime ---
    let mut cb2: Vec<u8> = Vec::new();

    // Rest of the scriptSig = pool tag
    cb2.extend_from_slice(pool_tag);

    // Sequence = 0xffffffff
    cb2.extend(0xffff_ffff_u32.to_le_bytes());

    // Outputs
    let miner_script  = address_to_script(miner_address)?;
    let output_count  = if witness_commitment.is_some() { 2u64 } else { 1u64 };
    cb2.extend(encode_varint(output_count));

    // Output 0: miner payout
    cb2.extend(block_value.to_le_bytes());               // value (satoshis)
    cb2.extend(encode_varint(miner_script.len() as u64));
    cb2.extend(&miner_script);

    // Output 1 (segwit): witness commitment (value = 0)
    if let Some(wc_hex) = witness_commitment {
        let wc_script = hex::decode(wc_hex)
            .context("Invalid witness commitment hex")?;
        cb2.extend(0_u64.to_le_bytes());                 // value = 0
        cb2.extend(encode_varint(wc_script.len() as u64));
        cb2.extend(&wc_script);
    }

    // Locktime = 0
    cb2.extend(0_u32.to_le_bytes());

    Ok(CoinbaseParts { coinbase1: cb1, coinbase2: cb2 })
}

/// Hash a full coinbase transaction (given its assembled bytes).
pub fn hash_coinbase(coinbase_bytes: &[u8]) -> [u8; 32] {
    sha256d(coinbase_bytes)
}

/// Assemble coinbase from stratum parts.
pub fn assemble_coinbase(
    coinbase1: &[u8],
    extranonce1: &[u8],
    extranonce2: &[u8],
    coinbase2: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(
        coinbase1.len() + extranonce1.len() + extranonce2.len() + coinbase2.len(),
    );
    out.extend_from_slice(coinbase1);
    out.extend_from_slice(extranonce1);
    out.extend_from_slice(extranonce2);
    out.extend_from_slice(coinbase2);
    out
}

// ── Merkle root ───────────────────────────────────────────────────────────────

/// Compute the Merkle root for a block, given:
/// - the coinbase tx hash (as raw 32 bytes, natural/internal order)
/// - the list of Merkle branch hashes from GBT (hex strings, internal order)
pub fn compute_merkle_root(
    coinbase_hash: &[u8; 32],
    branches: &[String],
) -> Result<[u8; 32]> {
    let mut root = *coinbase_hash;
    for branch_hex in branches {
        let branch = hex::decode(branch_hex)
            .with_context(|| format!("Invalid merkle branch hex: {}", branch_hex))?;
        anyhow::ensure!(branch.len() == 32, "Merkle branch must be 32 bytes");
        let mut combined = [0u8; 64];
        combined[..32].copy_from_slice(&root);
        combined[32..].copy_from_slice(&branch);
        root = sha256d(&combined);
    }
    Ok(root)
}

/// Compute the Merkle branch list for GBT transactions (not needed for solo mining
/// since GBT already returns branches, but included for completeness).
pub fn build_merkle_branches(txid_hashes: &[[u8; 32]]) -> Vec<[u8; 32]> {
    if txid_hashes.is_empty() {
        return vec![];
    }
    let mut branches: Vec<[u8; 32]> = Vec::new();
    let mut hashes = txid_hashes.to_vec();
    while hashes.len() > 1 {
        branches.push(hashes[1]); // first branch is always the second tx
        let mut next = Vec::new();
        for chunk in hashes.chunks(2) {
            if chunk.len() == 2 {
                let mut combined = [0u8; 64];
                combined[..32].copy_from_slice(&chunk[0]);
                combined[32..].copy_from_slice(&chunk[1]);
                next.push(sha256d(&combined));
            } else {
                // Odd node: duplicate
                let mut combined = [0u8; 64];
                combined[..32].copy_from_slice(&chunk[0]);
                combined[32..].copy_from_slice(&chunk[0]);
                next.push(sha256d(&combined));
            }
        }
        hashes = next;
    }
    branches
}

// ── Block header ─────────────────────────────────────────────────────────────

/// Build the 80-byte block header.
///
/// All inputs are in "internal" byte order (little-endian 256-bit values).
pub fn build_block_header(
    version: u32,
    prev_hash: &[u8; 32],   // internal order (already LE)
    merkle_root: &[u8; 32], // internal order
    time: u32,
    bits: u32,
    nonce: u32,
) -> [u8; 80] {
    let mut header = [0u8; 80];
    header[0..4].copy_from_slice(&version.to_le_bytes());
    header[4..36].copy_from_slice(prev_hash);
    header[36..68].copy_from_slice(merkle_root);
    header[68..72].copy_from_slice(&time.to_le_bytes());
    header[72..76].copy_from_slice(&bits.to_le_bytes());
    header[76..80].copy_from_slice(&nonce.to_le_bytes());
    header
}

/// Hash a block header → double-SHA-256 in display order (reversed).
pub fn hash_block_header(header: &[u8; 80]) -> [u8; 32] {
    sha256d(header)
}

// ── Difficulty helpers ────────────────────────────────────────────────────────

/// Bitcoin difficulty-1 share target (big-endian 256-bit).
/// = 0x00000000FFFF0000000000000000000000000000000000000000000000000000
const DIFF1_TARGET: [u8; 32] = {
    let mut t = [0u8; 32];
    t[4]  = 0xff;
    t[5]  = 0xff;
    t
};

/// Convert compact `bits` field to a 256-bit target (big-endian).
pub fn bits_to_target(bits: u32) -> [u8; 32] {
    let exponent = ((bits >> 24) & 0xff) as usize;
    let mantissa = bits & 0x00ff_ffff;
    let mut target = [0u8; 32];
    if exponent <= 3 {
        let shifted = mantissa >> (8 * (3 - exponent));
        target[29..32].copy_from_slice(&shifted.to_be_bytes()[1..]);
    } else if exponent <= 32 {
        let start = 32 - exponent;
        let mb = mantissa.to_be_bytes();
        if start < 32 { target[start] = mb[1]; }
        if start + 1 < 32 { target[start + 1] = mb[2]; }
        if start + 2 < 32 { target[start + 2] = mb[3]; }
    }
    target
}

/// Convert a share difficulty value into a 256-bit target (big-endian).
///
/// Uses f64 long-division over the DIFF1 bytes.  Precision is sufficient
/// for share-difficulty checking up to ~2^53 (far beyond any ASIC farm).
pub fn difficulty_to_target(difficulty: f64) -> [u8; 32] {
    if difficulty < 1.0 {
        return DIFF1_TARGET;
    }
    let mut result = [0u8; 32];
    let mut carry = 0.0_f64;
    for i in 0..32 {
        let val = carry * 256.0 + DIFF1_TARGET[i] as f64;
        let q = (val / difficulty).floor();
        carry = val - q * difficulty;
        result[i] = q.clamp(0.0, 255.0) as u8;
    }
    result
}

/// Check whether a block/share hash (internal LE order) meets the given target
/// (big-endian). Returns true if hash ≤ target.
pub fn hash_meets_target(hash_le: &[u8; 32], target_be: &[u8; 32]) -> bool {
    // Reverse hash to big-endian for comparison
    let mut hash_be = *hash_le;
    hash_be.reverse();
    hash_be <= *target_be
}

// ── Stratum byte-order helpers ────────────────────────────────────────────────

/// Stratum prevhash: reverse each 4-byte word of the RPC prevhash.
/// (RPC returns big-endian display; stratum uses per-word-reversed LE.)
pub fn stratum_prevhash(rpc_hex: &str) -> String {
    let bytes = hex::decode(rpc_hex).expect("bad prevhash hex");
    assert_eq!(bytes.len(), 32, "prevhash must be 32 bytes");
    let swapped: Vec<u8> = bytes
        .chunks(4)
        .flat_map(|c| c.iter().rev().copied())
        .collect();
    hex::encode(swapped)
}

/// Convert RPC prevhash (big-endian display hex) to internal LE bytes for
/// inclusion in the block header.
pub fn prevhash_to_internal(rpc_hex: &str) -> [u8; 32] {
    let mut bytes: [u8; 32] = hex::decode(rpc_hex)
        .expect("bad prevhash hex")
        .try_into()
        .expect("wrong length");
    bytes.reverse(); // big-endian display → little-endian internal
    bytes
}

/// Compute the Merkle branches from GBT transaction hashes (internal LE order).
/// GBT returns txid/hash as display-order (big-endian); invert each.
pub fn gbt_txhash_to_internal(txid_hex: &str) -> [u8; 32] {
    let mut bytes: [u8; 32] = hex::decode(txid_hex)
        .expect("invalid txid")
        .try_into()
        .expect("wrong length");
    bytes.reverse();
    bytes
}

// ── SegWit coinbase conversion ────────────────────────────────────────────────

/// Convert a non-witness coinbase transaction into SegWit serialization by
/// inserting marker+flag (0x00 0x01) after the version field and appending the
/// required witness for the coinbase input (one item: 32 zero bytes) before
/// the locktime field.
///
/// Required whenever `default_witness_commitment` is present in the GBT.
pub fn to_segwit_coinbase(non_witness: &[u8]) -> Vec<u8> {
    // Layout of non_witness coinbase:
    //   [0..4]            = version (4 bytes LE)
    //   [4..len-4]        = inputs + outputs
    //   [len-4..len]      = locktime (4 bytes LE)
    assert!(non_witness.len() > 8, "coinbase too short");
    let body_end = non_witness.len() - 4;

    let mut out = Vec::with_capacity(non_witness.len() + 2 + 34);
    out.extend_from_slice(&non_witness[..4]);  // version
    out.push(0x00);                             // segwit marker
    out.push(0x01);                             // segwit flag
    out.extend_from_slice(&non_witness[4..body_end]); // inputs + outputs
    // Coinbase input witness: one item of 32 zero bytes
    out.push(0x01);          // 1 witness item
    out.push(0x20);          // item length = 32
    out.extend([0u8; 32]);   // witness reserved value
    out.extend_from_slice(&non_witness[body_end..]); // locktime
    out
}
