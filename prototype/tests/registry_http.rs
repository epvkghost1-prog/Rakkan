//! The registry over real HTTP (#8): the `rakkan-registry` server and Rakkan's sync client.
#![cfg(all(feature = "registry", feature = "sync"))]

use rakkan::ops::{self, FrameOptions};
use rakkan::record::{AiTraining, Registry};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("rakkan-registry-http-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn serve(dir: &Path, port: u16) -> Server {
    let child = Command::new(env!("CARGO_BIN_EXE_rakkan-registry")).env("RAKKAN_STAMP", "off").args(["--dir", dir.to_str().unwrap(), "--listen", &format!("127.0.0.1:{port}")]).spawn().unwrap();
    for _ in 0..100 {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    Server(child)
}

#[test]
fn sync_over_http_and_refuse_a_changed_log_key() {
    rakkan::wm::set_id_bits(64);
    let d = scratch("sync");
    let reg = Registry::open(&d.join("mine")).unwrap();
    let key = ops::create_key(&d.join("key.json"), "Ann Example", "ann@example.com").unwrap();
    rakkan::evidence::save_with_camera(
        &image::RgbImage::from_fn(700, 500, |x, y| image::Rgb([((x * 7) ^ (y * 13)) as u8, (x / 3) as u8, (y / 2) as u8])),
        &d.join("p.png"),
        &rakkan::evidence::test_camera(),
    )
    .unwrap();
    let opts = FrameOptions { terms: AiTraining::Ask, title: None, strength: rakkan::wm::STRENGTH, original: None, details: Default::default() };
    let f = ops::frame(&d.join("p.png"), &d.join("p.jpg"), &key, &reg, &opts).unwrap();
    let port = 18_000 + (std::process::id() % 1500) as u16;
    let url = format!("http://127.0.0.1:{port}");
    {
        let _s = serve(&d.join("server"), port);
        let r = rakkan::sync::sync(&reg, &url).unwrap();
        assert_eq!((r.logged, r.refused.len()), (1, 0), "{r:?}");
        assert_eq!(rakkan::sync::terms(&url, &f.signed.record.id).unwrap(), "constrained");
        let hits = rakkan::sync::search(&url, &image::open(&f.output).unwrap().to_rgb8()).unwrap();
        assert_eq!(hits.first().map(|h| h.record_id.as_str()), Some(f.signed.record.id.as_str()), "{hits:?}");
        assert!(ops::verify(&f.output, &reg).unwrap().text().contains("in the public ledger as item 1 of 1"));
        // syncing again sends nothing
        assert_eq!(rakkan::sync::sync(&reg, &url).unwrap().logged, 0);
    }
    // the same address, now a registry with another key: refused, nothing kept
    let _s = serve(&d.join("impostor"), port);
    let e = rakkan::sync::sync(&reg, &url).unwrap_err();
    assert!(e.contains("different log key"), "{e}");
    let _ = std::fs::remove_dir_all(&d);
}
