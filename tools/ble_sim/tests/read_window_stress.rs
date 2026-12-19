//! Full `trouble-host` + `SimSdc` end-to-end stress tests for BLE Mux v2:
//! - 1 MiB sliding-credit `CH_BULK_DOWN` download under OOM backpressure
//! - Concurrent `CH_RPC` (`OP_HELLO`, `OP_GET_SYS_INFO`) preempting `CH_BULK_DOWN` mid-transfer
//! - `CH_TELEM` (`TELEM_SYS_INFO` + `TELEM_NMEA`) pausing NMEA during bulk and resuming cleanly
//! - Mid-download `DOWN_ABORT` + immediate follow-up `DOWN_OPEN` with new `xfer_id`
//! - Hard disconnect mid-transfer with zero packet-pool leak

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ble_sim::ble_mux::{
    decode_frame, effective_max_gatt_payload, encode_down_data_frame, encode_err_frame,
    encode_frame, parse_down_credit, parse_down_open, BulkDownState, FrameHeader, CAP_NMEA_TAP,
    CH_BULK_DOWN, CH_RPC, CH_TELEM, DOWN_ABORT, DOWN_CREDIT, DOWN_DATA, DOWN_FRAME_OVERHEAD,
    DOWN_MAX_CHUNK_DATA, DOWN_OPEN, ERR_NOT_FOUND, FLAG_FIN, FLAG_RESP, MAX_GATT_PAYLOAD,
    OP_GET_SYS_INFO, OP_HELLO, PROTO_VERSION, TELEM_NMEA, TELEM_SYS_INFO,
};
use ble_sim::ble_tx::notify_with_backpressure_timeout;
use ble_sim::dual_adv::{build_dual_sets, encode_nus_adv_and_scan_data, DEVICE_NAME};
use ble_sim::findmy_crypto::derive_advertisement;
use ble_sim::sim_sdc::{create_sim_controller, AclTxPacing, SimSdcConfig, SimSdcHandle};
use embassy_futures::select::{select, select3, Either3};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::blocking_mutex::Mutex as BlockingMutex;
use embassy_sync::channel::Channel;
use embassy_sync::signal::Signal;
use trouble_host::prelude::*;

const TEST_PRIV_KEY: [u8; 28] = [0x11u8; 28];
const TEST_SK0: [u8; 32] = [0x22u8; 32];
const DEVICE_MAC: [u8; 6] = [0x12, 0x34, 0x56, 0x78, 0x9A, 0xCE];
const PEER_MAC: [u8; 6] = [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xC1];

