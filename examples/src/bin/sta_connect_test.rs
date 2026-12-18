//! STA connect test with explicit stage/error prints (SSID/PASSWORD from build env;
//! password is never printed).
#![no_std]
#![no_main]

use embassy_executor::Spawner;
use embassy_time::{Duration, Timer, with_timeout};
use esp_println::println;

use esp_hal::{interrupt::software::SoftwareInterruptControl, timer::timg::TimerGroup};

struct PrintLogger;
impl log::Log for PrintLogger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Debug
    }
    fn log(&self, record: &log::Record) {
        println!("LOG {} {}", record.level(), record.args());
    }
    fn flush(&self) {}
}
static LOGGER: PrintLogger = PrintLogger;

use examples::{get_credentials, mk_static, mk_static_pin};
use foa::{FoAResources, FoARunner, VirtualInterface};
use foa_sta::{ConnectionConfig, StaResources, StaRunner};

const SSID: &str = env!("SSID");

#[embassy_executor::task]
async fn foa_task(mut foa_runner: FoARunner<'static>) {
    foa_runner.run().await
}
#[embassy_executor::task]
async fn sta_task(mut sta_runner: StaRunner<'static, 'static>) {
    sta_runner.run().await
}

#[esp_rtos::main]
async fn main(spawner: Spawner) {
    let _ = log::set_logger(&LOGGER);
    log::set_max_level(log::LevelFilter::Debug);
    let peripherals = esp_hal::init(esp_hal::Config::default());
    let timg0 = TimerGroup::new(peripherals.TIMG0);
    let sw_interrupt = SoftwareInterruptControl::new(peripherals.SW_INTERRUPT);
    esp_rtos::start(timg0.timer0, sw_interrupt.software_interrupt0);
    examples::init();

    let stack_resources = mk_static_pin!(FoAResources, FoAResources::new());
    let ([sta_vif, ..], foa_runner) = foa::init(stack_resources, peripherals.WIFI);
    spawner.spawn(foa_task(foa_runner).unwrap());

    let sta_resources = mk_static!(StaResources<'static>, StaResources::default());
    let (mut sta_control, sta_runner, _net_device) = foa_sta::new_sta_interface(
        mk_static!(VirtualInterface<'static>, sta_vif),
        sta_resources,
    );
    spawner.spawn(sta_task(sta_runner).unwrap());

    let mac = esp_hal::efuse::base_mac_address();
    let mb = mac.as_bytes();
    let creds = get_credentials();
    println!(
        "CONNECT_START ssid={} pw_present={} mac={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        SSID,
        creds.is_some(),
        mb[0],
        mb[1],
        mb[2],
        mb[3],
        mb[4],
        mb[5]
    );

    let bss = match with_timeout(Duration::from_secs(8), sta_control.find_ess(None, SSID)).await {
        Ok(Ok(bss)) => {
            println!(
                "CONNECT_BSS ssid={} bssid={} ch={} rssi={} sec={:?}",
                SSID, bss.bssid, bss.channel, bss.last_rssi, bss.security_config
            );
            bss
        }
        Ok(Err(e)) => {
            println!("CONNECT_SCAN_ERR {:?}", e);
            loop {
                Timer::after(Duration::from_secs(10)).await;
            }
        }
        Err(_) => {
            println!("CONNECT_SCAN_TIMEOUT");
            loop {
                Timer::after(Duration::from_secs(10)).await;
            }
        }
    };

    let res = with_timeout(
        Duration::from_secs(20),
        sta_control.connect(
            bss,
            Some(ConnectionConfig {
                beacon_timeout: None,
                ..Default::default()
            }),
            creds,
        ),
    )
    .await;
    match res {
        Ok(Ok(())) => {
            println!("CONNECT_OK ssid={} aid={:?}", SSID, sta_control.get_aid());
        }
        Ok(Err(e)) => println!("CONNECT_ERR {:?}", e),
        Err(_) => println!("CONNECT_TIMEOUT 20s"),
    }
    println!("CONNECT_DONE");
    loop {
        Timer::after(Duration::from_secs(10)).await;
    }
}
