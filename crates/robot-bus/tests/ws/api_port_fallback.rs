use std::net::{SocketAddr, TcpListener};
use std::time::Duration;

use robot_bus::discovery::fetch_discover;
use robot_bus::{RobotBusBroker, RobotBusConfig};

use crate::common::lock_brokers;

/// Three consecutive ports below the OS ephemeral range.
///
/// Probing `:0` takes a port from the same pool the kernel hands to every
/// outbound connect, and the third listener used to be dropped before the
/// broker bound it. Another test could take that port in between, so the
/// broker landed one port higher than the test expected. Ports below the
/// ephemeral range are never assigned that way, and [`lock_brokers`] keeps
/// the other broker tests from choosing the same ones.
fn consecutive_listeners() -> (TcpListener, TcpListener, TcpListener) {
    const POOL_START: u16 = 20_000;
    const POOL_END: u16 = 49_151;
    for port in POOL_START..POOL_END - 1 {
        let Ok(first) = TcpListener::bind(("127.0.0.1", port)) else {
            continue;
        };
        let Ok(second) = TcpListener::bind(("127.0.0.1", port + 1)) else {
            continue;
        };
        let Ok(third) = TcpListener::bind(("127.0.0.1", port + 2)) else {
            continue;
        };
        return (first, second, third);
    }
    panic!("could not find three consecutive free loopback ports in {POOL_START}..{POOL_END}");
}

fn config(listen: SocketAddr, console: bool) -> RobotBusConfig {
    let mut config = crate::common::ephemeral_robot_bus_config();
    config.discovery.advertise_host = Some("127.0.0.1".into());
    {
        config.ws.listen = listen;
    }
    {
        config.console.enabled = console;
        config.console.listen = listen;
    }
    config
}

fn assert_api(broker: &RobotBusBroker, listen: SocketAddr) {
    let base = format!("http://{listen}");
    assert_eq!(broker.api_listen(), listen);
    let response = fetch_discover(&base, Duration::from_secs(3)).unwrap();
    assert_eq!(response, broker.discover);
    assert!(response.message_xpub_port > 0);
    assert_eq!(broker.api_url(), base);
}

#[test]
fn busy_api_ports_are_skipped_in_order() {
    let _guard = lock_brokers();
    let (first, _second, third) = consecutive_listeners();
    let requested = first.local_addr().unwrap();
    // Release only the port the broker should land on, and do it immediately
    // before the bind. The first two stay occupied for the whole test.
    drop(third);
    let broker = RobotBusBroker::start(config(requested, true)).unwrap();
    let mut expected = requested;
    expected.set_port(requested.port() + 2);
    assert_api(&broker, expected);
    {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let url = format!("ws://{expected}/ws-rpc");
            let (mut socket, _) = tokio_tungstenite::connect_async(url).await.unwrap();
            socket.close(None).await.unwrap();
        });
    }
    broker.stop().unwrap();
}

#[test]
fn discovery_works_on_ephemeral_api_port() {
    let broker = RobotBusBroker::start(config("127.0.0.1:0".parse().unwrap(), true)).unwrap();
    let actual = broker.api_listen();
    assert_ne!(actual.port(), 0);
    assert_api(&broker, actual);
    broker.stop().unwrap();
}

#[test]
fn ws_discovery_keeps_the_requested_api_origin() {
    use robot_bus::{Node, NodeOptions, discovery::DiscoverOpts};

    let broker = RobotBusBroker::start(config("0.0.0.0:0".parse().unwrap(), false)).unwrap();
    let api_url = format!("http://localhost:{}", broker.api_listen().port());
    assert_ne!(broker.api_url(), api_url);

    let opts = NodeOptions::for_discovery("ws")
        .discover(DiscoverOpts::at(&api_url))
        .unwrap();
    assert_eq!(opts.ws_url.as_deref(), Some(api_url.as_str()));
    assert_eq!(opts.api_url.as_deref(), Some(api_url.as_str()));
    let node = Node::with_options("ws_discover_origin", opts);
    assert!(node.wait_for_broker(Some(Duration::from_secs(5))));
    drop(node);
    broker.stop().unwrap();
}
