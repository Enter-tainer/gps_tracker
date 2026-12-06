use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ble_sim::ble_read_window::{
    parse_read_window_request, stream_read_window, ReadWindowRequest, READ_WINDOW_FLAG_DONE,
    READ_WINDOW_FLAG_ERROR, READ_WINDOW_FRAME_OVERHEAD,
};
use ble_sim::ble_tx::{self, notify_with_backpressure_timeout};
use ble_sim::dual_adv::{
    build_dual_sets, encode_nus_adv_and_scan_data, DEVICE_NAME, MAX_GATT_PAYLOAD,
};
use ble_sim::findmy_crypto::derive_advertisement;
use ble_sim::sim_sdc::{
    create_sim_controller, AclTxPacing, SimSdcConfig, SimSdcHandle,
};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use trouble_host::prelude::*;

const TEST_PRIV_KEY: [u8; 28] = [0x11u8; 28];
const TEST_SK0: [u8; 32] = [0x22u8; 32];
const DEVICE_MAC: [u8; 6] = [0x12, 0x34, 0x56, 0x78, 0x9A, 0xCE];
const PEER_MAC: [u8; 6] = [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xC1];
const CMD_GET_SYS_INFO: u8 = 0x06;
const CMD_READ_WINDOW: u8 = 0x11;
const WINDOW_SIZE_BYTES: u32 = 8192;

macro_rules! define_test_pool {
    ($pool_name:ident, $pkt_name:ident, $state_type:ident, $state_static:ident, $oom_static:ident, $mod_name:ident, $server_name:ident, $cap:expr) => {
        struct $state_type {
            free: [bool; $cap],
        }

        static $state_static: Mutex<$state_type> = Mutex::new($state_type {
            free: [true; $cap],
        });
        static $oom_static: AtomicUsize = AtomicUsize::new(0);

        pub struct $pkt_name {
            idx: usize,
            data: Box<[u8; 251]>,
        }

        impl AsRef<[u8]> for $pkt_name {
            fn as_ref(&self) -> &[u8] {
                &self.data[..]
            }
        }

        impl AsMut<[u8]> for $pkt_name {
            fn as_mut(&mut self) -> &mut [u8] {
                &mut self.data[..]
            }
        }

        impl Drop for $pkt_name {
            fn drop(&mut self) {
                let mut guard = $state_static.lock().expect("pool lock");
                guard.free[self.idx] = true;
            }
        }

        impl Packet for $pkt_name {}

        pub struct $pool_name;

        #[allow(dead_code)]
        impl $pool_name {
            fn available() -> usize {
                let guard = $state_static.lock().expect("pool lock");
                guard.free.iter().filter(|&&f| f).count()
            }

            fn oom_count() -> usize {
                $oom_static.load(Ordering::Relaxed)
            }
        }

        impl PacketPool for $pool_name {
            type Packet = $pkt_name;
            const MTU: usize = 251;

            fn capacity() -> usize {
                $cap
            }

            fn allocate() -> Option<Self::Packet> {
                let mut guard = $state_static.lock().expect("pool lock");
                for idx in 0..$cap {
                    if guard.free[idx] {
                        guard.free[idx] = false;
                        return Some($pkt_name {
                            idx,
                            data: Box::new([0u8; 251]),
                        });
                    }
                }
                $oom_static.fetch_add(1, Ordering::Relaxed);
                None
            }
        }

        #[allow(dead_code)]
        mod $mod_name {
            use super::*;

            #[gatt_service(uuid = "6e400001-b5a3-f393-e0a9-e50e24dcca9e")]
            pub struct TestNusService {
                #[characteristic(
                    uuid = "6e400002-b5a3-f393-e0a9-e50e24dcca9e",
                    write,
                    write_without_response
                )]
                pub rx: heapless::Vec<u8, MAX_GATT_PAYLOAD>,
                #[characteristic(uuid = "6e400003-b5a3-f393-e0a9-e50e24dcca9e", notify)]
                pub tx: heapless::Vec<u8, MAX_GATT_PAYLOAD>,
            }

            #[gatt_server(packet_type = $pool_name)]
            pub struct $server_name {
                pub nus: TestNusService,
            }
        }
        use $mod_name::$server_name;
    };
}

define_test_pool!(Pool8Raw, Pkt8Raw, Pool8RawState, POOL8_RAW_STATE, POOL8_RAW_OOM, mod_server_8_raw, Server8Raw, 8);
define_test_pool!(Pool8Stress, Pkt8Stress, Pool8StressState, POOL8_STRESS_STATE, POOL8_STRESS_OOM, mod_server_8_stress, Server8Stress, 8);
define_test_pool!(Pool16Prod, Pkt16Prod, Pool16ProdState, POOL16_PROD_STATE, POOL16_PROD_OOM, mod_server_16_prod, Server16Prod, 16);
define_test_pool!(Pool8Disc, Pkt8Disc, Pool8DiscState, POOL8_DISC_STATE, POOL8_DISC_OOM, mod_server_8_disc, Server8Disc, 8);
define_test_pool!(Pool8Freeze, Pkt8Freeze, Pool8FreezeState, POOL8_FREEZE_STATE, POOL8_FREEZE_OOM, mod_server_8_freeze, Server8Freeze, 8);

fn deterministic_bytes(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed | 1;
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        for b in x.to_le_bytes() {
            if out.len() < len {
                out.push(b);
            }
        }
    }
    out
}

