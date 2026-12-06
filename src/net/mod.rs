pub mod client;
pub mod discovery;
pub mod host;
pub mod protocol;
pub mod rollback;
pub mod rom_sync;

#[cfg(test)]
mod integration_tests {
    use super::*;
    use crate::cheat::CheatEntry;
    use crate::config::RuntimePaths;
    use crate::net::client::ClientEvent;
    use crate::net::host::{HostCommand, HostEvent, HostStartParams};
    use crate::net::protocol::compress_state;
    use std::collections::HashMap;
    use std::net::{IpAddr, Ipv4Addr};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    #[test]
    fn lan_discovery_rom_auto_sync_late_join_and_clean_leave() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(2)
            .build()
            .unwrap();

        let base = std::env::temp_dir().join(format!(
            "lanretro_e2e_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let host_paths = RuntimePaths::from_root(base.join("host_runtime"));
        let client_paths = RuntimePaths::from_root(base.join("client_runtime"));

        // Prepare larger dummy arcade ROM (1.2MB) + neogeo BIOS on host only to stress-test chunked transfer + concurrent UDP/TCP traffic
        let rom_path = host_paths.roms.join("arcade").join("kof97.zip");
        let bios_path = host_paths.roms.join("arcade").join("neogeo.zip");
        let rom_bytes: Vec<u8> = (0..(1200 * 1024)).map(|i| (i % 251) as u8).collect();
        let bios_bytes = vec![0x50u8, 0x4B, 0x03, 0x04, 0x11, 0x22, 0x33, 0x44, 0x55];
        std::fs::write(&rom_path, &rom_bytes).unwrap();
        std::fs::write(&bios_path, &bios_bytes).unwrap();

        let (primary_rel, hosted_files) =
            rom_sync::collect_required_files(&rom_path, "fbneo", &host_paths).unwrap();
        assert_eq!(primary_rel, "arcade/kof97.zip");
        assert!(
            hosted_files
                .iter()
                .any(|f| f.spec.rel_path == "arcade/neogeo.zip"),
            "Host should automatically include neogeo.zip BIOS dependency"
        );

        // Start discovery service on ephemeral test port
        let disc_port = 46888;
        let rooms = Arc::new(Mutex::new(HashMap::new()));
        let empty_host = Arc::new(Mutex::new(None));
        let disc_client =
            discovery::spawn_discovery_service(rt.handle(), disc_port, Arc::clone(&rooms), empty_host);

        // Start Host
        let host = host::start_host(
            rt.handle(),
            HostStartParams {
                room_name: "测试街机房".into(),
                host_name: "Host1P".into(),
                discovery_port: disc_port,
                control_port: 0,
                udp_port: 0,
                core_id: "fbneo".into(),
                game_title: "kof97".into(),
                primary_rom_rel_path: primary_rel,
                max_players: 4,
                input_delay: 1,
                max_rollback: 8,
                hosted_files,
                shared_hosted_beacon: None,
            },
        )
        .unwrap();
        disc_client.trigger_scan();

        // Wait for UDP LAN discovery beacon
        let deadline = Instant::now() + Duration::from_secs(4);
        let mut discovered_port = None;
        while Instant::now() < deadline {
            if let Ok(map) = rooms.lock() {
                if let Some(r) = map.values().find(|r| r.beacon.room_name == "测试街机房") {
                    discovered_port = Some(r.beacon.control_port);
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(discovered_port, Some(host.control_port));

        // Client connects with an empty runtime dir and must auto-pull ROM + BIOS
        let client = client::connect_to_host(
            rt.handle(),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            host.control_port,
            "Client2P".into(),
            vec!["fbneo".into()],
            client_paths.clone(),
            true,
        );

        let fake_state: Vec<u8> = (0..(300 * 1024)).map(|i| ((i * 31) % 256) as u8).collect();
        let test_cheats = vec![CheatEntry {
            desc: "无限币".into(),
            code: "00FF01:09".into(),
            enabled: true,
        }];

        let mut ready_received = false;
        let mut frame_tick: u64 = 1;
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline && !ready_received {
            // Hammer client with concurrent frame bundles during ROM download & snapshot delivery
            let _ = host.cmd_tx.send(HostCommand::BroadcastFrameBundle {
                latest_frame: frame_tick,
                frames: vec![(frame_tick, [0, 0, 0, 0])],
                state_check: None,
            });
            frame_tick += 1;
            while let Ok(hev) = host.event_rx.try_recv() {
                if let HostEvent::ClientRequestJoinSnapshot {
                    client_id,
                    desired_seat,
                    ..
                } = hev
                {
                    let _ = host.cmd_tx.send(HostCommand::SendJoinSnapshot {
                        client_id,
                        assigned_seat: desired_seat,
                        frame: 42,
                        compressed_state: compress_state(&fake_state).unwrap(),
                        state_crc32: crc32fast::hash(&fake_state),
                        cheats: test_cheats.clone(),
                    });
                }
            }
            while let Ok(cev) = client.event_rx.try_recv() {
                if let ClientEvent::ReadyToPlay {
                    assigned_seat,
                    frame,
                    raw_state,
                    cheats,
                    local_rom_path,
                    ..
                } = cev
                {
                    assert_eq!(assigned_seat, Some(1), "Client should auto-assign to 2P (seat 1)");
                    assert_eq!(frame, 42);
                    assert_eq!(raw_state, fake_state);
                    assert_eq!(cheats, test_cheats);
                    assert_eq!(std::fs::read(&local_rom_path).unwrap(), rom_bytes);
                    let synced_bios = client_paths.roms.join("arcade").join("neogeo.zip");
                    assert_eq!(std::fs::read(&synced_bios).unwrap(), bios_bytes);
                    ready_received = true;
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(ready_received, "Client should complete ROM+BIOS pull and receive late-join snapshot");

        // Client cleanly leaves -> host receives disconnect and frees 2P seat
        client.leave("测试退出");
        let mut freed = None;
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && freed.is_none() {
            while let Ok(hev) = host.event_rx.try_recv() {
                if let HostEvent::ClientDisconnected { freed_seat, .. } = hev {
                    freed = Some(freed_seat);
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(freed, Some(Some(1)), "Host must immediately release 2P seat on client exit");

        host.stop("test done");
        disc_client.stop();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn downloaded_libretro_cores_load_valid_abi() {
        let cores_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("runtime")
            .join("cores");
        if !cores_dir.exists() {
            return;
        }
        for core_id in ["fbneo", "fceumm", "snes9x", "mgba", "mame2003_plus"] {
            let path = crate::libretro::catalog::core_library_path(&cores_dir, core_id);
            if !path.exists() {
                continue;
            }
            unsafe {
                let lib = libloading::Library::new(&path).expect("load dll");
                let api: libloading::Symbol<crate::libretro::sys::FnRetroApiVersion> =
                    lib.get(b"retro_api_version\0").expect("retro_api_version");
                assert_eq!(api(), crate::libretro::sys::RETRO_API_VERSION);
            }
        }
    }

    #[test]
    fn loads_chinese_path_md_rom_with_genesis_plus_gx() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("dist")
            .join("lanretro-win64")
            .join("runtime");
        let core_path = root.join("cores").join("genesis_plus_gx_libretro.dll");
        let rom_path = root
            .join("roms")
            .join("md")
            .join("世嘉MD 252个HACK修改版游戏分享")
            .join("魂斗罗 8人版V3")
            .join("Contra_-_Hard_Corps_U__IT_GAMER_-_INVASION_v3_0.bin");
        if !core_path.exists() || !rom_path.exists() {
            return;
        }
        let mut core = crate::libretro::core::LibretroCore::load(
            "genesis_plus_gx",
            &core_path,
            &rom_path,
            &root.join("system"),
            &root.join("saves"),
            "Tester",
            None,
        )
        .expect("Genesis Plus GX should load MD ROM inside Chinese folder");
        core.run_frame([0; 4], false);
        let fb = core.frame_buffer().expect("frame buffer");
        assert!(fb.width > 0 && fb.height > 0);
    }
}
