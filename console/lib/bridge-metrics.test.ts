import assert from 'node:assert/strict'
import { describe, it } from 'node:test'
import {
  BRIDGE_TTL_MS,
  findBridgeConflicts,
  nextRouteRate,
  takeConflictEvents,
  type CountedRoute,
} from './bridge-metrics.ts'

function route(partial: Partial<CountedRoute> & Pick<CountedRoute, 'bridgeId' | 'direction' | 'busName'>): CountedRoute {
  return {
    bridgeName: partial.bridgeId,
    kind: 'topic',
    rosName: partial.busName,
    rx: 0,
    tx: 0,
    ...partial,
  }
}

describe('nextRouteRate', () => {
  it('starts at zero and then uses the snapshot interval', () => {
    const first = nextRouteRate(undefined, 10, 8, 1_000)
    assert.equal(first.rxPerSec, 0)
    assert.equal(first.txPerSec, 0)
    const second = nextRouteRate(first.sample, 30, 24, 2_000)
    assert.equal(second.rxPerSec, 20)
    assert.equal(second.txPerSec, 16)
  })

  it('drops the rate when the gap exceeds the bridge TTL or a counter rewinds', () => {
    const prev = { rx: 10, tx: 10, at: 1_000 }
    const gap = nextRouteRate(prev, 40, 40, 1_000 + BRIDGE_TTL_MS + 1)
    assert.equal(gap.rxPerSec, 0)
    assert.equal(gap.txPerSec, 0)
    const rewind = nextRouteRate(prev, 9, 10, 2_000)
    assert.equal(rewind.rxPerSec, 0)
    assert.equal(rewind.txPerSec, 0)
  })
})

describe('findBridgeConflicts', () => {
  it('warns once for a cross-bridge loop, multi-writer, and opposite ROS names', () => {
    const bridges = [
      {
        bridgeId: 'a',
        bridgeName: 'alpha',
        routes: [route({ bridgeId: 'a', bridgeName: 'alpha', direction: 'ros→bus', busName: '/x', rosName: '/x' })],
      },
      {
        bridgeId: 'b',
        bridgeName: 'beta',
        routes: [
          route({ bridgeId: 'b', bridgeName: 'beta', direction: 'bus→ros', busName: '/x', rosName: '/x' }),
        ],
      },
      {
        bridgeId: 'c',
        bridgeName: 'gamma',
        routes: [route({ bridgeId: 'c', bridgeName: 'gamma', direction: 'ros→bus', busName: '/y', rosName: '/cmd' })],
      },
      {
        bridgeId: 'd',
        bridgeName: 'delta',
        routes: [route({ bridgeId: 'd', bridgeName: 'delta', direction: 'ros→bus', busName: '/y', rosName: '/other' })],
      },
    ]
    const conflicts = findBridgeConflicts(bridges)
    const keys = conflicts.map((conflict) => conflict.key).sort()
    assert.deepEqual(keys, ['loop:bus:/x', 'loop:ros:/x', 'writers:bus:/y'])
    const active = new Set<string>()
    const first = takeConflictEvents(active, conflicts, 5_000)
    assert.equal(first.length, 3)
    assert.equal(takeConflictEvents(active, conflicts, 6_000).length, 0)
    const cleared = takeConflictEvents(active, [], 7_000)
    assert.equal(cleared.length, 0)
    const again = takeConflictEvents(active, conflicts, 8_000)
    assert.equal(again.length, 3)
  })

  it('ignores two directions inside one bridge and still counts a disabled lazy route', () => {
    const same = findBridgeConflicts([
      {
        bridgeId: 'a',
        bridgeName: 'alpha',
        routes: [
          route({ bridgeId: 'a', direction: 'ros→bus', busName: '/x', rosName: '/x' }),
          route({ bridgeId: 'a', direction: 'bus→ros', busName: '/x', rosName: '/x' }),
        ],
      },
    ])
    assert.deepEqual(same, [])
    const lazy = findBridgeConflicts([
      {
        bridgeId: 'a',
        bridgeName: 'alpha',
        routes: [route({ bridgeId: 'a', direction: 'ros→bus', busName: '/x', rosName: '/cam' })],
      },
      {
        bridgeId: 'b',
        bridgeName: 'beta',
        routes: [route({ bridgeId: 'b', direction: 'bus→ros', busName: '/x', rosName: '/cam' })],
      },
    ])
    assert.equal(lazy.length, 2)
    assert.ok(lazy.some((conflict) => conflict.key === 'loop:bus:/x'))
    assert.ok(lazy.some((conflict) => conflict.key === 'loop:ros:/cam'))
  })
})