fn encode_read_window_cmd(offset: u32, window_len: u32, max_chunk_bytes: u16) -> Vec<u8> {
    let mut cmd = Vec::with_capacity(13);
    cmd.push(CMD_READ_WINDOW);
    cmd.extend_from_slice(&10u16.to_le_bytes());
    cmd.extend_from_slice(&offset.to_le_bytes());
    cmd.extend_from_slice(&window_len.to_le_bytes());
    cmd.extend_from_slice(&max_chunk_bytes.to_le_bytes());
    cmd
}

fn inject_att_write_cmd(sim: &SimSdcHandle, conn_handle: u16, attr_handle: u16, data: &[u8]) {
    let mut pdu = Vec::with_capacity(3 + data.len());
    pdu.push(0x52); // ATT Write Command (matches Web Bluetooth writeValueWithoutResponse)
    pdu.extend_from_slice(&attr_handle.to_le_bytes());
    pdu.extend_from_slice(data);
    sim.inject_att_pdu(conn_handle, &pdu);
}

fn inject_att_write_req(sim: &SimSdcHandle, conn_handle: u16, attr_handle: u16, data: &[u8]) {
    let mut pdu = Vec::with_capacity(3 + data.len());
    pdu.push(0x12); // ATT Write Request
    pdu.extend_from_slice(&attr_handle.to_le_bytes());
    pdu.extend_from_slice(data);
    sim.inject_att_pdu(conn_handle, &pdu);
}

async fn central_setup_gatt(
    sim: &SimSdcHandle,
    conn_handle: u16,
    tx_cccd_handle: u16,
    exchange_mtu: Option<u16>,
) {
    if let Some(mtu) = exchange_mtu {
        let mtu_bytes = mtu.to_le_bytes();
        sim.inject_att_pdu(conn_handle, &[0x02, mtu_bytes[0], mtu_bytes[1]]);
        let (_, mtu_rsp) = sim
            .wait_tx_att_pdu(Duration::from_secs(2))
            .await
            .expect("Exchange MTU Response");
        assert_eq!(mtu_rsp[0], 0x03, "expected ATT Exchange MTU Response (0x03)");
    }

    inject_att_write_req(sim, conn_handle, tx_cccd_handle, &[0x01, 0x00]);
    let (_, cccd_rsp) = sim
        .wait_tx_att_pdu(Duration::from_secs(2))
        .await
        .expect("CCCD Write Response");
    assert_eq!(cccd_rsp, vec![0x13], "expected ATT Write Response (0x13)");
}

struct ParsedNotifyFrame<'a> {
    offset: u32,
    flags: u8,
    data: &'a [u8],
}

fn parse_notify_frame(pdu: &[u8], expected_tx_handle: u16) -> ParsedNotifyFrame<'_> {
    assert_eq!(pdu.first(), Some(&0x1B), "expected ATT Handle Value Notification");
    assert!(pdu.len() >= 3 + READ_WINDOW_FRAME_OVERHEAD);
    let handle = u16::from_le_bytes([pdu[1], pdu[2]]);
    assert_eq!(handle, expected_tx_handle);
    let val = &pdu[3..];
    let outer_len = u16::from_le_bytes([val[0], val[1]]) as usize;
    assert_eq!(val.len(), 2 + outer_len);
    let offset = u32::from_le_bytes([val[2], val[3], val[4], val[5]]);
    let flags = val[6];
    let data_len = u16::from_le_bytes([val[7], val[8]]) as usize;
    assert_eq!(outer_len, 7 + data_len);
    ParsedNotifyFrame {
        offset,
        flags,
        data: &val[READ_WINDOW_FRAME_OVERHEAD..READ_WINDOW_FRAME_OVERHEAD + data_len],
    }
}

async fn receive_window(
    sim: &SimSdcHandle,
    tx_handle: u16,
    start_offset: u32,
    timeout: Duration,
    on_chunk: &mut dyn FnMut(usize),
) -> Vec<u8> {
    let mut window_buf = Vec::new();
    let mut expected_offset = start_offset;
    let mut chunk_idx = 0usize;
    loop {
        let (_, pdu) = sim
            .wait_tx_att_pdu(timeout)
            .await
            .unwrap_or_else(|| panic!("timeout waiting for READ_WINDOW notify at {expected_offset}"));
        let frame = parse_notify_frame(&pdu, tx_handle);
        assert_eq!(
            frame.offset, expected_offset,
            "offset mismatch: expected {expected_offset}, got {}",
            frame.offset
        );
        assert_eq!(
            frame.flags & READ_WINDOW_FLAG_ERROR,
            0,
            "unexpected READ_WINDOW_FLAG_ERROR at {expected_offset}"
        );
        window_buf.extend_from_slice(frame.data);
        expected_offset += frame.data.len() as u32;
        on_chunk(chunk_idx);
        chunk_idx += 1;
        if (frame.flags & READ_WINDOW_FLAG_DONE) != 0 {
            break;
        }
    }
    window_buf
}

