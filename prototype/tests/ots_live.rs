//! OpenTimestamps against the real network (#32). Ignored by default: the build machine can't
//! reach the calendars. The `ots-live` GitHub workflow runs them:
//! `cargo test --release --test ots_live -- --ignored`, with `OTS_EXAMPLES` pointing at the
//! reference client's `examples/` files (hello-world.txt and its .ots, fetched at run time).
#![cfg(feature = "sync")]

use rakkan::ots::{OtsFile, net};
use sha2::Digest;

#[test]
#[ignore]
fn a_real_bitcoin_proof_checks_out() {
    let dir = std::env::var("OTS_EXAMPLES").expect("OTS_EXAMPLES");
    let data = std::fs::read(format!("{dir}/hello-world.txt")).unwrap();
    let f = OtsFile::read(&std::fs::read(format!("{dir}/hello-world.txt.ots")).unwrap()).unwrap();
    assert_eq!(f.digest, <[u8; 32]>::from(sha2::Sha256::digest(&data)));
    let (height, time) = f.verify_bitcoin(&mut net::merkle_root_at).unwrap().expect("the attestation matches the block's Merkle root");
    println!("hello-world.txt existed by Bitcoin block {height} (Unix time {time})");
    assert_eq!(height, 358_391);
    // the same proof for a changed file (another digest) leads to another root: no date
    let mut wrong = f.clone();
    wrong.digest[0] ^= 1;
    let rebuilt = OtsFile::read(&wrong.write()).unwrap();
    assert_eq!(rebuilt.verify_bitcoin(&mut net::merkle_root_at).unwrap(), None);
}

#[test]
#[ignore]
fn the_public_calendars_stamp_a_tree_head() {
    let root: [u8; 32] = sha2::Sha256::digest(format!("rakkan test {:?}", std::time::SystemTime::now())).into();
    let f = net::stamp(root, net::CALENDARS).unwrap();
    let pending = f.timestamp.pending();
    println!("stamped {} with {} calendar(s): {:?}", hex::encode(root), pending.len(), pending.iter().map(|p| &p.0).collect::<Vec<_>>());
    assert!(!pending.is_empty());
    let back = OtsFile::read(&f.write()).unwrap();
    assert_eq!(back.write(), f.write(), "reads back what it wrote");
    // not in a block yet: upgrading finds nothing, without failing
    let mut g = back.clone();
    assert_eq!(net::upgrade(&mut g, net::UPGRADE_FROM).unwrap(), 0);
}