macro_rules! define_test_pool {
    ($pool_name:ident, $pkt_name:ident, $state_type:ident, $state_static:ident, $oom_static:ident, $mod_name:ident, $server_name:ident, $cap:expr) => {
        struct $state_type {
            free: [bool; $cap],
        }
        static $state_static: Mutex<$state_type> = Mutex::new($state_type { free: [true; $cap] });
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
                $state_static
                    .lock()
                    .expect("pool lock")
                    .free
                    .iter()
                    .filter(|&&f| f)
                    .count()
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

        mod $mod_name {
            // Test-only pool: each test exercises a different subset of the
            // generated GATT server helpers, so unused ones are expected.
            #![allow(dead_code)]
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

define_test_pool!(
    Pool16Mux,
    Pkt16Mux,
    Pool16MuxState,
    POOL16_MUX_STATE,
    POOL16_MUX_OOM,
    mod_server_16_mux,
    Server16Mux,
    16
);
define_test_pool!(
    Pool8Abort,
    Pkt8Abort,
    Pool8AbortState,
    POOL8_ABORT_STATE,
    POOL8_ABORT_OOM,
    mod_server_8_abort,
    Server8Abort,
    8
);
define_test_pool!(
    Pool8Disc,
    Pkt8Disc,
    Pool8DiscState,
    POOL8_DISC_STATE,
    POOL8_DISC_OOM,
    mod_server_8_disc,
    Server8Disc,
    8
);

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

fn inject_att_write_cmd(sim: &SimSdcHandle, conn_handle: u16, attr_handle: u16, data: &[u8]) {
    let mut pdu = Vec::with_capacity(3 + data.len());
    pdu.push(0x52);
    pdu.extend_from_slice(&attr_handle.to_le_bytes());
    pdu.extend_from_slice(data);
    sim.inject_att_pdu(conn_handle, &pdu);
}

fn inject_att_write_req(sim: &SimSdcHandle, conn_handle: u16, attr_handle: u16, data: &[u8]) {
    let mut pdu = Vec::with_capacity(3 + data.len());
    pdu.push(0x12);
    pdu.extend_from_slice(&attr_handle.to_le_bytes());
    pdu.extend_from_slice(data);
    sim.inject_att_pdu(conn_handle, &pdu);
}

async fn central_setup_gatt(
    sim: &SimSdcHandle,
    conn_handle: u16,
    tx_cccd_handle: u16,
    exchange_mtu: u16,
) {
    let mtu_bytes = exchange_mtu.to_le_bytes();
    sim.inject_att_pdu(conn_handle, &[0x02, mtu_bytes[0], mtu_bytes[1]]);
    let (_, mtu_rsp) = sim
        .wait_tx_att_pdu(Duration::from_secs(2))
        .await
        .expect("Exchange MTU Response");
    assert_eq!(mtu_rsp[0], 0x03);

    inject_att_write_req(sim, conn_handle, tx_cccd_handle, &[0x01, 0x00]);
    let (_, cccd_rsp) = sim
        .wait_tx_att_pdu(Duration::from_secs(2))
        .await
        .expect("CCCD Write Response");
    assert_eq!(cccd_rsp, vec![0x13]);
}

fn decode_notify_mux(pdu: &[u8], expected_tx_handle: u16) -> (FrameHeader, Vec<u8>) {
    assert_eq!(pdu.first(), Some(&0x1B), "expected ATT Notification");
    let handle = u16::from_le_bytes([pdu[1], pdu[2]]);
    assert_eq!(handle, expected_tx_handle);
    let (hdr, payload) = decode_frame(&pdu[3..]).expect("valid mux frame");
    (hdr, payload.to_vec())
}

async fn wait_nus_adv_enabled(sim: &SimSdcHandle) {
    for _ in 0..200 {
        let sets = sim.snapshot_adv_sets();
        if sets.get(&0).map(|s| s.enabled).unwrap_or(false) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("NUS advertising set 0 did not become enabled");
}

async fn push_ch<const N: usize>(
    ch: &Channel<CriticalSectionRawMutex, heapless::Vec<u8, MAX_GATT_PAYLOAD>, N>,
    slice: &[u8],
) {
    let mut v: heapless::Vec<u8, MAX_GATT_PAYLOAD> = heapless::Vec::new();
    let _ = v.extend_from_slice(slice);
    ch.send(v).await;
}

async fn send_notify<P: PacketPool>(
    gatt_conn: &GattConnection<'_, '_, P>,
    tx_char: &Characteristic<heapless::Vec<u8, MAX_GATT_PAYLOAD>>,
    chunk: &heapless::Vec<u8, MAX_GATT_PAYLOAD>,
    retry_counter: &AtomicU32,
) {
    let res = notify_with_backpressure_timeout(
        embassy_time::Duration::from_millis(2000),
        embassy_time::Duration::from_millis(1),
        async || tx_char.notify(gatt_conn, chunk, false).await,
    )
    .await;
    if let Ok(retries) = res {
        retry_counter.fetch_add(retries, Ordering::Relaxed);
    }
}

/// Mirrors `firmware/src/ble.rs`'s single-TX priority arbitrator + independent `bulk_down_fut`.
async fn run_mux_server_conn<'a, P: PacketPool>(
    gatt_conn: &'a GattConnection<'_, '_, P>,
    rx_handle: u16,
    tx_char: &'a Characteristic<heapless::Vec<u8, MAX_GATT_PAYLOAD>>,
    file_data: &'a [u8],
    retry_counter: &'a AtomicU32,
) {
    let rx_ch: Channel<CriticalSectionRawMutex, heapless::Vec<u8, MAX_GATT_PAYLOAD>, 40> =
        Channel::new();
    let tx_ctrl: Channel<CriticalSectionRawMutex, heapless::Vec<u8, MAX_GATT_PAYLOAD>, 8> =
        Channel::new();
    let tx_bulk: Channel<CriticalSectionRawMutex, heapless::Vec<u8, MAX_GATT_PAYLOAD>, 4> =
        Channel::new();
    let down_state: BlockingMutex<CriticalSectionRawMutex, RefCell<BulkDownState>> =
        BlockingMutex::new(RefCell::new(BulkDownState::idle()));
    let down_wake: Signal<CriticalSectionRawMutex, ()> = Signal::new();
    let bulk_active = AtomicBool::new(false);
    let nmea_tick: Signal<CriticalSectionRawMutex, ()> = Signal::new();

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
                            let _ = rx_ch.try_send(payload);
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
        let mut out = [0u8; MAX_GATT_PAYLOAD];
        loop {
            let raw = rx_ch.receive().await;
            let Some((hdr, payload)) = decode_frame(&raw) else {
                continue;
            };
            match hdr.ch {
                CH_RPC => match hdr.op {
                    OP_HELLO => {
                        let att_mtu = gatt_conn.raw().att_mtu();
                        let max_p = effective_max_gatt_payload(att_mtu) as u16;
                        let mut rsp = [0u8; 9];
                        rsp[0] = PROTO_VERSION;
                        rsp[1..3].copy_from_slice(&att_mtu.to_le_bytes());
                        rsp[3..5].copy_from_slice(&max_p.to_le_bytes());
                        rsp[5..9].copy_from_slice(&CAP_NMEA_TAP.to_le_bytes());
                        if let Some(n) = encode_frame(
                            FrameHeader::new(CH_RPC, FLAG_RESP, OP_HELLO, hdr.seq),
                            &rsp,
                            &mut out,
                        ) {
                            push_ch(&tx_ctrl, &out[..n]).await;
                        }
                    }
                    OP_GET_SYS_INFO => {
                        let mut snap = [0u8; 63];
                        snap[0] = 2;
                        snap[50] = 3; // GPS fixed
                        snap[53] = 88; // battery 88%
                        if let Some(n) = encode_frame(
                            FrameHeader::new(CH_RPC, FLAG_RESP, OP_GET_SYS_INFO, hdr.seq),
                            &snap,
                            &mut out,
                        ) {
                            push_ch(&tx_ctrl, &out[..n]).await;
                        }
                    }
                    _ => {}
                },
                CH_BULK_DOWN => match hdr.op {
                    DOWN_OPEN => {
                        let req = parse_down_open(payload).expect("valid DOWN_OPEN");
                        if req.path == b"/missing" {
                            let n = encode_err_frame(
                                CH_BULK_DOWN,
                                FLAG_RESP,
                                DOWN_OPEN,
                                hdr.seq,
                                ERR_NOT_FOUND,
                                &mut out,
                            )
                            .unwrap();
                            push_ch(&tx_ctrl, &out[..n]).await;
                            continue;
                        }
                        let mut rsp = [0u8; 5];
                        rsp[0..4].copy_from_slice(&(file_data.len() as u32).to_le_bytes());
                        let n = encode_frame(
                            FrameHeader::new(CH_BULK_DOWN, FLAG_RESP, DOWN_OPEN, hdr.seq),
                            &rsp,
                            &mut out,
                        )
                        .unwrap();
                        push_ch(&tx_ctrl, &out[..n]).await;

                        down_state.lock(|c| {
                            c.borrow_mut().start(
                                hdr.seq,
                                req.start_offset,
                                file_data.len() as u32,
                                req.initial_credit,
                            );
                        });
                        bulk_active.store(true, Ordering::Release);
                        down_wake.signal(());
                    }
                    DOWN_CREDIT => {
                        if let Some(add) = parse_down_credit(payload) {
                            if down_state.lock(|c| c.borrow_mut().add_credit(hdr.seq, add)) {
                                down_wake.signal(());
                            }
                        }
                    }
                    DOWN_ABORT => {
                        let active = down_state.lock(|c| c.borrow_mut().request_abort(hdr.seq));
                        if active {
                            down_wake.signal(());
                        } else {
                            let n = encode_frame(
                                FrameHeader::new(CH_BULK_DOWN, FLAG_RESP, DOWN_ABORT, hdr.seq),
                                &[],
                                &mut out,
                            )
                            .unwrap();
                            push_ch(&tx_ctrl, &out[..n]).await;
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    };

    let bulk_down_fut = async {
        let mut frame = [0u8; MAX_GATT_PAYLOAD];
        loop {
            down_wake.wait().await;
            loop {
                let st = down_state.lock(|c| *c.borrow());
                if !st.active {
                    bulk_active.store(false, Ordering::Release);
                    nmea_tick.signal(());
                    break;
                }
                if st.aborted {
                    tx_bulk.clear();
                    down_state.lock(|c| c.borrow_mut().clear());
                    bulk_active.store(false, Ordering::Release);
                    let n = encode_frame(
                        FrameHeader::new(CH_BULK_DOWN, FLAG_RESP, DOWN_ABORT, st.xfer_id),
                        &[],
                        &mut frame,
                    )
                    .unwrap();
                    push_ch(&tx_ctrl, &frame[..n]).await;
                    nmea_tick.signal(());
                    break;
                }
                if st.offset >= st.total_size {
                    let n =
                        encode_down_data_frame(st.xfer_id, FLAG_FIN, st.offset, &[], &mut frame)
                            .unwrap();
                    let mut v: heapless::Vec<u8, MAX_GATT_PAYLOAD> = heapless::Vec::new();
                    let _ = v.extend_from_slice(&frame[..n]);
                    tx_bulk.send(v).await;
                    down_state.lock(|c| c.borrow_mut().clear());
                    bulk_active.store(false, Ordering::Release);
                    nmea_tick.signal(());
                    break;
                }
                if st.credit == 0 {
                    break;
                }

                let max_p = effective_max_gatt_payload(gatt_conn.raw().att_mtu());
                let chunk_cap = max_p
                    .saturating_sub(DOWN_FRAME_OVERHEAD)
                    .min(DOWN_MAX_CHUNK_DATA);
                let rem = (st.total_size - st.offset) as usize;
                let take = rem.min(st.credit as usize).min(chunk_cap);
                let is_fin = st.offset + take as u32 >= st.total_size;
                let flags = if is_fin { FLAG_FIN } else { 0 };
                let slice = &file_data[st.offset as usize..st.offset as usize + take];
                let n = encode_down_data_frame(st.xfer_id, flags, st.offset, slice, &mut frame)
                    .unwrap();
                let mut v: heapless::Vec<u8, MAX_GATT_PAYLOAD> = heapless::Vec::new();
                let _ = v.extend_from_slice(&frame[..n]);
                tx_bulk.send(v).await;

                down_state.lock(|c| {
                    let mut s = c.borrow_mut();
                    s.offset += take as u32;
                    s.credit = s.credit.saturating_sub(take as u32);
                });
                if is_fin {
                    down_state.lock(|c| c.borrow_mut().clear());
                    bulk_active.store(false, Ordering::Release);
                    nmea_tick.signal(());
                    break;
                }
            }
        }
    };

    // Single TX arbitrator with P1(CTRL) > P2(BULK) > P3(NMEA when idle).
    let tx_fut = async {
        let mut sent_post_nmea = false;

        loop {
            while let Ok(frame) = tx_ctrl.try_receive() {
                send_notify(gatt_conn, tx_char, &frame, retry_counter).await;
            }
            if let Ok(frame) = tx_bulk.try_receive() {
                send_notify(gatt_conn, tx_char, &frame, retry_counter).await;
                continue;
            }
            if !bulk_active.load(Ordering::Acquire) && sent_post_nmea {
                sent_post_nmea = false;
                let mut raw = [0u8; MAX_GATT_PAYLOAD];
                let n = encode_frame(
                    FrameHeader::new(CH_TELEM, 0, TELEM_NMEA, 0),
                    b"$GPGSV,1,1,01,02,60,120,44*00\r\n",
                    &mut raw,
                )
                .unwrap();
                let mut v: heapless::Vec<u8, MAX_GATT_PAYLOAD> = heapless::Vec::new();
                let _ = v.extend_from_slice(&raw[..n]);
                send_notify(gatt_conn, tx_char, &v, retry_counter).await;
                continue;
            }
            match select3(tx_ctrl.receive(), tx_bulk.receive(), nmea_tick.wait()).await {
                Either3::First(f) => send_notify(gatt_conn, tx_char, &f, retry_counter).await,
                Either3::Second(f) => send_notify(gatt_conn, tx_char, &f, retry_counter).await,
                Either3::Third(()) => {
                    sent_post_nmea = true;
                }
            }
        }
    };

    let _ = select3(gatt_fut, select(rx_fut, bulk_down_fut), tx_fut).await;
}

#[test]
fn mux_v2_1mib_download_with_concurrent_rpc_and_nmea_resume() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = tokio::task::LocalSet::new();
    let file_data = Arc::new(deterministic_bytes(1024 * 1024, 0x5EED_CAFE));

    local.block_on(&rt, async {
        let (controller, sim) = create_sim_controller(SimSdcConfig {
            acl_pacing: Some(AclTxPacing {
                controller_buffers: 8,
                conn_interval: Duration::from_micros(200),
                packets_per_interval: 8,
            }),
            ..Default::default()
        });
        let mut resources: HostResources<Pool16Mux, 1, 2, 2> = HostResources::new();
        let stack = trouble_host::new(controller, &mut resources)
            .set_random_address(Address::random(DEVICE_MAC))
            .build();
        let mut peripheral = stack.peripheral();
        let mut runner = stack.runner();
        let server = Server16Mux::new_default(DEVICE_NAME).expect("GATT server");
        let rx_handle = server.nus.rx.handle;
        let tx_handle = server.nus.tx.handle;
        let tx_cccd = server.nus.tx.cccd_handle.expect("cccd");
        let retry_counter = AtomicU32::new(0);

        let fw_fut = async {
            let (adv_buf, adv_len, scan_buf, scan_len) = encode_nus_adv_and_scan_data();
            let (fm_payload, fm_addr, _) = derive_advertisement(&TEST_PRIV_KEY, &TEST_SK0, 0, 0);
            let sets = build_dual_sets(
                &adv_buf[..adv_len],
                &scan_buf[..scan_len],
                &fm_payload,
                fm_addr,
            );
            let mut handles = AdvertisementSet::handles(&sets);
            let adv = peripheral.advertise_ext(&sets, &mut handles).await.unwrap();
            let conn = adv.accept().await.unwrap();
            let gatt_conn = conn.with_attribute_server(&server).unwrap();
            run_mux_server_conn(
                &gatt_conn,
                rx_handle,
                &server.nus.tx,
                &file_data,
                &retry_counter,
            )
            .await;
        };

        let central_fut = async {
            wait_nus_adv_enabled(&sim).await;
            sim.simulate_central_connect(0, 1, PEER_MAC);
            central_setup_gatt(&sim, 1, tx_cccd, 247).await;

            // 1. HELLO reports real ATT_MTU=247.
            let mut buf = [0u8; MAX_GATT_PAYLOAD];
            let n = encode_frame(
                FrameHeader::new(CH_RPC, 0, OP_HELLO, 1),
                &[PROTO_VERSION],
                &mut buf,
            )
            .unwrap();
            inject_att_write_cmd(&sim, 1, rx_handle, &buf[..n]);
            let (_, pdu) = sim.wait_tx_att_pdu(Duration::from_secs(2)).await.unwrap();
            let (hdr, body) = decode_notify_mux(&pdu, tx_handle);
            assert_eq!(hdr, FrameHeader::new(CH_RPC, FLAG_RESP, OP_HELLO, 1));
            assert_eq!(u16::from_le_bytes([body[1], body[2]]), 247);

            // 2. Start 1 MiB sliding-credit download with 16 KiB initial credit.
            let mut open_p = Vec::new();
            open_p.push(0);
            open_p.extend_from_slice(&0u32.to_le_bytes());
            open_p.extend_from_slice(&16384u32.to_le_bytes());
            open_p.extend_from_slice(b"/1mib.gpz");
            let n = encode_frame(
                FrameHeader::new(CH_BULK_DOWN, 0, DOWN_OPEN, 7),
                &open_p,
                &mut buf,
            )
            .unwrap();
            inject_att_write_cmd(&sim, 1, rx_handle, &buf[..n]);

            let (_, open_pdu) = sim.wait_tx_att_pdu(Duration::from_secs(2)).await.unwrap();
            let (oh, ob) = decode_notify_mux(&open_pdu, tx_handle);
            assert_eq!(oh, FrameHeader::new(CH_BULK_DOWN, FLAG_RESP, DOWN_OPEN, 7));
            assert_eq!(
                u32::from_le_bytes(ob[0..4].try_into().unwrap()) as usize,
                file_data.len()
            );

            // Stream all 1 MiB while firing 5 concurrent OP_GET_SYS_INFO RPCs mid-download!
            let mut received = Vec::with_capacity(file_data.len());
            let mut since_credit = 0u32;
            let mut rpcs_sent = 0u8;
            let mut rpcs_seen = 0u8;
            let mut nmea_seen_during_bulk = 0usize;

            loop {
                let (_, pdu) = sim.wait_tx_att_pdu(Duration::from_secs(5)).await.unwrap();
                let (fh, fp) = decode_notify_mux(&pdu, tx_handle);
                match fh.ch {
                    CH_RPC => {
                        assert_eq!(fh.op, OP_GET_SYS_INFO);
                        assert_eq!(fp.len(), 63);
                        rpcs_seen += 1;
                    }
                    CH_TELEM => {
                        if fh.op == TELEM_NMEA {
                            nmea_seen_during_bulk += 1;
                        } else if fh.op == TELEM_SYS_INFO {
                            assert_eq!(fp.len(), 63);
                        }
                    }
                    CH_BULK_DOWN => {
                        assert_eq!(fh.op, DOWN_DATA);
                        assert_eq!(fh.seq, 7);
                        let off = u32::from_le_bytes(fp[0..4].try_into().unwrap()) as usize;
                        assert_eq!(off, received.len());
                        let data = &fp[4..];
                        received.extend_from_slice(data);
                        since_credit += data.len() as u32;

                        if since_credit >= 8192 {
                            let cn = encode_frame(
                                FrameHeader::new(CH_BULK_DOWN, 0, DOWN_CREDIT, 7),
                                &since_credit.to_le_bytes(),
                                &mut buf,
                            )
                            .unwrap();
                            inject_att_write_cmd(&sim, 1, rx_handle, &buf[..cn]);
                            since_credit = 0;

                            if rpcs_sent < 5
                                && received.len() >= ((rpcs_sent as usize) + 1) * 180_000
                            {
                                rpcs_sent += 1;
                                let rn = encode_frame(
                                    FrameHeader::new(CH_RPC, 0, OP_GET_SYS_INFO, 10 + rpcs_sent),
                                    &[],
                                    &mut buf,
                                )
                                .unwrap();
                                inject_att_write_cmd(&sim, 1, rx_handle, &buf[..rn]);
                            }
                        }

                        if fh.has_flag(FLAG_FIN) {
                            break;
                        }
                    }
                    other => panic!("unexpected channel {other}"),
                }
            }

            assert_eq!(received.len(), file_data.len());
            assert_eq!(received, *file_data);
            assert_eq!(rpcs_sent, 5);
            assert_eq!(
                rpcs_seen, 5,
                "all 5 interleaved RPCs must complete during bulk download"
            );
            assert_eq!(
                nmea_seen_during_bulk, 0,
                "NMEA must pause during bulk download"
            );

            let (_, nmea_pdu) = sim.wait_tx_att_pdu(Duration::from_secs(2)).await.unwrap();
            let (nh, np) = decode_notify_mux(&nmea_pdu, tx_handle);
            assert_eq!(nh.ch, CH_TELEM);
            assert_eq!(nh.op, TELEM_NMEA);
            assert!(std::str::from_utf8(&np).unwrap().starts_with("$GPGSV,"));

            sim.simulate_disconnect(1, 0x13);
        };

        let run_fut = async {
            let _ = runner.run().await;
        };
        let app_fut = async {
            tokio::join!(fw_fut, central_fut);
        };
        tokio::select! {
            _ = run_fut => panic!("runner exited early"),
            _ = app_fut => {}
        }
    });
    assert_eq!(Pool16Mux::available(), 16, "zero leaked packets");
}

#[test]
fn mux_v2_mid_download_abort_and_clean_restart() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = tokio::task::LocalSet::new();
    let file_data = Arc::new(deterministic_bytes(64 * 1024, 0xABCD_1234));

    local.block_on(&rt, async {
        let (controller, sim) = create_sim_controller(SimSdcConfig::default());
        let mut resources: HostResources<Pool8Abort, 1, 2, 2> = HostResources::new();
        let stack = trouble_host::new(controller, &mut resources)
            .set_random_address(Address::random(DEVICE_MAC))
            .build();
        let mut peripheral = stack.peripheral();
        let mut runner = stack.runner();
        let server = Server8Abort::new_default(DEVICE_NAME).expect("GATT server");
        let rx_handle = server.nus.rx.handle;
        let tx_handle = server.nus.tx.handle;
        let tx_cccd = server.nus.tx.cccd_handle.expect("cccd");
        let retries = AtomicU32::new(0);

        let fw_fut = async {
            let (adv_buf, adv_len, scan_buf, scan_len) = encode_nus_adv_and_scan_data();
            let (fm_payload, fm_addr, _) = derive_advertisement(&TEST_PRIV_KEY, &TEST_SK0, 0, 0);
            let sets = build_dual_sets(
                &adv_buf[..adv_len],
                &scan_buf[..scan_len],
                &fm_payload,
                fm_addr,
            );
            let mut handles = AdvertisementSet::handles(&sets);
            let adv = peripheral.advertise_ext(&sets, &mut handles).await.unwrap();
            let conn = adv.accept().await.unwrap();
            let gatt_conn = conn.with_attribute_server(&server).unwrap();
            run_mux_server_conn(&gatt_conn, rx_handle, &server.nus.tx, &file_data, &retries).await;
        };

        let central_fut = async {
            wait_nus_adv_enabled(&sim).await;
            sim.simulate_central_connect(0, 1, PEER_MAC);
            central_setup_gatt(&sim, 1, tx_cccd, 247).await;

            let mut buf = [0u8; MAX_GATT_PAYLOAD];
            let mut open_p = Vec::new();
            open_p.push(0);
            open_p.extend_from_slice(&0u32.to_le_bytes());
            open_p.extend_from_slice(&16384u32.to_le_bytes());
            open_p.extend_from_slice(b"/track.gpz");
            let n = encode_frame(
                FrameHeader::new(CH_BULK_DOWN, 0, DOWN_OPEN, 1),
                &open_p,
                &mut buf,
            )
            .unwrap();
            inject_att_write_cmd(&sim, 1, rx_handle, &buf[..n]);

            let mut data_pkts = 0;
            while data_pkts < 3 {
                let (_, pdu) = sim.wait_tx_att_pdu(Duration::from_secs(2)).await.unwrap();
                let (h, _) = decode_notify_mux(&pdu, tx_handle);
                if h.ch == CH_BULK_DOWN && h.op == DOWN_DATA {
                    data_pkts += 1;
                }
            }

            let an = encode_frame(
                FrameHeader::new(CH_BULK_DOWN, 0, DOWN_ABORT, 1),
                &[],
                &mut buf,
            )
            .unwrap();
            inject_att_write_cmd(&sim, 1, rx_handle, &buf[..an]);

            loop {
                let (_, pdu) = sim.wait_tx_att_pdu(Duration::from_secs(2)).await.unwrap();
                let (h, _) = decode_notify_mux(&pdu, tx_handle);
                if h == FrameHeader::new(CH_BULK_DOWN, FLAG_RESP, DOWN_ABORT, 1) {
                    break;
                }
            }

            let mut open2 = Vec::new();
            open2.push(0);
            open2.extend_from_slice(&60_000u32.to_le_bytes());
            open2.extend_from_slice(&16384u32.to_le_bytes());
            open2.extend_from_slice(b"/track.gpz");
            let n2 = encode_frame(
                FrameHeader::new(CH_BULK_DOWN, 0, DOWN_OPEN, 2),
                &open2,
                &mut buf,
            )
            .unwrap();
            inject_att_write_cmd(&sim, 1, rx_handle, &buf[..n2]);

            let mut tail = Vec::new();
            loop {
                let (_, pdu) = sim.wait_tx_att_pdu(Duration::from_secs(2)).await.unwrap();
                let (h, p) = decode_notify_mux(&pdu, tx_handle);
                if h.ch == CH_BULK_DOWN && h.op == DOWN_DATA && h.seq == 2 {
                    tail.extend_from_slice(&p[4..]);
                    if h.has_flag(FLAG_FIN) {
                        break;
                    }
                }
            }
            assert_eq!(tail, file_data[60_000..]);
            sim.simulate_disconnect(1, 0x13);
        };

        let run_fut = async {
            let _ = runner.run().await;
        };
        let app_fut = async {
            tokio::join!(fw_fut, central_fut);
        };
        tokio::select! {
            _ = run_fut => panic!("runner exited early"),
            _ = app_fut => {}
        }
    });
    assert_eq!(Pool8Abort::available(), 8, "zero leaked packets");
}

#[test]
fn mux_v2_hard_disconnect_mid_burst_leaks_zero_packets() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = tokio::task::LocalSet::new();
    let file_data = Arc::new(deterministic_bytes(128 * 1024, 0xDEAD_BEEF));

    local.block_on(&rt, async {
        let (controller, sim) = create_sim_controller(SimSdcConfig {
            acl_pacing: Some(AclTxPacing {
                controller_buffers: 4,
                conn_interval: Duration::from_millis(1),
                packets_per_interval: 4,
            }),
            ..Default::default()
        });
        let mut resources: HostResources<Pool8Disc, 1, 2, 2> = HostResources::new();
        let stack = trouble_host::new(controller, &mut resources)
            .set_random_address(Address::random(DEVICE_MAC))
            .build();
        let mut peripheral = stack.peripheral();
        let mut runner = stack.runner();
        let server = Server8Disc::new_default(DEVICE_NAME).expect("GATT server");
        let rx_handle = server.nus.rx.handle;
        let tx_cccd = server.nus.tx.cccd_handle.expect("cccd");
        let retries = AtomicU32::new(0);

        let fw_fut = async {
            let (adv_buf, adv_len, scan_buf, scan_len) = encode_nus_adv_and_scan_data();
            let (fm_payload, fm_addr, _) = derive_advertisement(&TEST_PRIV_KEY, &TEST_SK0, 0, 0);
            let sets = build_dual_sets(
                &adv_buf[..adv_len],
                &scan_buf[..scan_len],
                &fm_payload,
                fm_addr,
            );
            let mut handles = AdvertisementSet::handles(&sets);
            let adv = peripheral.advertise_ext(&sets, &mut handles).await.unwrap();
            let conn = adv.accept().await.unwrap();
            let gatt_conn = conn.with_attribute_server(&server).unwrap();
            run_mux_server_conn(&gatt_conn, rx_handle, &server.nus.tx, &file_data, &retries).await;
        };

        let central_fut = async {
            wait_nus_adv_enabled(&sim).await;
            sim.simulate_central_connect(0, 1, PEER_MAC);
            central_setup_gatt(&sim, 1, tx_cccd, 247).await;

            let mut buf = [0u8; MAX_GATT_PAYLOAD];
            let mut open_p = Vec::new();
            open_p.push(0);
            open_p.extend_from_slice(&0u32.to_le_bytes());
            open_p.extend_from_slice(&32768u32.to_le_bytes());
            open_p.extend_from_slice(b"/big.gpz");
            let n = encode_frame(
                FrameHeader::new(CH_BULK_DOWN, 0, DOWN_OPEN, 1),
                &open_p,
                &mut buf,
            )
            .unwrap();
            inject_att_write_cmd(&sim, 1, rx_handle, &buf[..n]);

            let _ = sim.wait_tx_att_pdu(Duration::from_secs(2)).await;
            let _ = sim.wait_tx_att_pdu(Duration::from_secs(2)).await;
            sim.simulate_disconnect(1, 0x08); // Connection Timeout
        };

        let run_fut = async {
            let _ = runner.run().await;
        };
        let app_fut = async {
            tokio::join!(fw_fut, central_fut);
        };
        tokio::select! {
            _ = run_fut => panic!("runner exited early"),
            _ = app_fut => {}
        }
    });
    assert_eq!(
        Pool8Disc::available(),
        8,
        "zero leaked packets after hard disconnect"
    );
}
