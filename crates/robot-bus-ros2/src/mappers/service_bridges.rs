//! Builtin [`TypedServiceMapper`] codecs (Trigger / SetBool): rclrs vendor IDL ↔ bus prost.

use crate::mapper::TypedServiceMapper;
use crate::vendor::std_srvs::srv as ros_srv;
use robot_bus::errors::Result;
use robot_bus::std_srvs::srv::v1::{
    SetBoolRequest as BusSetBoolRequest, SetBoolResponse as BusSetBoolResponse,
    TriggerRequest as BusTriggerRequest, TriggerResponse as BusTriggerResponse,
};

/// Builtin codec for `std_srvs/srv/Trigger`.
#[derive(Clone, Copy, Debug, Default)]
pub struct TriggerServiceMapper;

/// Builtin codec for `std_srvs/srv/SetBool`.
#[derive(Clone, Copy, Debug, Default)]
pub struct SetBoolServiceMapper;

impl TypedServiceMapper for TriggerServiceMapper {
    type Ros = ros_srv::Trigger;
    type BusReq = BusTriggerRequest;
    type BusResp = BusTriggerResponse;

    fn type_name(&self) -> &str {
        "std_srvs/srv/Trigger"
    }

    fn ros_req_to_bus(&self, _req: &ros_srv::Trigger_Request) -> Result<BusTriggerRequest> {
        Ok(BusTriggerRequest {})
    }

    fn bus_req_to_ros(&self, _req: &BusTriggerRequest) -> Result<ros_srv::Trigger_Request> {
        Ok(ros_srv::Trigger_Request {
            structure_needs_at_least_one_member: 0,
        })
    }

    fn ros_resp_to_bus(&self, resp: &ros_srv::Trigger_Response) -> Result<BusTriggerResponse> {
        Ok(BusTriggerResponse {
            success: resp.success,
            message: resp.message.clone(),
        })
    }

    fn bus_resp_to_ros(&self, resp: &BusTriggerResponse) -> Result<ros_srv::Trigger_Response> {
        Ok(ros_srv::Trigger_Response {
            success: resp.success,
            message: resp.message.clone(),
        })
    }

    fn error_response(&self, message: &str) -> Option<ros_srv::Trigger_Response> {
        Some(ros_srv::Trigger_Response {
            success: false,
            message: message.into(),
        })
    }
}

impl TypedServiceMapper for SetBoolServiceMapper {
    type Ros = ros_srv::SetBool;
    type BusReq = BusSetBoolRequest;
    type BusResp = BusSetBoolResponse;

    fn type_name(&self) -> &str {
        "std_srvs/srv/SetBool"
    }

    fn ros_req_to_bus(&self, req: &ros_srv::SetBool_Request) -> Result<BusSetBoolRequest> {
        Ok(BusSetBoolRequest { data: req.data })
    }

    fn bus_req_to_ros(&self, req: &BusSetBoolRequest) -> Result<ros_srv::SetBool_Request> {
        Ok(ros_srv::SetBool_Request { data: req.data })
    }

    fn ros_resp_to_bus(&self, resp: &ros_srv::SetBool_Response) -> Result<BusSetBoolResponse> {
        Ok(BusSetBoolResponse {
            success: resp.success,
            message: resp.message.clone(),
        })
    }

    fn bus_resp_to_ros(&self, resp: &BusSetBoolResponse) -> Result<ros_srv::SetBool_Response> {
        Ok(ros_srv::SetBool_Response {
            success: resp.success,
            message: resp.message.clone(),
        })
    }

    fn error_response(&self, message: &str) -> Option<ros_srv::SetBool_Response> {
        Some(ros_srv::SetBool_Response {
            success: false,
            message: message.into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trigger_roundtrip_fields() {
        let ros = ros_srv::Trigger_Response {
            success: true,
            message: "ok".into(),
        };
        let bus = TriggerServiceMapper.ros_resp_to_bus(&ros).unwrap();
        assert!(bus.success);
        assert_eq!(bus.message, "ok");
        let back = TriggerServiceMapper.bus_resp_to_ros(&bus).unwrap();
        assert!(back.success);
        assert_eq!(back.message, "ok");
    }

    #[test]
    fn set_bool_roundtrip_fields() {
        let ros_req = ros_srv::SetBool_Request { data: true };
        let bus = SetBoolServiceMapper.ros_req_to_bus(&ros_req).unwrap();
        assert!(bus.data);
        assert!(SetBoolServiceMapper.bus_req_to_ros(&bus).unwrap().data);

        let ros_resp = ros_srv::SetBool_Response {
            success: false,
            message: "no".into(),
        };
        let bus_resp = SetBoolServiceMapper.ros_resp_to_bus(&ros_resp).unwrap();
        assert!(!bus_resp.success);
        assert_eq!(bus_resp.message, "no");
    }
}
