/** Rate and cross-bridge conflict helpers for merged BridgeSnapshots. */

export const BRIDGE_TTL_MS = 3000

export interface RateSample {
  rx: number
  tx: number
  at: number
}

export interface RouteIdentity {
  bridgeId: string
  kind: string
  direction: string
  rosName: string
  busName: string
}

export interface CountedRoute extends RouteIdentity {
  bridgeName: string
  rx: number
  tx: number
}

export interface BridgeConflict {
  key: string
  message: string
  routes: RouteIdentity[]
}

export interface ConflictEvent {
  id: string
  ts: number
  level: 'WARN'
  source: string
  message: string
}

const ROS_TO_BUS = 'ros→bus'
const BUS_TO_ROS = 'bus→ros'

export function routeSampleKey(route: RouteIdentity): string {
  return `${route.bridgeId}\0${route.kind}\0${route.direction}\0${route.rosName}\0${route.busName}`
}

/** msg/s from two cumulative snapshots. First sample, a gap past the bridge TTL, or a counter rewind is 0. */
export function nextRouteRate(
  prev: RateSample | undefined,
  rx: number,
  tx: number,
  now: number,
): { rxPerSec: number; txPerSec: number; sample: RateSample } {
  const sample = { rx, tx, at: now }
  if (!prev) return { rxPerSec: 0, txPerSec: 0, sample }
  const dtMs = now - prev.at
  const drx = rx - prev.rx
  const dtx = tx - prev.tx
  if (dtMs <= 0 || dtMs > BRIDGE_TTL_MS || drx < 0 || dtx < 0) {
    return { rxPerSec: 0, txPerSec: 0, sample }
  }
  const dt = dtMs / 1000
  return { rxPerSec: drx / dt, txPerSec: dtx / dt, sample }
}

function topicRoutes(
  bridges: { bridgeId: string; bridgeName: string; routes: CountedRoute[] }[],
): CountedRoute[] {
  const out: CountedRoute[] = []
  for (const bridge of bridges) {
    for (const route of bridge.routes) {
      if (route.kind !== 'topic') continue
      out.push({
        ...route,
        bridgeId: bridge.bridgeId,
        bridgeName: bridge.bridgeName,
      })
    }
  }
  return out
}

function groupBy(routes: CountedRoute[], nameOf: (route: CountedRoute) => string): Map<string, CountedRoute[]> {
  const groups = new Map<string, CountedRoute[]>()
  for (const route of routes) {
    const name = nameOf(route)
    const rows = groups.get(name)
    if (rows) rows.push(route)
    else groups.set(name, [route])
  }
  return groups
}

function crossesBridges(left: CountedRoute[], right: CountedRoute[]): boolean {
  return left.some((a) => right.some((b) => a.bridgeId !== b.bridgeId))
}

function bridgeNames(routes: CountedRoute[]): string {
  return [...new Set(routes.map((route) => route.bridgeName || route.bridgeId))].join(', ')
}

function identity(route: CountedRoute): RouteIdentity {
  return {
    bridgeId: route.bridgeId,
    kind: route.kind,
    direction: route.direction,
    rosName: route.rosName,
    busName: route.busName,
  }
}

export function findBridgeConflicts(
  bridges: { bridgeId: string; bridgeName: string; routes: CountedRoute[] }[],
): BridgeConflict[] {
  const topics = topicRoutes(bridges)
  const conflicts: BridgeConflict[] = []
  for (const [bus, rows] of groupBy(topics, (route) => route.busName)) {
    const writers = rows.filter((route) => route.direction === ROS_TO_BUS)
    const readers = rows.filter((route) => route.direction === BUS_TO_ROS)
    if (crossesBridges(writers, readers)) {
      const involved = [...writers, ...readers]
      conflicts.push({
        key: `loop:bus:${bus}`,
        message: `bus topic '${bus}' is bridged in both directions by ${bridgeNames(involved)} (feedback loop)`,
        routes: involved.map(identity),
      })
    }
    const writerBridges = new Set(writers.map((route) => route.bridgeId))
    if (writerBridges.size >= 2) {
      conflicts.push({
        key: `writers:bus:${bus}`,
        message: `bus topic '${bus}' is written by multiple bridges (${bridgeNames(writers)})`,
        routes: writers.map(identity),
      })
    }
  }
  for (const [ros, rows] of groupBy(topics, (route) => route.rosName)) {
    const toBus = rows.filter((route) => route.direction === ROS_TO_BUS)
    const toRos = rows.filter((route) => route.direction === BUS_TO_ROS)
    if (crossesBridges(toBus, toRos)) {
      const involved = [...toBus, ...toRos]
      conflicts.push({
        key: `loop:ros:${ros}`,
        message: `ROS topic '${ros}' is bridged in both directions by ${bridgeNames(involved)} (feedback loop)`,
        routes: involved.map(identity),
      })
    }
  }
  return conflicts
}

/** Emit a WARN the first time a conflict key appears. Keys that disappear are armed again. */
export function takeConflictEvents(
  active: Set<string>,
  conflicts: BridgeConflict[],
  now: number,
): ConflictEvent[] {
  const events: ConflictEvent[] = []
  const next = new Set<string>()
  for (const conflict of conflicts) {
    next.add(conflict.key)
    if (active.has(conflict.key)) continue
    events.push({
      id: `bridge-conflict-${conflict.key}-${now}`,
      ts: now,
      level: 'WARN',
      source: 'console/bridges',
      message: conflict.message,
    })
  }
  active.clear()
  for (const key of next) active.add(key)
  return events
}

export function conflictRouteKeys(conflicts: BridgeConflict[]): Set<string> {
  const keys = new Set<string>()
  for (const conflict of conflicts) {
    for (const route of conflict.routes) keys.add(routeSampleKey(route))
  }
  return keys
}