async fn run_firmware_connection<'a, P: PacketPool>(
    gatt_conn: &'a GattConnection<'_, '_, P>,
    rx_handle: u16,
    tx_char: &'a Characteristic<heapless::Vec<u8, MAX_GATT_PAYLOAD>>,
    file_data: &'a [u8],
    retry_counter: &'a AtomicU32,
    rx_channel: &'a Channel<CriticalSectionRawMutex, heapless::Vec<u8, MAX_GATT_PAYLOAD>, 24>,
    use_backpressure: bool,
    last_raw_err: Option<&'a Mutex<Option<Error>>>,
    last_summary: Option<&'a Mutex<Option<ble_sim::ble_read_window::StreamSummary>>>,
) {
    rx_channel.clear();
    let mut page_buf = [0u8; 4096];

    let gatt_fut = async {
        loop {
            match gatt_conn.next().await {
                GattConnectionEvent::Disconnected { .. } => break,
                GattConnectionEvent::Gatt { event } => match event {
                    GattEvent::Write(write_ev) => {
                        let handle = write_ev.handle();
                        let mut payload = heapless::Vec::<u8, MAX_GATT_PAYLOAD>::new();
                        write_ev.with_data(|_, data| {
                            let _ = payload.extend_from_slice(data);
                        });
                        if let Ok(reply) = write_ev.accept() {
                            reply.send().await;
                        }
                        if handle == rx_handle && !payload.is_empty() {
                            rx_channel.send(payload).await;
                        }
                    }
                    other => {
                        if let Ok(reply) = other.accept() {
                            reply.send().await;
                        }
                    }
                },
                _ => {}
            }
        }
    };

    let rx_fut = async {
        let mut cmd_buf: Vec<u8> = Vec::new();
        loop {
            let pkt = rx_channel.receive().await;
            cmd_buf.extend_from_slice(&pkt);
            while cmd_buf.len() >= 3 {
                let cmd_id = cmd_buf[0];
                let plen = u16::from_le_bytes([cmd_buf[1], cmd_buf[2]]) as usize;
                if cmd_buf.len() < 3 + plen {
                    break;
                }
                let payload = cmd_buf[3..3 + plen].to_vec();
                let full_cmd = cmd_buf[..3 + plen].to_vec();
                cmd_buf.drain(..3 + plen);

                if cmd_id == CMD_READ_WINDOW {
                    let req: ReadWindowRequest =
                        parse_read_window_request(&payload).expect("valid READ_WINDOW request");
                    let max_gatt_payload = gatt_conn
                        .raw()
                        .att_mtu()
                        .saturating_sub(3)
                        .min(MAX_GATT_PAYLOAD as u16)
                        as usize;

                    let read_file = |offset: u32, dst: &mut [u8]| {
                        let off = offset as usize;
                        let n = if off >= file_data.len() {
                            0
                        } else {
                            let take = (file_data.len() - off).min(dst.len());
                            dst[..take].copy_from_slice(&file_data[off..off + take]);
                            take
                        };
                        async move { Ok::<usize, ()>(n) }
                    };

                    let send_frame = |frame: &[u8]| {
                        let mut chunk: heapless::Vec<u8, MAX_GATT_PAYLOAD> = heapless::Vec::new();
                        let copy_ok = frame.len() <= MAX_GATT_PAYLOAD
                            && chunk.extend_from_slice(frame).is_ok();
                        async move {
                            if !copy_ok {
                                return Err(());
                            }
                            if use_backpressure {
                                match ble_tx::notify_with_backpressure(|| {
                                    tx_char.notify(gatt_conn, &chunk, false)
                                })
                                .await
                                {
                                    Ok(retries) => {
                                        retry_counter.fetch_add(retries, Ordering::Relaxed);
                                        Ok(())
                                    }
                                    Err(err) => {
                                        if let Some(m) = last_raw_err {
                                            *m.lock().unwrap() = Some(err);
                                        }
                                        Err(())
                                    }
                                }
                            } else {
                                match tx_char.notify(gatt_conn, &chunk, false).await {
                                    Ok(()) => Ok(()),
                                    Err(err) => {
                                        if let Some(m) = last_raw_err {
                                            *m.lock().unwrap() = Some(err);
                                        }
                                        Err(())
                                    }
                                }
                            }
                        }
                    };

                    let summary = stream_read_window(
                        req,
                        max_gatt_payload,
                        &mut page_buf[..],
                        read_file,
                        send_frame,
                    )
                    .await;
                    if let Some(m) = last_summary {
                        *m.lock().unwrap() = Some(summary);
                    }
                } else if cmd_id == CMD_GET_SYS_INFO && full_cmd == [0x06, 0x00, 0x00] {
                    let mut resp = heapless::Vec::<u8, MAX_GATT_PAYLOAD>::new();
                    let _ = resp.extend_from_slice(&[0x86, 0x00, 0x04, 0x01, 0x02, 0x03, 0x04]);
                    tx_char
                        .notify(gatt_conn, &resp, false)
                        .await
                        .expect("GET_SYS_INFO echo");
                }
            }
        }
    };

    embassy_futures::select::select(gatt_fut, rx_fut).await;
}

