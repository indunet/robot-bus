//! Topic / service / action mapper traits and topic builtin registry.
//!
//! Topics use [`TypedTopicMapper`] (ROS IDL object ↔ protobuf object).
//! Services / actions use [`TypedServiceMapper`] / [`TypedActionMapper`].
//! The library wires ROS↔bus. Override [`TopicMapper::create_ros2_to_bus_subscription`]
//! / [`TopicMapper::attach_bus_to_ros`] / [`ServiceMapper::attach`] /
//! [`ActionMapper::attach`] only for advanced cases.
//! Route mounting is always via concrete mapper objects (`.mapper(...)`).

use std::any::Any;
use std::sync::Arc;
use std::time::Duration;

use prost::Message as ProstMessage;
use rclrs::IntoPrimitiveOptions;
use rosidl_runtime_rs::{Action as ActionIdl, Message as RosMessage, Service as ServiceIdl};

use crate::drop_stats::RouteHealth;
use robot_bus::errors::{BusError, Result as BusResult};
use robot_bus::runtime::{Node, TopicPublisherRaw};

use super::mappers::BUILTIN_MAPPER_LIST;
use super::typed_wire::{
    attach_typed_bus_to_ros, create_typed_ros2_to_bus_sub, wire_typed_action, wire_typed_service,
};

type Result<T> = std::result::Result<T, BusError>;

/// Topic / service / action bridge direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Direction {
    Ros2ToBus,
    BusToRos2,
}

impl Direction {
    pub fn console_label(self) -> &'static str {
        match self {
            Self::Ros2ToBus => "ros→bus",
            Self::BusToRos2 => "bus→ros",
        }
    }
}

/// Reliability for [`RosQos`]. Must be chosen explicitly (no default).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RosReliability {
    Reliable,
    BestEffort,
}

/// Durability for [`RosQos`]. Defaults to [`Volatile`](RosDurability::Volatile);
/// call [`.transient_local()`](RosQos::transient_local) for latched ROS topics
/// (`/tf_static`, maps, …).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RosDurability {
    Volatile,
    TransientLocal,
}

/// Intermediate after [`RosQos::keep_last`]; call [`.reliable()`](RosQosKeepLast::reliable)
/// or [`.best_effort()`](RosQosKeepLast::best_effort) to finish.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RosQosKeepLast {
    depth: u32,
}

impl RosQosKeepLast {
    pub fn reliable(self) -> RosQos {
        RosQos {
            depth: self.depth,
            reliability: RosReliability::Reliable,
            durability: RosDurability::Volatile,
        }
    }

    pub fn best_effort(self) -> RosQos {
        RosQos {
            depth: self.depth,
            reliability: RosReliability::BestEffort,
            durability: RosDurability::Volatile,
        }
    }
}

/// QoS of a **ROS** endpoint: KeepLast depth, reliability and durability.
///
/// Bus endpoints use [`BusQos`] instead: the bus has no DDS reliability or durability,
/// so those knobs do not exist there and cannot be set by mistake.
///
/// Usual routes use named presets ([`sensor_data`](Self::sensor_data),
/// [`default`](Self::default), [`latched`](Self::latched)).
/// Custom depth still uses [`keep_last`](Self::keep_last).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RosQos {
    depth: u32,
    reliability: RosReliability,
    durability: RosDurability,
}

impl RosQos {
    pub fn keep_last(depth: u32) -> RosQosKeepLast {
        RosQosKeepLast { depth }
    }

    /// ROS `SensorDataQoS`: KeepLast 5, best effort, volatile.
    pub fn sensor_data() -> Self {
        Self::keep_last(5).best_effort()
    }

    /// ROS topic/service default (`qos_profile_default` / `ServicesQoS`):
    /// KeepLast 10, reliable, volatile.
    ///
    /// Not ROS `SystemDefaultsQoS` (RMW/DDS vendor defaults).
    #[allow(clippy::should_implement_trait)]
    pub fn default() -> Self {
        Self::keep_last(10).reliable()
    }

    /// Latched ROS topics such as `/tf_static`: KeepLast 1, reliable, transient local.
    pub fn latched() -> Self {
        Self::keep_last(1).reliable().transient_local()
    }

    pub fn depth(self) -> u32 {
        self.depth
    }

