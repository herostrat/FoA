//! Open-network data path test: connect, DHCP, ICMP auto-reply, UDP/TCP echo.
#![no_std]
#![no_main]

use embassy_executor::Spawner;
use embassy_futures::join::join;
use embassy_net::{
    Runner as NetRunner, Stack, StackResources as NetStackResources,
    tcp::TcpSocket,
    udp::{PacketMetadata, UdpSocket},
};
use embassy_time::{Duration, Timer, with_timeout};
use esp_hal::{interrupt::software::SoftwareInterruptControl, rng::Rng, timer::timg::TimerGroup};
use esp_println::println;

use examples::{get_credentials, get_embassy_net_config, mk_static, mk_static_pin};
use foa::{FoAResources, FoARunner, VirtualInterface};
use foa_sta::{ConnectionConfig, StaNetDevice, StaResources, StaRunner};

const SSID: &str = env!("SSID");

struct PrintLogger;
impl log::Log for PrintLogger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Info
    }
    fn log(&self, record: &log::Record) {
        println!("LOG {} {}", record.level(), record.args());
    }
    fn flush(&self) {}
}
static LOGGER: PrintLogger = PrintLogger;

#[embassy_executor::task]
async fn foa_task(mut foa_runner: FoARunner<'static>) {
    foa_runner.run().await
}
#[embassy_executor::task]
async fn sta_task(mut sta_runner: StaRunner<'static, 'static>) {
    sta_runner.run().await
}
#[embassy_executor::task]
async fn net_task(mut net_runner: NetRunner<'static, StaNetDevice<'static>>) -> ! {
    net_runner.run().await
}

async fn udp_echo(stack: Stack<'static>) -> ! {
    let rx_meta = mk_static!([PacketMetadata; 16], [PacketMetadata::EMPTY; 16]);
    let rx_buf = mk_static!([u8; 1024], [0u8; 1024]);
    let tx_meta = mk_static!([PacketMetadata; 16], [PacketMetadata::EMPTY; 16]);
    let tx_buf = mk_static!([u8; 1024], [0u8; 1024]);
    let mut socket = UdpSocket::new(stack, rx_meta, rx_buf, tx_meta, tx_buf);
    socket.bind(12345u16).unwrap();
    println!("UDP_LISTEN port=12345");
    loop {
        let mut buf = [0u8; 512];
        match socket.recv_from(&mut buf).await {
            Ok((len, meta)) => {
                let peer = meta.endpoint;
                println!("UDP_RX len={} from={:?}", len, peer);
                match socket.send_to(&buf[..len], peer).await {
                    Ok(()) => println!("UDP_TX len={} to={:?}", len, peer),
                    Err(e) => println!("UDP_TX_ERR {:?}", e),
                }
            }
            Err(e) => println!("UDP_RX_ERR {:?}", e),
        }
    }
}

async fn tcp_echo(stack: Stack<'static>) -> ! {
    let rx_buf = mk_static!([u8; 1600], [0u8; 1600]);
    let tx_buf = mk_static!([u8; 1600], [0u8; 1600]);
    let mut socket = TcpSocket::new(stack, rx_buf, tx_buf);
    socket.set_timeout(Some(Duration::from_secs(30)));
    println!("TCP_LISTEN port=12346");
    loop {
        match socket.accept(12346u16).await {
            Ok(()) => {
                println!("TCP_ACCEPT");
                let mut buf = [0u8; 512];
                loop {
                    match socket.read(&mut buf).await {
                        Ok(0) => {
                            println!("TCP_CLOSED");
                            break;
                        }
                        Ok(n) => {
                            println!("TCP_RX len={}", n);
                            let mut off = 0;
                            while off < n {
                                match socket.write(&buf[off..n]).await {
                                    Ok(0) => break,
                                    Ok(k) => off += k,
                                    Err(e) => {
                                        println!("TCP_TX_ERR {:?}", e);
                                        break;
                                    }
                                }
                            }
                            if off == n {
                                match socket.flush().await {
                                    Ok(()) => println!("TCP_TX len={}", n),
                                    Err(e) => println!("TCP_FLUSH_ERR {:?}", e),
                                }
                            }
                        }
                        Err(e) => {
                            println!("TCP_RX_ERR {:?}", e);
                            break;
                        }
                    }
                }
                socket.close();
            }
            Err(e) => println!("TCP_ACCEPT_ERR {:?}", e),
        }
    }
}