#[tokio::test]
async fn test_raw_notify_without_backpressure_reproduces_v1_oom() {
    let pacing = AclTxPacing {
        controller_buffers: 4,
        conn_interval: Duration::from_millis(5),
        packets_per_interval: 4,
    };
    let (controller, sim) = create_sim_controller(SimSdcConfig {
        acl_pacing: Some(pacing),
        ..Default::default()
    });
    let mut resources: HostResources<Pool8Raw, 1, 2, 2> = HostResources::new();
    let stack = trouble_host::new(controller, &mut resources)
        .set_random_address(Address::random(DEVICE_MAC))
        .build();
    let mut runner = stack.runner();
    let mut peripheral = stack.peripheral();
    let server = Server8Raw::new_default(DEVICE_NAME).expect("Server init");
    let rx_handle = server.nus.rx.handle;
    let tx_cccd_handle = server.nus.tx.cccd_handle().unwrap().handle();
    let rx_channel: Channel<CriticalSectionRawMutex, heapless::Vec<u8, MAX_GATT_PAYLOAD>, 24> =
        Channel::new();

    let file_data = deterministic_bytes(7213, 0x2026_1204);
    let retries = AtomicU32::new(0);
    let last_err: Mutex<Option<Error>> = Mutex::new(None);
    let last_summary = Mutex::new(None);

    let (nus_adv, nus_adv_len, nus_scan, nus_scan_len) = encode_nus_adv_and_scan_data();
    let (findmy_payload, findmy_addr, _) = derive_advertisement(&TEST_PRIV_KEY, &TEST_SK0, 0, 90);
    let sets = build_dual_sets(
        &nus_adv[..nus_adv_len],
        &nus_scan[..nus_scan_len],
        &findmy_payload,
        findmy_addr,
    );
    let mut handles = AdvertisementSet::handles(&sets);

    tokio::select! {
        r = runner.run() => panic!("runner exited unexpectedly: {r:?}"),
        _ = async {
            let advertiser = peripheral.advertise_ext(&sets, &mut handles).await.expect("adv");
            sim.simulate_central_connect(0, 0x0040, PEER_MAC);
            let conn = advertiser.accept().await.expect("accept");
            let gatt_conn = conn.with_attribute_server(&server).expect("gatt");

            let fw = run_firmware_connection(
                &gatt_conn,
                rx_handle,
                &server.nus.tx,
                &file_data,
                &retries,
                &rx_channel,
                false,
                Some(&last_err),
                Some(&last_summary),
            );
            let central = async {
                central_setup_gatt(&sim, 0x0040, tx_cccd_handle, Some(247)).await;
                let cmd = encode_read_window_cmd(0, 8192, 0);
                inject_att_write_cmd(&sim, 0x0040, rx_handle, &cmd);

                // Drain whatever notifications make it out before OOM aborts the stream
                let mut got_bytes = 0usize;
                while let Some((_, pdu)) = sim.wait_tx_att_pdu(Duration::from_millis(80)).await {
                    if pdu.first() == Some(&0x1B) {
                        got_bytes += pdu.len().saturating_sub(3 + READ_WINDOW_FRAME_OVERHEAD);
                    }
                }
                assert!(got_bytes < 7213, "raw notify should abort before 7213 B, got {got_bytes}");
                sim.simulate_disconnect(0x0040, 0x13);
            };

            tokio::join!(fw, central);
            drop(gatt_conn);
            tokio::time::sleep(Duration::from_millis(20)).await;
        } => {}
    }

    let summary = last_summary
        .lock()
        .unwrap()
        .expect("stream_read_window summary must be recorded");
    assert!(summary.aborted, "expected raw notify stream to abort");
    assert!(summary.bytes_sent < 7213);
    assert_eq!(*last_err.lock().unwrap(), Some(Error::OutOfMemory));
    assert!(Pool8Raw::oom_count() > 0);
    assert_eq!(Pool8Raw::available(), 8);
}

