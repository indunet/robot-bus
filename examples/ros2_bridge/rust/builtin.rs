//! Built-in Ros2Bridge mappers: String topic, Trigger service, Fibonacci action.
//!
//! ```bash
//! source /opt/ros/humble/setup.bash
//! cargo run -p robot-bus-ros2 --example ros2_bridge_builtin
//! ```
//!
//! For the more common *custom* mapper pattern, see `ros2_bridge_custom_add_two_ints`.

use std::time::Duration;

use robot_bus_ros2::{
    FibonacciActionMapper, BusQos, Ros2Bridge, RosQos, StdMsgsStringMapper, TriggerServiceMapper,
};

fn main() -> robot_bus::Result<()> {
    let mut bridge = Ros2Bridge::new("examples_ros2_bridge_builtin")
        .bus_tcp("localhost")
        .from_ros("/examples/chatter", RosQos::default())
        .to_bus("/examples/chatter", BusQos::stream())
        .mapper(StdMsgsStringMapper)
        .add()
        .service()
        .from_ros("/examples/reset", RosQos::default())
        .to_bus("/examples/reset", BusQos::stream())
        .mapper(TriggerServiceMapper)
        .timeout(Duration::from_secs(5))
        .add()
        .action()
        .from_ros("/examples/fibonacci", RosQos::default())
        .to_bus("/examples/fibonacci", BusQos::stream())
        .mapper(FibonacciActionMapper)
        .add()
        .build()?;

    println!(
        "builtin bridge: /examples/chatter, /examples/reset, /examples/fibonacci \
         (ROS publishes topics; ROS clients call bus services/actions; Ctrl+C to stop)"
    );
    bridge.spin()?;
    Ok(())
}