    pub fn reliability(self) -> RosReliability {
        self.reliability
    }

    pub fn durability(self) -> RosDurability {
        self.durability
    }

    pub fn is_reliable(self) -> bool {
        matches!(self.reliability, RosReliability::Reliable)
    }

    pub fn is_best_effort(self) -> bool {
        matches!(self.reliability, RosReliability::BestEffort)
    }

    pub fn is_transient_local(self) -> bool {
        matches!(self.durability, RosDurability::TransientLocal)
    }

    pub fn is_volatile(self) -> bool {
        matches!(self.durability, RosDurability::Volatile)
    }

    /// Compact QoS for startup logs and console snapshots.
    pub fn console_label(self) -> String {
        let rel = if self.is_best_effort() {
            "best_effort"
        } else {
            "reliable"
        };
        let mut s = format!("keep_last({}).{rel}", self.depth);
        if self.is_transient_local() {
            s.push_str(".transient_local");
        }
        s
    }

    /// ROS `TRANSIENT_LOCAL` (latch). Needed to receive already-published samples
    /// from latched publishers, and to match subscribers that request it.
    pub fn transient_local(self) -> Self {
        Self {
            durability: RosDurability::TransientLocal,
            ..self
        }
    }

    /// ROS `VOLATILE` (default). New subscribers only see subsequent samples.
    pub fn volatile(self) -> Self {
        Self {
            durability: RosDurability::Volatile,
            ..self
        }
    }
}

/// QoS of a **bus** endpoint: only the KeepLast depth (used as the ZMQ high-water mark).
///
/// Unlike [`RosQos`] there is no reliability or durability to choose, so a bus endpoint
/// cannot be configured with something the transport does not provide.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BusQos {
    depth: std::num::NonZeroU32,
}

impl BusQos {
    /// Typical streaming endpoint: depth [`robot_bus::HighWaterMark::STREAM`] (8).
    pub fn stream() -> Self {
        Self::depth(robot_bus::HighWaterMark::STREAM.snd.max(1) as u32)
    }

    /// KeepLast `n` (clamped to at least 1).
    pub fn depth(n: u32) -> Self {
        Self {
            depth: std::num::NonZeroU32::new(n).unwrap_or(std::num::NonZeroU32::MIN),
        }
    }

    /// Depth as the high-water mark handed to `robot_bus::runtime::QosProfile::keep_last`.
    pub fn hwm(self) -> i32 {
        i32::try_from(self.depth.get()).unwrap_or(i32::MAX)
    }

    /// Compact label for startup logs and console snapshots. Matches the label other
    /// language bindings print for bus endpoints.
    pub fn console_label(self) -> String {
        format!("keep_last({}).best_effort", self.depth)
    }
}

fn apply_ros_qos(profile: rclrs::QoSProfile, qos: RosQos) -> rclrs::QoSProfile {
    let p = profile.keep_last(qos.depth());
    let p = if qos.is_best_effort() {
        p.best_effort()
    } else {
        p.reliable()
    };
    if qos.is_transient_local() {
        p.transient_local()
    } else {
        p.volatile()
    }
}

/// Which ROS default a bridged entity starts from before [`RosQos`] is applied.
#[derive(Debug, Clone, Copy)]
pub(crate) enum RosProfileBase {
    /// Service request/response endpoints.
    Services,
    /// Action feedback / status topics.
    Topics,
}

pub(crate) fn ros_qos_profile(base: RosProfileBase, qos: RosQos) -> rclrs::QoSProfile {
    apply_ros_qos(
        match base {
            RosProfileBase::Services => rclrs::QoSProfile::services_default(),
            RosProfileBase::Topics => rclrs::QoSProfile::topics_default(),
        },
        qos,
    )
}

pub(crate) fn ros_topic_options(topic: &str, qos: RosQos) -> rclrs::PrimitiveOptions<'_> {
    let mut opts = topic.into_primitive_options().keep_last(qos.depth());
    if qos.is_best_effort() {
        opts = opts.best_effort();
    } else {
        opts = opts.reliable();
    }
    if qos.is_transient_local() {
        opts = opts.transient_local();
    } else {
        opts = opts.volatile();
    }
    opts
}