#[tokio::test]
async fn test_read_window_1mb_tight_pool_with_rf_stalls() {
    let pacing = AclTxPacing {
        controller_buffers: 4,
        conn_interval: Duration::from_millis(1),
        packets_per_interval: 4,
    };
    let (controller, sim) = create_sim_controller(SimSdcConfig {
        acl_pacing: Some(pacing),
        ..Default::default()
    });
    let mut resources: HostResources<Pool8Stress, 1, 2, 2> = HostResources::new();
    let stack = trouble_host::new(controller, &mut resources)
        .set_random_address(Address::random(DEVICE_MAC))
        .build();
    let mut runner = stack.runner();
    let mut peripheral = stack.peripheral();
    let server = Server8Stress::new_default(DEVICE_NAME).expect("Server init");
    let rx_handle = server.nus.rx.handle;
    let tx_handle = server.nus.tx.handle;
    let tx_cccd_handle = server.nus.tx.cccd_handle().unwrap().handle();
    let rx_channel: Channel<CriticalSectionRawMutex, heapless::Vec<u8, MAX_GATT_PAYLOAD>, 24> =
        Channel::new();

    const FILE_LEN: usize = 1_048_713; // 1 MiB + 137 B non-aligned tail
    let file_data = deterministic_bytes(FILE_LEN, 0xDEAD_BEEF_CAFE_1234);
    let retries = AtomicU32::new(0);

    let (nus_adv, nus_adv_len, nus_scan, nus_scan_len) = encode_nus_adv_and_scan_data();
    let (findmy_payload, findmy_addr, _) = derive_advertisement(&TEST_PRIV_KEY, &TEST_SK0, 1, 80);
    let sets = build_dual_sets(
        &nus_adv[..nus_adv_len],
        &nus_scan[..nus_scan_len],
        &findmy_payload,
        findmy_addr,
    );
    let mut handles = AdvertisementSet::handles(&sets);

    tokio::select! {
        r = runner.run() => panic!("runner exited unexpectedly: {r:?}"),
        _ = async {
            let advertiser = peripheral.advertise_ext(&sets, &mut handles).await.expect("adv");
            sim.simulate_central_connect(0, 0x0040, PEER_MAC);
            let conn = advertiser.accept().await.expect("accept");
            let gatt_conn = conn.with_attribute_server(&server).expect("gatt");

            let fw = run_firmware_connection(
                &gatt_conn,
                rx_handle,
                &server.nus.tx,
                &file_data,
                &retries,
                &rx_channel,
                true,
                None,
                None,
            );
            let central = async {
                central_setup_gatt(&sim, 0x0040, tx_cccd_handle, Some(247)).await;
                let mut downloaded = Vec::with_capacity(FILE_LEN);
                let mut offset = 0u32;
                let mut win_idx = 0usize;
                let mut stall_count = 0usize;
                let t0 = Instant::now();

                while (offset as usize) < FILE_LEN {
                    let cmd = encode_read_window_cmd(offset, WINDOW_SIZE_BYTES, 0);
                    inject_att_write_cmd(&sim, 0x0040, rx_handle, &cmd);

                    let inject_stall = (win_idx % 16) == 8;
                    let sim_clone = sim.clone();
                    let mut triggered_this_win = false;

                    let chunk = receive_window(
                        &sim,
                        tx_handle,
                        offset,
                        Duration::from_secs(5),
                        &mut |pkt_idx| {
                            if inject_stall && !triggered_this_win && pkt_idx == 4 {
                                triggered_this_win = true;
                                stall_count += 1;
                                sim_clone.set_acl_tx_stalled(true);
                                let sim_unstall = sim_clone.clone();
                                tokio::spawn(async move {
                                    tokio::time::sleep(Duration::from_millis(40)).await;
                                    sim_unstall.set_acl_tx_stalled(false);
                                });
                            }
                        },
                    )
                    .await;

                    let expected_win = (FILE_LEN - offset as usize).min(WINDOW_SIZE_BYTES as usize);
                    assert_eq!(chunk.len(), expected_win, "window {win_idx} length mismatch");
                    downloaded.extend_from_slice(&chunk);
                    offset += chunk.len() as u32;
                    win_idx += 1;
                }

                assert_eq!(stall_count, 8, "expected 8 RF stalls across 129 windows");
                assert_eq!(downloaded, file_data, "1 MiB downloaded data mismatch");
                let elapsed = t0.elapsed();
                println!(
                    "[1MB TightPool=8 + 8x40ms RF Stalls] {} bytes in {:?}, retries={}, pool_oom={}, max_in_flight_acl={}",
                    FILE_LEN,
                    elapsed,
                    retries.load(Ordering::Relaxed),
                    Pool8Stress::oom_count(),
                    sim.max_in_flight_acl()
                );

                sim.simulate_disconnect(0x0040, 0x13);
            };

            tokio::join!(fw, central);
            drop(gatt_conn);
            tokio::time::sleep(Duration::from_millis(20)).await;
        } => {}
    }

    let total_retries = retries.load(Ordering::Relaxed);
    let oom = Pool8Stress::oom_count();
    assert!(total_retries >= 50, "expected >= 50 backpressure retries, got {total_retries}");
    assert!(oom >= 50, "expected >= 50 pool OOM backpressure events, got {oom}");
    assert!(sim.max_in_flight_acl() <= 4, "controller buffer cap exceeded: {}", sim.max_in_flight_acl());
    assert_eq!(Pool8Stress::available(), 8);
}

