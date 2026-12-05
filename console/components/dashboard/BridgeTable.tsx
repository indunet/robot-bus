'use client'

import { useMemo, useState } from 'react'
import { type BridgeInfo, type BridgeRouteInfo, fmtNum, fmtRate } from '@/lib/mock-data'
import { PanelHeader } from './BrokerOverview'
import NameFilter, { nameMatches } from './NameFilter'
import TruncateTip from './TruncateTip'
import { ArrowLeftRight } from 'lucide-react'
import { useI18n } from '@/lib/i18n'

interface Props {
  bridges: BridgeInfo[]
  maxBodyHeight?: string
}

const COLS =
  'grid-cols-[72px_88px_minmax(0,1fr)_minmax(0,1fr)_minmax(0,0.9fr)_minmax(0,1.1fr)_96px_88px_88px]'

export default function BridgeTable({ bridges, maxBodyHeight }: Props) {
  const { t, labelCase } = useI18n()
  const [query, setQuery] = useState('')
  const rows = useMemo(() => {
    const out: { bridge: string; route: BridgeRouteInfo; key: string }[] = []
    for (const bridge of bridges) {
      for (const route of bridge.routes) {
        if (
          !nameMatches(
            query,
            route.rosName,
            route.busName,
            route.typeName,
            bridge.bridgeName,
          )
        ) {
          continue
        }
        out.push({
          bridge: bridge.bridgeName,
          route,
          key: `${bridge.bridgeId}:${route.kind}:${route.direction}:${route.rosName}:${route.busName}`,
        })
      }
    }
    return out
  }, [bridges, query])
  const filtering = query.trim().length > 0
  const headers = [
    t('colKind'),
    t('colDirection'),
    t('colRos'),
    t('colBus'),
    t('colType'),
    t('colQos'),
    t('colRxTx'),
    t('bridgeErrorCount'),
    t('bridgeState'),
  ]

  return (
    <section className="border border-bus-border bg-bus-panel rounded-sm flex flex-col min-h-0 min-w-0 h-full">
      <PanelHeader
        icon={<ArrowLeftRight size={14} />}
        title={t('bridgesTitle')}
        sub={
          filtering
            ? t('nameFilterHits', { n: rows.length, total: bridges.reduce((n, b) => n + b.routes.length, 0) })
            : t('bridgesActive', { n: bridges.length, r: rows.length })
        }
        subClassName="text-bus-cyan"
        trailing={<NameFilter value={query} onChange={setQuery} />}
      />

      <div className="overflow-x-auto bus-scroll flex-1 min-h-0">
        <div className="min-w-[1104px] h-full flex flex-col">
          <div className={`grid ${COLS} items-center px-3 h-8 border-b border-bus-border bg-bus-bg shrink-0`}>
            {headers.map((h, i) => (
              <span
                key={`${h}-${i}`}
                className={`font-mono text-xs text-bus-muted tracking-wider ${labelCase} ${i > 5 ? 'text-right' : ''}`}
              >
                {h}
              </span>
            ))}
          </div>
          <div
            className="overflow-y-auto bus-scroll"
            style={maxBodyHeight ? { maxHeight: maxBodyHeight } : undefined}
          >
            {rows.length === 0 ? (
              <div className="flex items-center justify-center h-14 text-bus-muted font-mono text-xs">
                {filtering ? t('nameFilterEmpty') : t('bridgesEmpty')}
              </div>
            ) : (
              rows.map((row) => <BridgeRow key={row.key} bridge={row.bridge} route={row.route} />)
            )}
          </div>
        </div>
      </div>
    </section>
  )
}

function BridgeRow({ bridge, route }: { bridge: string; route: BridgeRouteInfo }) {
  const { t } = useI18n()
  const drops = route.convertFail + route.decodeFail + route.publishFail
  const rpc = route.kind === 'service' || route.kind === 'action'
  const errorCount = rpc ? route.failures : drops
  const active = Math.max(0, route.calls - route.tx - route.failures - route.cancelled)
  const statuses: Record<string, string> = {
    succeeded: t('bridgeSucceeded'), failed: t('bridgeFailed'), aborted: t('bridgeAborted'),
    timeout: t('bridgeTimeout'), cancelled: t('bridgeCancelled'), rejected: t('bridgeRejected'),
  }
  const state = rpc
    ? active > 0 ? t('bridgeRunning') : statuses[route.lastStatus] || t('bridgePending')
    : route.idle ? t(route.lastRxMs > 0 ? 'bridgeStalled' : 'bridgeIdle')
      : route.lazy && !route.enabled ? t('bridgeLazy') : '—'
  const alert = route.idle || errorCount > 0 || route.conflict
  const rowClass = alert ? 'bg-bus-amber/5' : ''

  return (
    <div className={`border-b border-bus-border ${rowClass}`}>
      <div
        className={`grid ${COLS} items-center px-3 h-11 transition-colors cursor-default hover:bg-[#1f2428]`}
      >
        <span className="font-mono text-[12px] text-bus-muted truncate">{route.kind}</span>
        <span className="font-mono text-[12px] text-bus-cyan truncate">{route.direction}</span>
        <TruncateTip text={route.rosName} className="font-mono text-[13px] text-bus-text" />
        <TruncateTip text={route.busName} className="font-mono text-[13px] text-bus-text" />
        <TruncateTip
          text={route.typeName || undefined}
          className="font-mono text-[12px] text-[#6b8294]"
        />
        <TruncateTip
          text={`ros=${route.rosQos} bus=${route.busQos}`}
          className="font-mono text-[11px] text-bus-muted"
        />
        <span
          title={rpc ? t('bridgeRpcTraffic') : t('bridgeRxTxHint')}
          className="font-mono text-[13px] text-bus-text tabular-nums text-right leading-tight"
        >
          <span className="block">{fmtNum(rpc ? route.calls : route.rx)}/{fmtNum(route.tx)}</span>
          {!rpc && (
            <span className="block text-[10px] text-bus-muted">
              {fmtRate(route.rxPerSec)}/{fmtRate(route.txPerSec)}
            </span>
          )}
        </span>
        <span
          className={`font-mono text-[13px] tabular-nums text-right ${errorCount > 0 ? 'text-bus-amber' : 'text-bus-muted'}`}
        >
          {errorCount > 0 ? fmtNum(errorCount) : '—'}
        </span>
        <span
          className={`font-mono text-[11px] text-right ${route.idle ? 'text-bus-amber' : 'text-bus-muted'}`}
          title={bridge}
        >
          {state}
        </span>
      </div>
      {rpc && (
        <div className="px-3 pb-2 text-xs text-bus-muted" title={t('bridgeRpcTraffic')}>
          {bridge} · {t('bridgeRpcCounts', {
            calls: fmtNum(route.calls), success: fmtNum(route.tx), active: fmtNum(active),
            failures: fmtNum(route.failures), timeouts: fmtNum(route.timeouts),
            rejected: fmtNum(route.rejected), cancelled: fmtNum(route.cancelled),
          })}
        </div>
      )}
      {rpc && route.lastError && (
        <div className="px-3 pb-2 text-xs text-bus-amber break-words whitespace-normal">
          {t('bridgeLastError')}: {route.lastError}
        </div>
      )}
    </div>
  )
}
