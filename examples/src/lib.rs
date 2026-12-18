#![no_std]

extern crate alloc;

use embassy_net::DhcpConfig;
use foa_sta::Credentials;

use esp_backtrace as _;
use esp_println as _;

pub fn init() {
    esp_alloc::heap_allocator!(size: 40 * 1024);
    esp_bootloader_esp_idf::esp_app_desc!();
}

pub fn get_credentials() -> Option<Credentials<'static>> {
    option_env!("PASSWORD").map(Credentials::Passphrase)
}
pub fn get_embassy_net_config() -> embassy_net::Config {
    embassy_net::Config::dhcpv4(DhcpConfig::default())
}
#[macro_export]
macro_rules! mk_static {
    ($t:ty,$val:expr) => {{
        static STATIC_CELL: static_cell::StaticCell<$t> = static_cell::StaticCell::new();
        #[deny(unused_attributes)]
        let x = STATIC_CELL.init_with(|| ($val));
        x
    }};
}

/// Like [mk_static], but returns a `Pin<&'static mut T>`.
///
/// Use this for `!Unpin` values that have to stay at a stable address after they were
/// initialized, like `foa::FoAResources`. The value is moved into the static cell once,
/// before it is pinned.
#[macro_export]
macro_rules! mk_static_pin {
    ($t:ty,$val:expr) => {{
        static STATIC_CELL: static_cell::StaticCell<$t> = static_cell::StaticCell::new();
        #[deny(unused_attributes)]
        let x = STATIC_CELL.init_with(|| ($val));
        // `STATIC_CELL` is a static, so `x` has a stable address for the rest of the
        // program and is never moved again.
        core::pin::Pin::static_mut(x)
    }};
}