#[tokio::test]
async fn test_read_window_1mb_production_pool_16_and_min_mtu() {
    let pacing = AclTxPacing {
        controller_buffers: 4,
        conn_interval: Duration::from_millis(1),
        packets_per_interval: 4,
    };
    let (controller, sim) = create_sim_controller(SimSdcConfig {
        acl_pacing: Some(pacing),
        ..Default::default()
    });
    let mut resources: HostResources<Pool16Prod, 1, 2, 2> = HostResources::new();
    let stack = trouble_host::new(controller, &mut resources)
        .set_random_address(Address::random(DEVICE_MAC))
        .build();
    let mut runner = stack.runner();
    let mut peripheral = stack.peripheral();
    let server = Server16Prod::new_default(DEVICE_NAME).expect("Server init");
    let rx_handle = server.nus.rx.handle;
    let tx_handle = server.nus.tx.handle;
    let tx_cccd_handle = server.nus.tx.cccd_handle().unwrap().handle();
    let rx_channel: Channel<CriticalSectionRawMutex, heapless::Vec<u8, MAX_GATT_PAYLOAD>, 24> =
        Channel::new();

    const FILE_LEN: usize = 1_048_576; // 1 MiB
    let file_data = deterministic_bytes(FILE_LEN, 0x1234_5678_9ABC_DEF0);
    let retries = AtomicU32::new(0);

    let (nus_adv, nus_adv_len, nus_scan, nus_scan_len) = encode_nus_adv_and_scan_data();
    let (findmy_payload, findmy_addr, _) = derive_advertisement(&TEST_PRIV_KEY, &TEST_SK0, 2, 85);
    let sets = build_dual_sets(
        &nus_adv[..nus_adv_len],
        &nus_scan[..nus_scan_len],
        &findmy_payload,
        findmy_addr,
    );
    let mut handles = AdvertisementSet::handles(&sets);

    tokio::select! {
        r = runner.run() => panic!("runner exited unexpectedly: {r:?}"),
        _ = async {
            // Session 1: MTU 247, download full 1 MiB, then send GET_SYS_INFO
            {
                let advertiser = peripheral.advertise_ext(&sets, &mut handles).await.expect("adv1");
                sim.simulate_central_connect(0, 0x0040, PEER_MAC);
                let conn = advertiser.accept().await.expect("accept1");
                let gatt_conn = conn.with_attribute_server(&server).expect("gatt1");

                let fw = run_firmware_connection(
                    &gatt_conn,
                    rx_handle,
                    &server.nus.tx,
                    &file_data,
                    &retries,
                    &rx_channel,
                    true,
                    None,
                    None,
                );
                let central = async {
                    central_setup_gatt(&sim, 0x0040, tx_cccd_handle, Some(247)).await;
                    let mut downloaded = Vec::with_capacity(FILE_LEN);
                    let mut offset = 0u32;
                    while (offset as usize) < FILE_LEN {
                        let cmd = encode_read_window_cmd(offset, WINDOW_SIZE_BYTES, 0);
                        inject_att_write_cmd(&sim, 0x0040, rx_handle, &cmd);
                        let chunk = receive_window(
                            &sim,
                            tx_handle,
                            offset,
                            Duration::from_secs(5),
                            &mut |_| {},
                        )
                        .await;
                        downloaded.extend_from_slice(&chunk);
                        offset += chunk.len() as u32;
                    }
                    assert_eq!(downloaded, file_data);

                    // Verify normal GATT command still works after 1 MiB stream
                    inject_att_write_req(&sim, 0x0040, rx_handle, &[0x06, 0x00, 0x00]);
                    let mut saw_rsp = false;
                    let mut saw_notify = false;
                    for _ in 0..4 {
                        let (_, pdu) = sim
                            .wait_tx_att_pdu(Duration::from_secs(2))
                            .await
                            .expect("GET_SYS_INFO response");
                        if pdu == [0x13] {
                            saw_rsp = true;
                        } else if pdu.first() == Some(&0x1B) {
                            assert_eq!(u16::from_le_bytes([pdu[1], pdu[2]]), tx_handle);
                            assert_eq!(&pdu[3..], &[0x86, 0x00, 0x04, 0x01, 0x02, 0x03, 0x04]);
                            saw_notify = true;
                        }
                        if saw_rsp && saw_notify {
                            break;
                        }
                    }
                    assert!(saw_rsp && saw_notify, "expected both ATT WriteRsp and TX Notify");

                    println!(
                        "[1MB ProdPool=16 MTU=247] {} bytes OK, retries={}, pool_oom={}",
                        FILE_LEN,
                        retries.load(Ordering::Relaxed),
                        Pool16Prod::oom_count()
                    );
                    sim.simulate_disconnect(0x0040, 0x13);
                };

                tokio::join!(fw, central);
                drop(gatt_conn);
                tokio::time::sleep(Duration::from_millis(20)).await;
            }

            // Session 2: default ATT MTU = 23 (20 B GATT payload -> 11 B data/pkt), 4096 B window (~373 pkts)
            {
                let advertiser = peripheral.advertise_ext(&sets, &mut handles).await.expect("adv2");
                sim.simulate_central_connect(0, 0x0041, PEER_MAC);
                let conn = advertiser.accept().await.expect("accept2");
                let gatt_conn = conn.with_attribute_server(&server).expect("gatt2");

                let fw = run_firmware_connection(
                    &gatt_conn,
                    rx_handle,
                    &server.nus.tx,
                    &file_data,
                    &retries,
                    &rx_channel,
                    true,
                    None,
                    None,
                );
                let central = async {
                    central_setup_gatt(&sim, 0x0041, tx_cccd_handle, None).await;
                    let cmd = encode_read_window_cmd(0, 4096, 0);
                    inject_att_write_cmd(&sim, 0x0041, rx_handle, &cmd);
                    let mut pkt_count = 0usize;
                    let chunk = receive_window(
                        &sim,
                        tx_handle,
                        0,
                        Duration::from_secs(5),
                        &mut |_| {
                            pkt_count += 1;
                        },
                    )
                    .await;
                    assert_eq!(chunk.len(), 4096);
                    assert_eq!(&chunk[..], &file_data[..4096]);
                    assert!(pkt_count >= 370, "expected >= 370 packets at MTU 23, got {pkt_count}");
                    sim.simulate_disconnect(0x0041, 0x13);
                };

                tokio::join!(fw, central);
                drop(gatt_conn);
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        } => {}
    }

    assert_eq!(Pool16Prod::available(), 16);
}

#[tokio::test]
async fn test_disconnect_mid_backpressure_stall_and_reconnect() {
    let pacing = AclTxPacing {
        controller_buffers: 4,
        conn_interval: Duration::from_millis(2),
        packets_per_interval: 4,
    };
    let (controller, sim) = create_sim_controller(SimSdcConfig {
        acl_pacing: Some(pacing),
        ..Default::default()
    });
    let mut resources: HostResources<Pool8Disc, 1, 2, 2> = HostResources::new();
    let stack = trouble_host::new(controller, &mut resources)
        .set_random_address(Address::random(DEVICE_MAC))
        .build();
    let mut runner = stack.runner();
    let mut peripheral = stack.peripheral();
    let server = Server8Disc::new_default(DEVICE_NAME).expect("Server init");
    let rx_handle = server.nus.rx.handle;
    let tx_handle = server.nus.tx.handle;
    let tx_cccd_handle = server.nus.tx.cccd_handle().unwrap().handle();
    let rx_channel: Channel<CriticalSectionRawMutex, heapless::Vec<u8, MAX_GATT_PAYLOAD>, 24> =
        Channel::new();

    let file_data = deterministic_bytes(16_384, 0xABCD_0102_0304);
    let retries = Arc::new(AtomicU32::new(0));

    let (nus_adv, nus_adv_len, nus_scan, nus_scan_len) = encode_nus_adv_and_scan_data();
    let (findmy_payload, findmy_addr, _) = derive_advertisement(&TEST_PRIV_KEY, &TEST_SK0, 3, 75);
    let sets = build_dual_sets(
        &nus_adv[..nus_adv_len],
        &nus_scan[..nus_scan_len],
        &findmy_payload,
        findmy_addr,
    );
    let mut handles = AdvertisementSet::handles(&sets);

    tokio::select! {
        r = runner.run() => panic!("runner exited unexpectedly: {r:?}"),
        _ = async {
            // Connection 1: stall ACL TX, wait until backpressure retries >= 1, disconnect mid-stall
            {
                let advertiser = peripheral.advertise_ext(&sets, &mut handles).await.expect("adv1");
                sim.simulate_central_connect(0, 0x0040, PEER_MAC);
                let conn = advertiser.accept().await.expect("accept1");
                let gatt_conn = conn.with_attribute_server(&server).expect("gatt1");

                let t_fw_done = Arc::new(Mutex::new(None::<Duration>));
                let t_disc_start = Arc::new(Mutex::new(None::<Instant>));

                let fw = async {
                    run_firmware_connection(
                        &gatt_conn,
                        rx_handle,
                        &server.nus.tx,
                        &file_data,
                        &retries,
                        &rx_channel,
                        true,
                        None,
                        None,
                    )
                    .await;
                    if let Some(start) = *t_disc_start.lock().unwrap() {
                        *t_fw_done.lock().unwrap() = Some(start.elapsed());
                    }
                };
                let central = async {
                    central_setup_gatt(&sim, 0x0040, tx_cccd_handle, Some(247)).await;
                    sim.set_acl_tx_stalled(true);
                    let cmd = encode_read_window_cmd(0, 8192, 0);
                    inject_att_write_cmd(&sim, 0x0040, rx_handle, &cmd);

                    let wait_start = Instant::now();
                    while retries.load(Ordering::Relaxed) < 1 {
                        assert!(wait_start.elapsed() < Duration::from_secs(2), "backpressure retry did not start");
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }

                    *t_disc_start.lock().unwrap() = Some(Instant::now());
                    sim.simulate_disconnect(0x0040, 0x13);
                };

                tokio::join!(fw, central);
                let exit_elapsed = t_fw_done.lock().unwrap().expect("fw task must exit on disconnect");
                assert!(
                    exit_elapsed < Duration::from_millis(400),
                    "disconnect mid-stall took too long to abort rx_fut: {exit_elapsed:?}"
                );
                drop(gatt_conn);
                sim.set_acl_tx_stalled(false);
                tokio::time::sleep(Duration::from_millis(20)).await;
            }

            // Connection 2: clean reconnect and full 16 KiB download
            {
                let advertiser = peripheral.advertise_ext(&sets, &mut handles).await.expect("adv2");
                sim.simulate_central_connect(0, 0x0041, PEER_MAC);
                let conn = advertiser.accept().await.expect("accept2");
                let gatt_conn = conn.with_attribute_server(&server).expect("gatt2");

                let fw = run_firmware_connection(
                    &gatt_conn,
                    rx_handle,
                    &server.nus.tx,
                    &file_data,
                    &retries,
                    &rx_channel,
                    true,
                    None,
                    None,
                );
                let central = async {
                    central_setup_gatt(&sim, 0x0041, tx_cccd_handle, Some(247)).await;
                    let mut downloaded = Vec::with_capacity(file_data.len());
                    let mut offset = 0u32;
                    while (offset as usize) < file_data.len() {
                        let cmd = encode_read_window_cmd(offset, WINDOW_SIZE_BYTES, 0);
                        inject_att_write_cmd(&sim, 0x0041, rx_handle, &cmd);
                        let chunk = receive_window(
                            &sim,
                            tx_handle,
                            offset,
                            Duration::from_secs(5),
                            &mut |_| {},
                        )
                        .await;
                        downloaded.extend_from_slice(&chunk);
                        offset += chunk.len() as u32;
                    }
                    assert_eq!(downloaded, file_data);
                    sim.simulate_disconnect(0x0041, 0x13);
                };

                tokio::join!(fw, central);
                drop(gatt_conn);
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        } => {}
    }

    assert_eq!(Pool8Disc::available(), 8);
}

#[tokio::test]
async fn test_sustained_link_freeze_hits_backpressure_deadline() {
    let pacing = AclTxPacing {
        controller_buffers: 4,
        conn_interval: Duration::from_millis(2),
        packets_per_interval: 4,
    };
    let (controller, sim) = create_sim_controller(SimSdcConfig {
        acl_pacing: Some(pacing),
        ..Default::default()
    });
    let mut resources: HostResources<Pool8Freeze, 1, 2, 2> = HostResources::new();
    let stack = trouble_host::new(controller, &mut resources)
        .set_random_address(Address::random(DEVICE_MAC))
        .build();
    let mut runner = stack.runner();
    let mut peripheral = stack.peripheral();
    let server = Server8Freeze::new_default(DEVICE_NAME).expect("Server init");
    let rx_handle = server.nus.rx.handle;
    let tx_cccd_handle = server.nus.tx.cccd_handle().unwrap().handle();

    let file_data = deterministic_bytes(8192, 0xF00D_BAAD);
    let summary_out = Arc::new(Mutex::new(None));
    let elapsed_out = Arc::new(Mutex::new(None));

    let (nus_adv, nus_adv_len, nus_scan, nus_scan_len) = encode_nus_adv_and_scan_data();
    let (findmy_payload, findmy_addr, _) = derive_advertisement(&TEST_PRIV_KEY, &TEST_SK0, 4, 65);
    let sets = build_dual_sets(
        &nus_adv[..nus_adv_len],
        &nus_scan[..nus_scan_len],
        &findmy_payload,
        findmy_addr,
    );
    let mut handles = AdvertisementSet::handles(&sets);

    tokio::select! {
        r = runner.run() => panic!("runner exited unexpectedly: {r:?}"),
        _ = async {
            let advertiser = peripheral.advertise_ext(&sets, &mut handles).await.expect("adv");
            sim.simulate_central_connect(0, 0x0040, PEER_MAC);
            let conn = advertiser.accept().await.expect("accept");
            let gatt_conn = conn.with_attribute_server(&server).expect("gatt");
            let rx_channel: Channel<CriticalSectionRawMutex, heapless::Vec<u8, MAX_GATT_PAYLOAD>, 24> =
                Channel::new();

            let gatt_fut = async {
                loop {
                    match gatt_conn.next().await {
                        GattConnectionEvent::Disconnected { .. } => break,
                        GattConnectionEvent::Gatt { event } => match event {
                            GattEvent::Write(write_ev) => {
                                let handle = write_ev.handle();
                                let mut payload = heapless::Vec::<u8, MAX_GATT_PAYLOAD>::new();
                                write_ev.with_data(|_, data| {
                                    let _ = payload.extend_from_slice(data);
                                });
                                if let Ok(reply) = write_ev.accept() {
                                    reply.send().await;
                                }
                                if handle == rx_handle && !payload.is_empty() {
                                    rx_channel.send(payload).await;
                                }
                            }
                            other => {
                                if let Ok(reply) = other.accept() {
                                    reply.send().await;
                                }
                            }
                        },
                        _ => {}
                    }
                }
            };

            let summary_ref = Arc::clone(&summary_out);
            let elapsed_ref = Arc::clone(&elapsed_out);
            let rx_fut = async {
                let mut page_buf = [0u8; 4096];
                let pkt = rx_channel.receive().await;
                assert_eq!(pkt[0], CMD_READ_WINDOW);
                let req = parse_read_window_request(&pkt[3..]).unwrap();
                let t0 = Instant::now();
                let nus = &server.nus;
                let gatt_conn_ref = &gatt_conn;
                let file_ref = &file_data;
                let read_file = |offset: u32, dst: &mut [u8]| {
                    let off = offset as usize;
                    let n = if off >= file_ref.len() {
                        0
                    } else {
                        let take = (file_ref.len() - off).min(dst.len());
                        dst[..take].copy_from_slice(&file_ref[off..off + take]);
                        take
                    };
                    async move { Ok::<usize, ()>(n) }
                };
                let send_frame = |frame: &[u8]| {
                    let mut chunk: heapless::Vec<u8, MAX_GATT_PAYLOAD> = heapless::Vec::new();
                    let ok = frame.len() <= MAX_GATT_PAYLOAD && chunk.extend_from_slice(frame).is_ok();
                    async move {
                        if !ok {
                            return Err(());
                        }
                        notify_with_backpressure_timeout(
                            embassy_time::Duration::from_millis(120),
                            embassy_time::Duration::from_millis(2),
                            || nus.tx.notify(gatt_conn_ref, &chunk, false),
                        )
                        .await
                        .map(|_| ())
                        .map_err(|_| ())
                    }
                };
                let summary = stream_read_window(req, 244, &mut page_buf[..], read_file, send_frame).await;
                *elapsed_ref.lock().unwrap() = Some(t0.elapsed());
                *summary_ref.lock().unwrap() = Some(summary);
                core::future::pending::<()>().await;
            };

            let fw = embassy_futures::select::select(gatt_fut, rx_fut);
            let central = async {
                central_setup_gatt(&sim, 0x0040, tx_cccd_handle, Some(247)).await;
                sim.set_acl_tx_stalled(true);
                let cmd = encode_read_window_cmd(0, 8192, 0);
                inject_att_write_cmd(&sim, 0x0040, rx_handle, &cmd);

                let wait_start = Instant::now();
                while summary_out.lock().unwrap().is_none() {
                    assert!(wait_start.elapsed() < Duration::from_secs(2), "deadline did not fire in time");
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                sim.simulate_disconnect(0x0040, 0x13);
            };

            tokio::join!(fw, central);
            drop(gatt_conn);
            sim.set_acl_tx_stalled(false);
            tokio::time::sleep(Duration::from_millis(20)).await;
        } => {}
    }

    let summary = summary_out.lock().unwrap().expect("summary must be present");
    let elapsed = elapsed_out.lock().unwrap().expect("elapsed must be present");
    assert!(summary.aborted, "expected sustained freeze to abort at deadline");
    assert!(
        elapsed >= Duration::from_millis(100) && elapsed < Duration::from_millis(800),
        "expected deadline around 120 ms, got {elapsed:?}"
    );
    assert_eq!(Pool8Freeze::available(), 8);
}
