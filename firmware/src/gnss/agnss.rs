pub const AGNSS_INFO_VERSION: u8 = 2;
pub const AGNSS_INFO_SERIALIZED_LEN: usize = 24;

#[allow(dead_code)]
pub const AGNSS_PROTOCOL_CASIC: u8 = 0;
#[allow(dead_code)]
pub const AGNSS_PROTOCOL_LC76G_EPO: u8 = 1;

pub const AGNSS_STATE_IDLE: u8 = 0;
#[allow(dead_code)]
pub const AGNSS_STATE_UPLOADING: u8 = 1;
#[allow(dead_code)]
pub const AGNSS_STATE_INJECTING: u8 = 2;
#[allow(dead_code)]
pub const AGNSS_STATE_VERIFIED_OK: u8 = 3;
#[allow(dead_code)]
pub const AGNSS_STATE_FAILED: u8 = 4;

pub const AGNSS_ERR_NONE: u8 = 0;
#[allow(dead_code)]
pub const AGNSS_ERR_STORAGE: u8 = 1;
#[allow(dead_code)]
pub const AGNSS_ERR_INVALID_FORMAT: u8 = 2;
#[allow(dead_code)]
pub const AGNSS_ERR_LOW_BATTERY: u8 = 3;
#[allow(dead_code)]
pub const AGNSS_ERR_UART_TIMEOUT: u8 = 4;
#[allow(dead_code)]
pub const AGNSS_ERR_VERIFY_MISMATCH: u8 = 5;
#[allow(dead_code)]
pub const AGNSS_ERR_BUSY: u8 = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AgnssInfoSnapshot {
    pub version: u8,
    pub protocol: u8,
    pub state: u8,
    pub last_error: u8,
    pub total_records: u16,
    pub sent_records: u16,
    pub verified_sets: [u16; 4],
    pub start_utc: u32,
    pub expires_utc: u32,
}

impl AgnssInfoSnapshot {
    pub const fn new(protocol: u8) -> Self {
        Self {
            version: AGNSS_INFO_VERSION,
            protocol,
            state: AGNSS_STATE_IDLE,
            last_error: AGNSS_ERR_NONE,
            total_records: 0,
            sent_records: 0,
            verified_sets: [0; 4],
            start_utc: 0,
            expires_utc: 0,
        }
    }

    pub fn serialize(&self, out: &mut [u8; AGNSS_INFO_SERIALIZED_LEN]) -> usize {
        out[0] = self.version;
        out[1] = self.protocol;
        out[2] = self.state;
        out[3] = self.last_error;
        out[4..6].copy_from_slice(&self.total_records.to_le_bytes());
        out[6..8].copy_from_slice(&self.sent_records.to_le_bytes());
        out[8..10].copy_from_slice(&self.verified_sets[0].to_le_bytes());
        out[10..12].copy_from_slice(&self.verified_sets[1].to_le_bytes());
        out[12..14].copy_from_slice(&self.verified_sets[2].to_le_bytes());
        out[14..16].copy_from_slice(&self.verified_sets[3].to_le_bytes());
        out[16..20].copy_from_slice(&self.start_utc.to_le_bytes());
        out[20..24].copy_from_slice(&self.expires_utc.to_le_bytes());
        AGNSS_INFO_SERIALIZED_LEN
    }
}

#[cfg(feature = "gps-l76k")]
mod casic_agnss {
    use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
    use embassy_sync::mutex::Mutex;

    use crate::system_info::GpsState;

    pub use super::super::agnss_core::{
        AgnssCore, AgnssMessage, AgnssOutcome, AgnssQueueError, MAX_AGNSS_MESSAGE_SIZE,
        T_AGNSS_MESSAGE_SEND_TIMEOUT_MS,
    };
    use super::{
        AgnssInfoSnapshot, AGNSS_PROTOCOL_CASIC, AGNSS_STATE_IDLE, AGNSS_STATE_INJECTING,
    };

    struct AgnssState {
        core: AgnssCore,
        previous_state: GpsState,
        active: bool,
    }

    impl AgnssState {
        const fn new() -> Self {
            Self {
                core: AgnssCore::new(),
                previous_state: GpsState::S2IdleGpsOff,
                active: false,
            }
        }
    }

    static AGNSS_STATE: Mutex<CriticalSectionRawMutex, AgnssState> = Mutex::new(AgnssState::new());

    pub async fn begin_agnss_upload() -> Result<(), u8> {
        let mut agnss = AGNSS_STATE.lock().await;
        if agnss.active {
            return Err(super::AGNSS_ERR_BUSY);
        }
        agnss.core.begin_staged_queue();
        Ok(())
    }

    pub async fn push_agnss_upload_message(chunk: &[u8]) -> Result<(), AgnssQueueError> {
        let mut agnss = AGNSS_STATE.lock().await;
        if agnss.active {
            return Err(AgnssQueueError::TooManyMessages);
        }
        agnss.core.push_staged_message(chunk)
    }

