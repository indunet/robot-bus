//! Action server for `/examples/fibonacci` (`example_interfaces/action/Fibonacci`).

use robot_bus::Node;
use robot_bus::example_interfaces::action::v1::{
    Fibonacci, FibonacciFeedback, FibonacciGoal, FibonacciResult,
};

fn main() -> robot_bus::Result<()> {
    let mut node = Node::new("examples_fibonacci_server");
    let _act = node.create_action_server::<Fibonacci, _>(
        "/examples/fibonacci",
        |goal: FibonacciGoal, ctx| {
            let order = goal.order.max(0) as usize;
            let mut seq = Vec::with_capacity(order);
            for i in 0..order {
                if ctx.cancel_requested() {
                    break;
                }
                if i < 2 {
                    seq.push(i as i32);
                } else {
                    seq.push(seq[i - 1] + seq[i - 2]);
                }
                ctx.publish_feedback(&FibonacciFeedback {
                    sequence: seq.clone(),
                });
            }
            FibonacciResult { sequence: seq }
        },
        None,
    )?;
    println!("serving /examples/fibonacci (Ctrl+C to stop)");
    node.spin()?;
    Ok(())
}
