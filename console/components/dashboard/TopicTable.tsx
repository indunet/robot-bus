'use client'

import { useMemo, useState } from 'react'
import { type TopicInfo, fmtBytes, fmtNum, fmtRate } from '@/lib/mock-data'
import { PanelHeader } from './BrokerOverview'
import NameFilter, { nameMatches } from './NameFilter'
import TruncateTip from './TruncateTip'
import { LineChart, Line, ResponsiveContainer } from 'recharts'
import { Radio } from 'lucide-react'
import { fmtBrokerAgeLocalized, useI18n } from '@/lib/i18n'

interface Props {
  topics: TopicInfo[]
  /** Cap list height (overview split with chart). */
  maxBodyHeight?: string
  bridgedNames?: Set<string>
}

const COLS = 'grid-cols-[minmax(0,1.1fr)_minmax(0,1fr)_104px_96px_80px_64px_64px_96px]'

export default function TopicTable({ topics, maxBodyHeight, bridgedNames }: Props) {
  const { t, labelCase } = useI18n()
  const [query, setQuery] = useState('')
  const sorted = useMemo(
    () =>
      [...topics]
        .filter((topic) =>
          nameMatches(query, topic.name, topic.typeName, ...(topic.conflictTypes ?? [])),
        )
        .sort((a, b) => b.msgPerSec - a.msgPerSec),
    [topics, query],
  )
  const filtering = query.trim().length > 0
  const headers = [
    t('colTopic'),
    t('colType'),
    t('colMsgS'),
    t('colBandwidth'),
    t('colTotal'),
    t('colPub'),
    t('colSub'),
    t('colLastSeen'),
  ]

  return (
    <section className="border border-bus-border bg-bus-panel rounded-sm flex flex-col min-h-0 min-w-0 h-full">
      <PanelHeader
        icon={<Radio size={14} />}
        title={t('topicsTitle')}
        sub={
          filtering
            ? t('nameFilterHits', { n: sorted.length, total: topics.length })
            : t('topicsActive', { n: topics.length })
        }
        subClassName="text-bus-cyan"
        trailing={<NameFilter value={query} onChange={setQuery} />}
        subAfterTrailing
      />

      <div className="overflow-x-auto bus-scroll flex-1 min-h-0">
        <div className="min-w-[860px] h-full flex flex-col">
          <div className={`grid ${COLS} items-center px-3 h-8 border-b border-bus-border bg-bus-bg shrink-0`}>
            {headers.map((h, i) => (
              <span
                key={`${h}-${i}`}
                className={`font-mono text-xs text-bus-muted tracking-wider ${labelCase} ${i > 1 ? 'text-right' : ''}`}
              >
                {h}
              </span>
            ))}
          </div>

          <div
            className="overflow-y-auto bus-scroll"
            style={maxBodyHeight ? { maxHeight: maxBodyHeight } : undefined}
          >
            {sorted.length === 0 ? (
              <div className="flex items-center justify-center h-14 text-bus-muted font-mono text-xs">
                {filtering ? t('nameFilterEmpty') : '—'}
              </div>
            ) : (
              sorted.map((topic) => (
                <TopicRow key={topic.name} topic={topic} bridged={bridgedNames?.has(topic.name) ?? false} />
              ))
            )}
          </div>
        </div>
      </div>
    </section>
  )
}

function TopicRow({ topic, bridged }: { topic: TopicInfo; bridged: boolean }) {
  const { t } = useI18n()
  const quiet = topic.status !== 'active'
  const isHot = !quiet && topic.msgPerSec > 80
  const dot =
    topic.status === 'active' ? 'bg-bus-green pulse-green' :
    topic.status === 'idle' ? 'bg-bus-muted' :
    'bg-bus-amber'
  const statusLabel =
    topic.status === 'active' ? t('topicStatusActive') :
    topic.status === 'no_publisher' ? t('topicStatusNoPublisher') :
    topic.status === 'orphan' ? t('topicStatusOrphan') :
    t('topicStatusIdle')

  const sparkData = topic.sparkline.map((v, i) => ({ i, v }))

  const rateColor = quiet ? 'text-bus-muted' : isHot ? 'text-bus-amber' : 'text-bus-cyan'
  const sparkColor = quiet ? '#2a2f35' : isHot ? '#f59e0b' : '#00d4ff'

  return (
    <div
      className={`grid ${COLS} items-center px-3 h-9 border-b border-[#1f2428] transition-colors cursor-default hover:bg-[#1f2428]`}
    >
      <div className="flex items-center gap-2 min-w-0">
        <span title={statusLabel} className={`w-2 h-2 rounded-full shrink-0 ${dot}`} />
        <TruncateTip
          text={topic.name}
          className={`font-mono text-[13px] font-medium ${quiet ? 'text-bus-muted' : 'text-bus-text'}`}
        />
        {bridged ? (
          <span className="font-mono text-[9px] tracking-wider text-bus-cyan border border-bus-cyan/40 px-1 py-px rounded-sm shrink-0">
            {t('bridgedMark')}
          </span>
        ) : null}
      </div>

      <div className="flex items-center gap-1 min-w-0">
        <TruncateTip
          text={topic.typeName || undefined}
          className="flex-1 font-mono text-[12px] text-[#6b8294]"
        />
        {topic.conflictTypes && topic.conflictTypes.length > 0 ? (
          <span
            title={t('topicTypeConflict', { types: topic.conflictTypes.join(', ') })}
            className="font-mono text-[9px] tracking-wider text-bus-amber border border-bus-amber/50 px-1 py-px rounded-sm shrink-0"
          >
            {t('typeConflictMark')}
          </span>
        ) : null}
      </div>

      <div className="flex items-center justify-end gap-1.5">
        <div className="w-12 h-5">
          <ResponsiveContainer width="100%" height="100%">
            <LineChart data={sparkData}>
              <Line
                type="monotone"
                dataKey="v"
                stroke={sparkColor}
                strokeWidth={1.5}
                dot={false}
                isAnimationActive={false}
              />
            </LineChart>
          </ResponsiveContainer>
        </div>
        <span className={`font-mono text-[13px] tabular-nums ${rateColor} w-10 text-right`}>
          {fmtRate(topic.msgPerSec)}
        </span>
      </div>

      <span className="font-mono text-[13px] text-bus-text tabular-nums text-right">
        {quiet ? '—' : `${fmtBytes(topic.bytesPerSec)}/s`}
      </span>

      <span className="font-mono text-[13px] text-bus-muted tabular-nums text-right">
        {fmtNum(topic.totalMsgs)}
      </span>

      <span className="font-mono text-[13px] text-bus-muted tabular-nums text-right">
        {topic.publishers}
      </span>

      <span className="font-mono text-[13px] text-bus-muted tabular-nums text-right">
        {topic.subscribers}
      </span>

      <span className={`font-mono text-[13px] tabular-nums text-right ${quiet ? 'text-bus-amber' : 'text-bus-muted'}`}>
        {fmtBrokerAgeLocalized(topic.ageMs, topic.lastSeen > 0, t)}
      </span>
    </div>
  )
}