    pub async fn finish_agnss_upload() {
        let mut agnss = AGNSS_STATE.lock().await;
        if agnss.active {
            return;
        }
        let has_msgs = agnss.core.commit_staged_queue();
        drop(agnss);
        if has_msgs {
            crate::gnss::notify_agnss_pending();
        }
    }

    pub async fn abort_agnss_upload() {
        let mut agnss = AGNSS_STATE.lock().await;
        if !agnss.active {
            agnss.core.clear_all();
        }
    }

    pub async fn set_agnss_message_queue(messages: &[&[u8]]) -> Result<(), AgnssQueueError> {
        let mut agnss = AGNSS_STATE.lock().await;
        agnss.core.set_queue(messages)?;
        drop(agnss);
        if !messages.is_empty() {
            crate::gnss::notify_agnss_pending();
        }
        Ok(())
    }

    pub async fn agnss_should_trigger(now_ms: u64, state: GpsState) -> bool {
        let agnss = AGNSS_STATE.lock().await;
        agnss
            .core
            .should_trigger(now_ms, state == GpsState::S5AgnssProcessing)
    }

    pub async fn agnss_start_processing(
        state: GpsState,
        now_ms: u64,
    ) -> Option<AgnssMessage> {
        let mut agnss = AGNSS_STATE.lock().await;
        let first = agnss.core.start_processing(now_ms)?;
        agnss.previous_state = state;
        agnss.active = true;
        Some(first)
    }

    pub async fn agnss_mark_message_sent(now_ms: u64) {
        let mut agnss = AGNSS_STATE.lock().await;
        agnss.core.mark_message_sent(now_ms);
    }

    pub async fn agnss_ack_next() -> AgnssOutcome {
        let mut agnss = AGNSS_STATE.lock().await;
        agnss.core.ack_next()
    }

    pub async fn agnss_timeout_advance() -> AgnssOutcome {
        let mut agnss = AGNSS_STATE.lock().await;
        agnss.core.timeout_advance()
    }

    pub async fn agnss_total_timeout(now_ms: u64) -> bool {
        let agnss = AGNSS_STATE.lock().await;
        agnss.core.total_timeout(now_ms)
    }

    pub async fn agnss_finish_processing() -> GpsState {
        let mut agnss = AGNSS_STATE.lock().await;
        let previous_state = agnss.previous_state;
        agnss.active = false;
        agnss.core.clear_all();
        previous_state
    }

    pub async fn agnss_note_motion() {
        let mut agnss = AGNSS_STATE.lock().await;
        match agnss.previous_state {
            GpsState::S2IdleGpsOff | GpsState::S4AnalyzingStillness => {
                agnss.previous_state = GpsState::S3TrackingFixed;
            }
            _ => {}
        }
    }

    #[allow(dead_code)]
    pub async fn get_info_snapshot() -> AgnssInfoSnapshot {
        let agnss = AGNSS_STATE.lock().await;
        let mut snap = AgnssInfoSnapshot::new(AGNSS_PROTOCOL_CASIC);
        snap.state = if agnss.active {
            AGNSS_STATE_INJECTING
        } else {
            AGNSS_STATE_IDLE
        };
        snap.total_records = agnss.core.len() as u16;
        snap.sent_records = agnss.core.current_index() as u16;
        snap
    }
}

#[cfg(not(feature = "gps-l76k"))]
mod casic_agnss {
    pub use super::super::agnss_core::{AgnssQueueError, MAX_AGNSS_MESSAGE_SIZE};

    #[allow(dead_code)]
    pub async fn set_agnss_message_queue(_messages: &[&[u8]]) -> Result<(), AgnssQueueError> {
        defmt::info!("CASIC AGNSS upload ignored on non-L76K GNSS target");
        Ok(())
    }

    pub async fn agnss_note_motion() {}
}

#[cfg(feature = "gps-l76k")]
#[allow(unused_imports)]
pub(super) use casic_agnss::{
    agnss_ack_next, agnss_finish_processing, agnss_mark_message_sent, agnss_should_trigger,
    agnss_start_processing, agnss_timeout_advance, agnss_total_timeout, get_info_snapshot,
    AgnssOutcome, T_AGNSS_MESSAGE_SEND_TIMEOUT_MS,
};
pub(super) use casic_agnss::agnss_note_motion;
#[cfg(feature = "gps-l76k")]
#[allow(unused_imports)]
pub use casic_agnss::{
    abort_agnss_upload, begin_agnss_upload, finish_agnss_upload, push_agnss_upload_message,
    AgnssMessage,
};
#[allow(unused_imports)]
pub use casic_agnss::{set_agnss_message_queue, AgnssQueueError, MAX_AGNSS_MESSAGE_SIZE};