#[esp_rtos::main]
async fn main(spawner: Spawner) {
    let _ = log::set_logger(&LOGGER);
    log::set_max_level(log::LevelFilter::Info);
    let peripherals = esp_hal::init(esp_hal::Config::default());
    let timg0 = TimerGroup::new(peripherals.TIMG0);
    let sw_interrupt = SoftwareInterruptControl::new(peripherals.SW_INTERRUPT);
    esp_rtos::start(timg0.timer0, sw_interrupt.software_interrupt0);
    examples::init();

    let stack_resources = mk_static_pin!(FoAResources, FoAResources::new());
    let ([sta_vif, ..], foa_runner) = foa::init(stack_resources, peripherals.WIFI);
    spawner.spawn(foa_task(foa_runner).unwrap());

    let sta_resources = mk_static!(StaResources<'static>, StaResources::default());
    let (mut sta_control, sta_runner, net_device) = foa_sta::new_sta_interface(
        mk_static!(VirtualInterface<'static>, sta_vif),
        sta_resources,
    );
    spawner.spawn(sta_task(sta_runner).unwrap());

    let mac = esp_hal::efuse::base_mac_address();
    let mb = mac.as_bytes();
    let creds = get_credentials();
    println!(
        "DATA_START ssid={} pw_present={} mac={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        SSID,
        creds.is_some(),
        mb[0],
        mb[1],
        mb[2],
        mb[3],
        mb[4],
        mb[5]
    );

    let bss = loop {
        match with_timeout(Duration::from_secs(8), sta_control.find_ess(None, SSID)).await {
            Ok(Ok(bss)) => {
                println!(
                    "DATA_BSS ssid={} bssid={} ch={} rssi={} sec={:?}",
                    SSID, bss.bssid, bss.channel, bss.last_rssi, bss.security_config
                );
                break bss;
            }
            Ok(Err(e)) => {
                println!("DATA_SCAN_ERR {:?}", e);
                Timer::after(Duration::from_secs(2)).await;
            }
            Err(_) => {
                println!("DATA_SCAN_TIMEOUT");
                Timer::after(Duration::from_secs(2)).await;
            }
        }
    };

    loop {
        let res = with_timeout(
            Duration::from_secs(20),
            sta_control.connect(
                bss.clone(),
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
                break;
            }
            Ok(Err(e)) => println!("CONNECT_ERR {:?}", e),
            Err(_) => println!("CONNECT_TIMEOUT 20s"),
        }
        Timer::after(Duration::from_secs(2)).await;
    }

    let net_stack_resources = mk_static!(NetStackResources<6>, NetStackResources::new());
    let (net_stack, net_runner) = embassy_net::new(
        net_device,
        get_embassy_net_config(),
        net_stack_resources,
        Rng::new().random() as u64,
    );
    spawner.spawn(net_task(net_runner).unwrap());

    match with_timeout(Duration::from_secs(20), net_stack.wait_config_up()).await {
        Ok(()) => {
            if let Some(cfg) = net_stack.config_v4() {
                println!(
                    "NET_UP addr={} gw={:?} dns={:?}",
                    cfg.address, cfg.gateway, cfg.dns_servers
                );
            } else {
                println!("NET_UP_NO_CONFIG");
            }
        }
        Err(_) => println!("DHCP_TIMEOUT 20s"),
    }
    println!("DATA_READY");
    join(udp_echo(net_stack), tcp_echo(net_stack)).await;
}
