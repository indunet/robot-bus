//! Standalone example of topics, services and actions on a shared simulator.
use std::f64::consts::PI;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use robot_bus_core::Result;
use robot_bus_core::action::v1::{
    MultiWaypointNavigation, MultiWaypointNavigationFeedback, MultiWaypointNavigationGoal,
    MultiWaypointNavigationResult, PointNavigation, PointNavigationFeedback, PointNavigationGoal,
    PointNavigationResult,
};
use robot_bus_core::discovery::DiscoverOpts;
use robot_bus_core::geometry_msgs::msg::v1::{Pose2D, Twist};
use robot_bus_core::robot_bus_interfaces::srv::v1::{Reset, ResetRequest, ResetResponse};
use robot_bus_core::runtime::{
    CallbackGroupType, Context, MultiThreadedExecutor, Node, NodeOptions, TypedActionGoalContext,
};

const CMD_VEL_TOPIC: &str = "/tank/cmd_vel";
const POSE_TOPIC: &str = "/tank/pose";
const POINT_NAV_ACTION: &str = "/tank/point_navigation";
const MULTI_WAYPOINT_NAV_ACTION: &str = "/tank/multi_waypoint_navigation";
const RESET_SERVICE: &str = "/tank/reset";
const WORLD_SIZE: f64 = 11.0;

const TICK: Duration = Duration::from_millis(50);
/// Deadman only: if cmd_vel stops arriving (client crash / drop), coast this long then halt.
/// Normal teleop publishes an explicit zero on key-up — do not rely on this for stop feel.
const CMD_TIMEOUT: Duration = Duration::from_millis(100);
const NAV_LINEAR: f64 = 1.5;
const NAV_ANGULAR: f64 = 2.2;
const POS_TOL: f64 = 0.08;
const YAW_TOL: f64 = 0.08;

struct SimState {
    x: f64,
    y: f64,
    theta: f64,
    linear: f64,
    angular: f64,
    last_cmd: Instant,
    /// True while an action owns the pose (teleop cmd_vel ignored).
    navigating: bool,
    /// Bumped by reset / newer goals so in-flight nav aborts.
    abort_token: u64,
}

impl Default for SimState {
    fn default() -> Self {
        Self {
            x: WORLD_SIZE / 2.0,
            y: WORLD_SIZE / 2.0,
            theta: 0.0,
            linear: 0.0,
            angular: 0.0,
            last_cmd: Instant::now(),
            navigating: false,
            abort_token: 0,
        }
    }
}

impl SimState {
    fn pose(&self) -> Pose2D {
        Pose2D {
            x: self.x,
            y: self.y,
            theta: self.theta,
        }
    }

    fn snap_home(&mut self) {
        self.abort_token = self.abort_token.wrapping_add(1);
        self.navigating = false;
        self.x = WORLD_SIZE / 2.0;
        self.y = WORLD_SIZE / 2.0;
        self.theta = 0.0;
        self.linear = 0.0;
        self.angular = 0.0;
        self.last_cmd = Instant::now();
    }
}

