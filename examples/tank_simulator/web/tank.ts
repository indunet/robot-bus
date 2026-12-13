export const CMD_VEL_TOPIC = '/tank/cmd_vel'
export const POSE_TOPIC = '/tank/pose'
export const POINT_NAV_ACTION = '/tank/point_navigation'
export const MULTI_WAYPOINT_NAV_ACTION = '/tank/multi_waypoint_navigation'
export const RESET_SERVICE = '/tank/reset'
/** World extents shared with the standalone `tank` (meters / arbitrary units). */
export const WORLD_SIZE = 11
/** Home pose used by `/tank/reset` (world center). */
export const HOME_POSE: { x: number; y: number; theta: number } = {
  x: WORLD_SIZE / 2,
  y: WORLD_SIZE / 2,
  theta: 0,
}
