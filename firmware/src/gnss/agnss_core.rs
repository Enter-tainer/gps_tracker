//! Pure-Rust CASIC AGNSS queue & bounded streaming state machine.
//!
//! Shared between firmware (`agnss.rs`) and host tests (`tools/firmware_sim`).
//! Each queued CASIC message is sent as a whole packet, advances immediately on
//! ACK/NACK or after a short per-message timeout (`T_AGNSS_MESSAGE_SEND_TIMEOUT_MS`),
//! and is hard-capped by `T_AGNSS_TOTAL_TIMEOUT_MS` so AGNSS never stalls `S5`.

pub const AGNSS_TRIGGER_DELAY_MS: u64 = 10_000;
pub const T_AGNSS_MESSAGE_SEND_TIMEOUT_MS: u64 = 150;
pub const T_AGNSS_TOTAL_TIMEOUT_MS: u64 = 15_000;
pub const MAX_AGNSS_MESSAGES: usize = 70;
pub const MAX_AGNSS_MESSAGE_SIZE: usize = 568;

#[derive(Clone, Copy)]
pub struct AgnssMessage {
    pub len: usize,
    pub data: [u8; MAX_AGNSS_MESSAGE_SIZE],
}

impl AgnssMessage {
    pub const fn empty() -> Self {
        Self {
            len: 0,
            data: [0; MAX_AGNSS_MESSAGE_SIZE],
        }
    }

    pub fn from_slice(data: &[u8]) -> Option<Self> {
        if data.len() > MAX_AGNSS_MESSAGE_SIZE {
            return None;
        }
        let mut msg = Self::empty();
        msg.len = data.len();
        msg.data[..data.len()].copy_from_slice(data);
        Some(msg)
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.data[..self.len]
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AgnssQueueError {
    TooManyMessages,
    MessageTooLarge,
}

#[derive(Clone, Copy)]
// no_heap: AgnssMessage is a fixed-size buffer (a whole EPO message), and the
// firmware cannot allocate a Box to shrink the enum.
#[allow(clippy::large_enum_variant)]
pub enum AgnssOutcome {
    Send(AgnssMessage),
    Complete,
}

pub struct AgnssCore {
    messages: [AgnssMessage; MAX_AGNSS_MESSAGES],
    len: usize,
    request_pending: bool,
    current_index: usize,
    message_timer_start: Option<u64>,
    total_timer_start: Option<u64>,
}

impl Default for AgnssCore {
    fn default() -> Self {
        Self::new()
    }
}

impl AgnssCore {
    pub const fn new() -> Self {
        Self {
            messages: [AgnssMessage::empty(); MAX_AGNSS_MESSAGES],
            len: 0,
            request_pending: false,
            current_index: 0,
            message_timer_start: None,
            total_timer_start: None,
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn current_index(&self) -> usize {
        self.current_index
    }

    pub fn set_queue(&mut self, messages: &[&[u8]]) -> Result<(), AgnssQueueError> {
        self.len = 0;
        self.current_index = 0;
        self.message_timer_start = None;
        self.total_timer_start = None;

        for &raw in messages {
            if self.len >= MAX_AGNSS_MESSAGES {
                self.len = 0;
                self.request_pending = false;
                return Err(AgnssQueueError::TooManyMessages);
            }
            let Some(msg) = AgnssMessage::from_slice(raw) else {
                self.len = 0;
                self.request_pending = false;
                return Err(AgnssQueueError::MessageTooLarge);
            };
            self.messages[self.len] = msg;
            self.len += 1;
        }
        self.request_pending = !self.is_empty();
        Ok(())
    }

    pub fn begin_staged_queue(&mut self) {
        self.clear_all();
    }

    pub fn push_staged_message(&mut self, raw: &[u8]) -> Result<(), AgnssQueueError> {
        if self.len >= MAX_AGNSS_MESSAGES {
            return Err(AgnssQueueError::TooManyMessages);
        }
        if raw.len() > MAX_AGNSS_MESSAGE_SIZE {
            return Err(AgnssQueueError::MessageTooLarge);
        }
        let slot = &mut self.messages[self.len];
        slot.len = raw.len();
        slot.data[..raw.len()].copy_from_slice(raw);
        self.len += 1;
        Ok(())
    }

    pub fn commit_staged_queue(&mut self) -> bool {
        self.request_pending = !self.is_empty();
        self.request_pending
    }

    pub fn clear_all(&mut self) {
        self.len = 0;
        self.request_pending = false;
        self.current_index = 0;
        self.message_timer_start = None;
        self.total_timer_start = None;
    }

    pub fn should_trigger(&self, now_ms: u64, active: bool) -> bool {
        now_ms >= AGNSS_TRIGGER_DELAY_MS && self.request_pending && !self.is_empty() && !active
    }

    pub fn start_processing(&mut self, now_ms: u64) -> Option<AgnssMessage> {
        if self.is_empty() {
            return None;
        }
        self.request_pending = false;
        self.current_index = 0;
        self.message_timer_start = None;
        self.total_timer_start = Some(now_ms);
        Some(self.messages[0])
    }

    pub fn mark_message_sent(&mut self, now_ms: u64) {
        self.message_timer_start = Some(now_ms);
    }

    pub fn ack_next(&mut self) -> AgnssOutcome {
        self.message_timer_start = None;
        self.current_index = self.current_index.saturating_add(1);
        if self.current_index >= self.len {
            AgnssOutcome::Complete
        } else {
            AgnssOutcome::Send(self.messages[self.current_index])
        }
    }

    pub fn timeout_advance(&mut self) -> AgnssOutcome {
        self.ack_next()
    }

    pub fn message_timeout(&self, now_ms: u64) -> bool {
        match self.message_timer_start {
            Some(start) => now_ms.wrapping_sub(start) >= T_AGNSS_MESSAGE_SEND_TIMEOUT_MS,
            None => false,
        }
    }

    pub fn total_timeout(&self, now_ms: u64) -> bool {
        match self.total_timer_start {
            Some(start) => now_ms.wrapping_sub(start) >= T_AGNSS_TOTAL_TIMEOUT_MS,
            None => false,
        }
    }
}