/// Context passed to [`TopicMapper::attach_bus_to_ros`].
pub struct TopicWireContext<'a> {
    pub ros_node: &'a rclrs::Node,
    pub bus_node: &'a mut Node,
    pub ros_topic: &'a str,
    pub bus_topic: &'a str,
    pub ros_qos: RosQos,
    pub bus_qos: BusQos,
    pub ros_entities: &'a mut Vec<Box<dyn Any + Send + Sync>>,
    pub route_health: Arc<RouteHealth>,
}

/// Typed topic codec: ROS IDL object ↔ bus protobuf object.
///
/// The library wires subscriptions and publishers. Implement this for builtins
/// and custom topic types.
pub trait TypedTopicMapper: Clone + Send + Sync + 'static {
    type Ros: RosMessage + Send + Sync + Default + 'static;
    type Bus: ProstMessage + prost::Name + Default + Send + 'static;

    fn ros_to_bus(&self, msg: Self::Ros) -> BusResult<Self::Bus>;
    fn bus_to_ros(&self, msg: Self::Bus) -> BusResult<Self::Ros>;
}

/// Object-safe topic plugin. Prefer [`TypedTopicMapper`]; the blanket impl
/// wires typed ROS↔bus endpoints.
pub trait TopicMapper: Send + Sync {
    /// Protobuf full name for the bus graph, independent of the ROS type label.
    fn bus_type_name(&self) -> Option<String> {
        None
    }

    fn type_name(&self) -> &str {
        ""
    }

    fn create_ros2_to_bus_subscription(
        &self,
        ros_node: &rclrs::Node,
        bus_pub: TopicPublisherRaw,
        ros_topic: &str,
        qos: RosQos,
        route_health: Arc<RouteHealth>,
    ) -> Result<Box<dyn Any + Send + Sync>>;

    fn attach_bus_to_ros(&self, ctx: TopicWireContext<'_>) -> Result<()>;
}

impl<T> TopicMapper for T
where
    T: TypedTopicMapper,
{
    fn bus_type_name(&self) -> Option<String> {
        Some(<T::Bus as prost::Name>::full_name())
    }

    fn create_ros2_to_bus_subscription(
        &self,
        ros_node: &rclrs::Node,
        bus_pub: TopicPublisherRaw,
        ros_topic: &str,
        qos: RosQos,
        route_health: Arc<RouteHealth>,
    ) -> Result<Box<dyn Any + Send + Sync>> {
        create_typed_ros2_to_bus_sub(self, ros_node, bus_pub, ros_topic, qos, route_health)
    }

    fn attach_bus_to_ros(&self, ctx: TopicWireContext<'_>) -> Result<()> {
        attach_typed_bus_to_ros(self, ctx)
    }
}

/// Context passed to [`ServiceMapper::attach`].
pub struct ServiceWireContext<'a> {
    pub ros_node: &'a rclrs::Node,
    pub bus_node: &'a mut Node,
    pub ros_service: &'a str,
    pub bus_service: &'a str,
    pub direction: Direction,
    pub timeout: Duration,
    /// Calls bridged in parallel on this route (bus clients / worker threads).
    pub concurrency: usize,
    pub ros_qos: RosQos,
    pub bus_qos: BusQos,
    pub ros_entities: &'a mut Vec<Box<dyn Any + Send + Sync>>,
    pub route_health: Arc<RouteHealth>,
}

/// Encode a bus-side protobuf message (library-owned: mappers never touch bytes).
pub(crate) fn encode_proto<P: prost::Message>(msg: &P) -> Vec<u8> {
    msg.encode_to_vec()
}

/// Decode a bus-side protobuf message; failure is a protocol error naming `what`.
pub(crate) fn decode_proto<P: prost::Message + Default>(bytes: &[u8], what: &str) -> BusResult<P> {
    P::decode(bytes).map_err(|e| BusError::Protocol(format!("decode {what}: {e}")))
}