fn main() -> Result<()> {
    let mut discovery = DiscoverOpts::default();
    if let Some(url) = std::env::args().nth(1) {
        discovery.api_url = url;
    }
    let opts = NodeOptions::for_discovery("tcp").discover(discovery)?;
    let stop = Arc::new(AtomicBool::new(false));
    robot_bus_core::shutdown::install(stop.clone());
    let context = Context::new();
    // Worker pool so long-running nav actions don't block the pose tick.
    let executor = MultiThreadedExecutor::with_context(context.clone(), 4);
    let mut node = Node::with_context_options(&context, "tank", opts);
    executor.add_node(&mut node)?;

    let pose_pub = node.create_publisher::<Pose2D>(POSE_TOPIC)?;
    let state = Arc::new(Mutex::new(SimState::default()));

    {
        let state = Arc::clone(&state);
        node.create_subscription::<Twist, _>(
            CMD_VEL_TOPIC,
            move |twist| {
                let mut s = state.lock().expect("tank state");
                if s.navigating {
                    return;
                }
                s.linear = twist.linear.as_ref().map(|v| v.x).unwrap_or(0.0);
                s.angular = twist.angular.as_ref().map(|v| v.z).unwrap_or(0.0);
                s.last_cmd = Instant::now();
            },
            None,
        )?;
    }

    let rpc_group = node.create_callback_group(CallbackGroupType::Reentrant);

    {
        let state = Arc::clone(&state);
        node.create_service::<Reset, _>(
            RESET_SERVICE,
            move |_req: ResetRequest| {
                let mut s = state.lock().expect("tank state");
                s.snap_home();
                ResetResponse {
                    success: true,
                    msg: String::new(),
                }
            },
            Some(&rpc_group),
        )?;
    }

    {
        let state = Arc::clone(&state);
        node.create_action_server::<PointNavigation, _>(
            POINT_NAV_ACTION,
            move |goal: PointNavigationGoal, ctx: &TypedActionGoalContext<PointNavigation>| {
                let Some(pose) = goal.pose else {
                    abort_navigation(&state);
                    return PointNavigationResult {
                        success: false,
                        msg: "missing pose".into(),
                    };
                };
                let (ok, msg) = navigate_waypoints(
                    &state,
                    &[(pose.x, pose.y, pose.theta)],
                    || ctx.cancel_requested(),
                    |pose, progress| {
                        ctx.publish_feedback(&PointNavigationFeedback {
                            current_pose: Some(pose),
                            progress,
                        });
                    },
                );
                PointNavigationResult { success: ok, msg }
            },
            Some(&rpc_group),
        )?;
    }

    {
        let state = Arc::clone(&state);
        node.create_action_server::<MultiWaypointNavigation, _>(
            MULTI_WAYPOINT_NAV_ACTION,
            move |goal: MultiWaypointNavigationGoal,
                  ctx: &TypedActionGoalContext<MultiWaypointNavigation>| {
                if goal.poses.is_empty() {
                    // Empty goal is used by the web client as a soft cancel.
                    abort_navigation(&state);
                    return MultiWaypointNavigationResult {
                        success: false,
                        msg: "cancelled".into(),
                    };
                }
                let waypoints: Vec<(f64, f64, f64)> =
                    goal.poses.iter().map(|p| (p.x, p.y, p.theta)).collect();
                let (ok, msg) = navigate_waypoints(
                    &state,
                    &waypoints,
                    || ctx.cancel_requested(),
                    |pose, progress| {
                        ctx.publish_feedback(&MultiWaypointNavigationFeedback {
                            current_pose: Some(pose),
                            progress,
                        });
                    },
                );
                MultiWaypointNavigationResult { success: ok, msg }
            },
            Some(&rpc_group),
        )?;
    }

    eprintln!(
        "tank online — SUB {CMD_VEL_TOPIC} → PUB {POSE_TOPIC}; \
         actions {POINT_NAV_ACTION}, {MULTI_WAYPOINT_NAV_ACTION}; \
         service {RESET_SERVICE} (tick {}ms)",
        TICK.as_millis()
    );
    let mut last_tick = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        executor.spin_once(Some(Duration::from_millis(5)))?;

        let now = Instant::now();
        if now.duration_since(last_tick) < TICK {
            continue;
        }
        let dt = (now - last_tick).as_secs_f64().min(0.05);
        last_tick = now;

        let pose = {
            let mut s = state.lock().expect("tank state");
            if !s.navigating {
                if now.duration_since(s.last_cmd) > CMD_TIMEOUT {
                    s.linear = 0.0;
                    s.angular = 0.0;
                }
                s.theta += s.angular * dt;
                s.x = (s.x + s.theta.cos() * s.linear * dt).clamp(0.0, WORLD_SIZE);
                s.y = (s.y + s.theta.sin() * s.linear * dt).clamp(0.0, WORLD_SIZE);
            }
            s.pose()
        };

        pose_pub.publish(&pose)?;
    }

    let _ = node.shutdown();
    Ok(())
}

fn abort_navigation(state: &Arc<Mutex<SimState>>) {
    let mut s = state.lock().expect("tank state");
    s.abort_token = s.abort_token.wrapping_add(1);
    s.navigating = false;
    s.linear = 0.0;
    s.angular = 0.0;
}

