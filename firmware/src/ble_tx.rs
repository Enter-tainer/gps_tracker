//! Shared BLE GATT notification backpressure helper.
//!
//! Pure `#![no_std]` with zero hardware or logging dependencies so both firmware
//! and host `trouble-host` simulator tests execute the exact same retry/timeout loop.

#![allow(dead_code)]

use core::ops::AsyncFnMut;

use embassy_time::{Duration, Instant, Timer};

pub const NOTIFY_BACKPRESSURE_TIMEOUT: Duration = Duration::from_millis(2000);
pub const NOTIFY_BACKPRESSURE_POLL_INTERVAL: Duration = Duration::from_millis(2);

pub fn is_transient_notify_error(err: &trouble_host::Error) -> bool {
    matches!(
        err,
        trouble_host::Error::OutOfMemory
            | trouble_host::Error::Busy
            | trouble_host::Error::NoPermits
    )
}

pub async fn notify_with_backpressure<F>(try_notify: F) -> Result<u32, trouble_host::Error>
where
    F: AsyncFnMut() -> Result<(), trouble_host::Error>,
{
    notify_with_backpressure_timeout(
        NOTIFY_BACKPRESSURE_TIMEOUT,
        NOTIFY_BACKPRESSURE_POLL_INTERVAL,
        try_notify,
    )
    .await
}

pub async fn notify_with_backpressure_timeout<F>(
    timeout: Duration,
    poll_interval: Duration,
    mut try_notify: F,
) -> Result<u32, trouble_host::Error>
where
    F: AsyncFnMut() -> Result<(), trouble_host::Error>,
{
    let deadline = Instant::now() + timeout;
    let mut retries = 0u32;
    loop {
        match try_notify().await {
            Ok(()) => return Ok(retries),
            Err(err) if is_transient_notify_error(&err) => {
                if Instant::now() >= deadline {
                    return Err(err);
                }
                retries = retries.saturating_add(1);
                Timer::after(poll_interval).await;
            }
            Err(err) => return Err(err),
        }
    }
}