/// Custom service codec: convert methods only; library calls [`wire_typed_service`].
///
/// The bus side is described by protobuf types (`BusReq` / `BusResp`); the library
/// owns the byte encoding, so a codec is pure ROS ↔ proto conversion.
pub trait TypedServiceMapper: Clone + Send + Sync + 'static {
    type Ros: ServiceIdl;
    /// Bus request message.
    type BusReq: prost::Message + Default + 'static;
    /// Bus response message.
    type BusResp: prost::Message + Default + 'static;

    fn type_name(&self) -> &str;

    fn ros_req_to_bus(&self, req: &<Self::Ros as ServiceIdl>::Request) -> BusResult<Self::BusReq>;
    fn bus_req_to_ros(&self, req: &Self::BusReq) -> BusResult<<Self::Ros as ServiceIdl>::Request>;
    fn ros_resp_to_bus(
        &self,
        resp: &<Self::Ros as ServiceIdl>::Response,
    ) -> BusResult<Self::BusResp>;
    fn bus_resp_to_ros(
        &self,
        resp: &Self::BusResp,
    ) -> BusResult<<Self::Ros as ServiceIdl>::Response>;

    /// ROS response used when bridging a ROS client's call fails (timeout / decode /
    /// bus error).
    ///
    /// ROS services have no error channel, so the default is `None`: no reply is sent
    /// and the ROS caller times out, instead of reading a default-valued response as a
    /// real result. Return `Some(..)` when the response type can express failure (for
    /// example `success = false`).
    fn error_response(&self, message: &str) -> Option<<Self::Ros as ServiceIdl>::Response>
    where
        <Self::Ros as ServiceIdl>::Response: Default,
    {
        let _ = message;
        None
    }
}

/// Object-safe service plugin. Implement [`TypedServiceMapper`] instead: the blanket
/// impl wires it. A hand-written `ServiceMapper` must provide `attach` (there is no
/// type-name dispatch).
pub trait ServiceMapper: Send + Sync {
    fn type_name(&self) -> &str;

    /// Attach ROS↔bus forwarding.
    fn attach(&self, ctx: ServiceWireContext<'_>) -> BusResult<()>;
}

impl<T> ServiceMapper for T
where
    T: TypedServiceMapper,
    <T::Ros as ServiceIdl>::Request: Send + Sync + 'static,
    <T::Ros as ServiceIdl>::Response: Send + Sync + Default + 'static,
{
    fn type_name(&self) -> &str {
        TypedServiceMapper::type_name(self)
    }

    fn attach(&self, ctx: ServiceWireContext<'_>) -> BusResult<()> {
        wire_typed_service(self, ctx)
    }
}

/// Context passed to [`ActionMapper::attach`].
pub struct ActionWireContext<'a> {
    pub ros_node: &'a rclrs::Node,
    pub bus_node: &'a mut Node,
    pub ros_action: &'a str,
    pub bus_action: &'a str,
    pub direction: Direction,
    /// Time allowed to reach the server and have the goal accepted. Those two
    /// waits share this one deadline.
    pub accept_timeout: Duration,
    /// Time allowed for the goal to finish after acceptance. `None` does not
    /// cancel a long-running goal.
    pub result_timeout: Option<Duration>,
    /// Goals bridged in parallel on this route (bus clients / worker threads).
    pub concurrency: usize,
    pub ros_qos: RosQos,
    pub bus_qos: BusQos,
    pub ros_entities: &'a mut Vec<Box<dyn Any + Send + Sync>>,
    pub route_health: Arc<RouteHealth>,
}

/// Custom action codec: convert methods only; library calls [`wire_typed_action`].
///
/// The bus side is described by protobuf types; the library owns the byte encoding.
pub trait TypedActionMapper: Clone + Send + Sync + 'static {
    type Ros: ActionIdl;
    /// Bus goal message.
    type BusGoal: prost::Message + Default + 'static;
    /// Bus feedback message.
    type BusFeedback: prost::Message + Default + 'static;
    /// Bus result message.
    type BusResultMsg: prost::Message + Default + 'static;

    fn type_name(&self) -> &str;

    fn ros_goal_to_bus(&self, goal: &<Self::Ros as ActionIdl>::Goal) -> BusResult<Self::BusGoal>;
    fn bus_goal_to_ros(&self, goal: &Self::BusGoal) -> BusResult<<Self::Ros as ActionIdl>::Goal>;
    fn ros_feedback_to_bus(
        &self,
        feedback: &<Self::Ros as ActionIdl>::Feedback,
    ) -> BusResult<Self::BusFeedback>;
    fn bus_feedback_to_ros(
        &self,
        feedback: &Self::BusFeedback,
    ) -> BusResult<<Self::Ros as ActionIdl>::Feedback>;
    fn ros_result_to_bus(
        &self,
        result: &<Self::Ros as ActionIdl>::Result,
    ) -> BusResult<Self::BusResultMsg>;
    fn bus_result_to_ros(
        &self,
        result: &Self::BusResultMsg,
    ) -> BusResult<<Self::Ros as ActionIdl>::Result>;
}