/// Drive through planar waypoints, publishing each progress sample immediately.
fn navigate_waypoints(
    state: &Arc<Mutex<SimState>>,
    waypoints: &[(f64, f64, f64)],
    cancel_requested: impl Fn() -> bool,
    mut on_feedback: impl FnMut(Pose2D, f32),
) -> (bool, String) {
    let token = {
        let mut s = state.lock().expect("tank state");
        s.abort_token = s.abort_token.wrapping_add(1);
        let token = s.abort_token;
        s.navigating = true;
        s.linear = 0.0;
        s.angular = 0.0;
        token
    };

    let mut ok = true;
    let mut msg = String::new();
    let n = waypoints.len().max(1) as f32;

    for (i, &(gx, gy, gtheta)) in waypoints.iter().enumerate() {
        let gx = gx.clamp(0.0, WORLD_SIZE);
        let gy = gy.clamp(0.0, WORLD_SIZE);
        let match_yaw = i + 1 == waypoints.len();
        match drive_to_pose(
            state,
            token,
            gx,
            gy,
            gtheta,
            match_yaw,
            &cancel_requested,
            |pose, local| {
                let overall = (i as f32 + local) / n;
                on_feedback(pose, overall.clamp(0.0, 1.0));
            },
        ) {
            Ok(()) => {}
            Err(reason) => {
                ok = false;
                msg = reason;
                break;
            }
        }
    }

    {
        let mut s = state.lock().expect("tank state");
        if s.abort_token == token {
            s.navigating = false;
            s.linear = 0.0;
            s.angular = 0.0;
        }
    }

    if ok {
        let pose = state.lock().expect("tank state").pose();
        on_feedback(pose, 1.0);
    }
    (ok, msg)
}

fn drive_to_pose(
    state: &Arc<Mutex<SimState>>,
    token: u64,
    gx: f64,
    gy: f64,
    gtheta: f64,
    match_yaw: bool,
    cancel_requested: impl Fn() -> bool,
    mut on_progress: impl FnMut(Pose2D, f32),
) -> std::result::Result<(), String> {
    let start = {
        let s = state.lock().expect("tank state");
        if s.abort_token != token {
            return Err("aborted".into());
        }
        (s.x, s.y)
    };
    let path_len = ((gx - start.0).hypot(gy - start.1)).max(1e-3);

    // 1) Face the goal, 2) drive, 3) optionally match yaw (final waypoint only).
    let mut step: u32 = 0;
    loop {
        if cancel_requested() {
            return Err("cancelled".into());
        }
        let (pose, phase_done, local_progress) = {
            let mut s = state.lock().expect("tank state");
            if s.abort_token != token {
                return Err("aborted".into());
            }
            let dx = gx - s.x;
            let dy = gy - s.y;
            let dist = dx.hypot(dy);
            let bearing = dy.atan2(dx);
            let traveled = (1.0 - dist / path_len).clamp(0.0, 1.0) as f32;

            if dist > POS_TOL {
                let yaw_err = angle_diff(s.theta, bearing);
                if yaw_err.abs() > YAW_TOL {
                    let step_ang = NAV_ANGULAR * TICK.as_secs_f64();
                    s.theta += yaw_err.signum() * step_ang.min(yaw_err.abs());
                    (s.pose(), false, traveled * 0.85)
                } else {
                    let step_lin = NAV_LINEAR * TICK.as_secs_f64();
                    let move_by = step_lin.min(dist);
                    s.x = (s.x + s.theta.cos() * move_by).clamp(0.0, WORLD_SIZE);
                    s.y = (s.y + s.theta.sin() * move_by).clamp(0.0, WORLD_SIZE);
                    (s.pose(), false, traveled * 0.85)
                }
            } else if match_yaw {
                let yaw_err = angle_diff(s.theta, gtheta);
                if yaw_err.abs() > YAW_TOL {
                    let step_ang = NAV_ANGULAR * TICK.as_secs_f64();
                    s.theta += yaw_err.signum() * step_ang.min(yaw_err.abs());
                    (
                        s.pose(),
                        false,
                        0.85 + (1.0 - (yaw_err.abs() / PI) as f32) * 0.15,
                    )
                } else {
                    s.x = gx;
                    s.y = gy;
                    s.theta = gtheta;
                    (s.pose(), true, 1.0)
                }
            } else {
                s.x = gx;
                s.y = gy;
                (s.pose(), true, 1.0)
            }
        };

        step = step.wrapping_add(1);
        if phase_done || step % 4 == 0 {
            on_progress(pose, local_progress);
        }
        if phase_done {
            return Ok(());
        }
        thread::sleep(TICK);
    }
}

fn angle_diff(from: f64, to: f64) -> f64 {
    let mut d = (to - from) % (2.0 * PI);
    if d > PI {
        d -= 2.0 * PI;
    } else if d < -PI {
        d += 2.0 * PI;
    }
    d
}
