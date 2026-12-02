#[cfg(feature = "gps-l76k")]
mod casic_agnss {
    use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
    use embassy_sync::mutex::Mutex;

    use crate::system_info::GpsState;

    pub use super::super::agnss_core::{
        AgnssCore, AgnssMessage, AgnssOutcome, AgnssQueueError, MAX_AGNSS_MESSAGE_SIZE,
        T_AGNSS_MESSAGE_SEND_TIMEOUT_MS,
    };

    struct AgnssState {
        core: AgnssCore,
        previous_state: GpsState,
    }

    impl AgnssState {
        const fn new() -> Self {
            Self {
                core: AgnssCore::new(),
                previous_state: GpsState::S2IdleGpsOff,
            }
        }
    }

    static AGNSS_STATE: Mutex<CriticalSectionRawMutex, AgnssState> = Mutex::new(AgnssState::new());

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
}

#[cfg(not(feature = "gps-l76k"))]
mod casic_agnss {
    pub use super::super::agnss_core::{AgnssQueueError, MAX_AGNSS_MESSAGE_SIZE};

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
    agnss_start_processing, agnss_timeout_advance, agnss_total_timeout, AgnssOutcome,
    T_AGNSS_MESSAGE_SEND_TIMEOUT_MS,
};
pub(super) use casic_agnss::agnss_note_motion;
#[cfg(feature = "gps-l76k")]
pub use casic_agnss::AgnssMessage;
#[allow(unused_imports)]
pub use casic_agnss::{set_agnss_message_queue, AgnssQueueError, MAX_AGNSS_MESSAGE_SIZE};