/// Object-safe action plugin. Implement [`TypedActionMapper`] instead: the blanket
/// impl wires it. A hand-written `ActionMapper` must provide `attach`.
pub trait ActionMapper: Send + Sync {
    fn type_name(&self) -> &str;

    fn attach(&self, ctx: ActionWireContext<'_>) -> BusResult<()>;
}

impl<T> ActionMapper for T
where
    T: TypedActionMapper,
    <T::Ros as ActionIdl>::Goal: Clone + Send + Sync + 'static,
    <T::Ros as ActionIdl>::Feedback: Clone + Send + Sync + 'static,
    <T::Ros as ActionIdl>::Result: Default + Clone + Send + Sync + 'static,
{
    fn type_name(&self) -> &str {
        TypedActionMapper::type_name(self)
    }

    fn attach(&self, ctx: ActionWireContext<'_>) -> BusResult<()> {
        wire_typed_action(self, ctx)
    }
}

/// Sorted ROS type names of the builtin topic mappers (docs / errors / tests).
pub fn registered_topic_types() -> Vec<&'static str> {
    let mut v: Vec<&'static str> = BUILTIN_MAPPER_LIST.iter().map(|(name, _)| *name).collect();
    v.sort_unstable();
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topic_qos_requires_reliability() {
        let reliable = RosQos::keep_last(10).reliable();
        assert_eq!(reliable.depth(), 10);
        assert!(reliable.is_reliable());
        assert!(!reliable.is_best_effort());
        let be = RosQos::keep_last(5).best_effort();
        assert_eq!(be.depth(), 5);
        assert!(be.is_best_effort());
        let latched = RosQos::keep_last(1).reliable().transient_local();
        assert!(latched.is_transient_local());
        assert!(!latched.is_volatile());
        assert!(!RosQos::keep_last(10).reliable().is_transient_local());
        assert_eq!(RosQos::sensor_data(), RosQos::keep_last(5).best_effort());
        assert_eq!(RosQos::default(), RosQos::keep_last(10).reliable());
        assert_eq!(
            RosQos::latched(),
            RosQos::keep_last(1).reliable().transient_local()
        );
        assert_eq!(BusQos::stream(), BusQos::depth(8));
        assert_eq!(BusQos::stream().hwm(), robot_bus::HighWaterMark::STREAM.snd);
        assert_eq!(BusQos::depth(0).hwm(), 1);
        assert_eq!(BusQos::stream().console_label(), "keep_last(8).best_effort");
        assert_eq!(
            RosQos::keep_last(10).reliable().console_label(),
            "keep_last(10).reliable"
        );
        assert_eq!(
            RosQos::latched().console_label(),
            "keep_last(1).reliable.transient_local"
        );
    }

    #[test]
    fn registry_covers_core_distro_message_types() {
        let types = registered_topic_types();
        assert!(
            (120..=130).contains(&types.len()),
            "expected ~125 Humble/Jazzy core bridge types, got {}",
            types.len()
        );
        for expected in [
            "builtin_interfaces/msg/Time",
            "geometry_msgs/msg/PoseStamped",
            "std_msgs/msg/String",
            "sensor_msgs/msg/Image",
            "nav_msgs/msg/Odometry",
            "visualization_msgs/msg/Marker",
        ] {
            assert!(types.contains(&expected), "{expected} not registered");
        }
        for unexpected in [
            "foxglove_msgs/msg/CompressedVideo",
            "nav2_msgs/msg/Costmap",
            "control_msgs/msg/JointJog",
            "apriltag_msgs/msg/AprilTagDetection",
        ] {
            assert!(
                !types.contains(&unexpected),
                "{unexpected} must not be a default bridge builtin"
            );
        }
    }
}
