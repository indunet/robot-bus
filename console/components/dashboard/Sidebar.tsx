'use client'

import {
  LayoutDashboard,
  Radio,
  ScrollText,
  Cpu,
  Zap,
  Network,
  BookOpen,
  ArrowLeftRight,
} from 'lucide-react'
import { useI18n } from '@/lib/i18n'

export type Tab =
  | 'overview'
  | 'topics'
  | 'bridges'
  | 'services'
  | 'actions'
  | 'logs'
  | 'topology'
  | 'docs'

interface Props {
  active: Tab
  onSelect: (tab: Tab) => void
  /** When false, the DOCS button is hidden (`--no-docs`). Default true. */
  docsEnabled?: boolean
}

export default function Sidebar({
  active,
  onSelect,
  docsEnabled = true,
}: Props) {
  const { t } = useI18n()

  const items: { id: Tab; label: string; short: string; icon: React.ReactNode }[] = [
    { id: 'overview', label: t('navOverview'), short: t('navOverviewShort'), icon: <LayoutDashboard size={16} /> },
    { id: 'topology', label: t('navTopology'), short: t('navTopologyShort'), icon: <Network size={16} /> },
    { id: 'topics', label: t('navTopics'), short: t('navTopicsShort'), icon: <Radio size={16} /> },
    { id: 'services', label: t('navServices'), short: t('navServicesShort'), icon: <Cpu size={16} /> },
    { id: 'actions', label: t('navActions'), short: t('navActionsShort'), icon: <Zap size={16} /> },
    { id: 'logs', label: t('navEvents'), short: t('navEventsShort'), icon: <ScrollText size={16} /> },
    { id: 'bridges', label: t('navBridge'), short: t('navBridgeShort'), icon: <ArrowLeftRight size={16} /> },
  ]

  const navButtonClass = (isActive: boolean) =>
    `w-12 h-12 flex flex-col items-center justify-center gap-0.5 rounded transition-colors group ${
      isActive
        ? 'bg-bus-cyan/15 text-bus-cyan'
        : 'text-bus-muted hover:text-bus-text hover:bg-bus-panel'
    }`

  return (
    <aside className="w-16 bg-[#0e1012] border-r border-bus-border flex flex-col items-center py-3 gap-1.5 shrink-0">
      {items.map((item) => (
        <button
          key={item.id}
          onClick={() => onSelect(item.id)}
          title={item.label}
          className={navButtonClass(active === item.id)}
        >
          {item.icon}
          <span className="font-mono text-[9px] tracking-widest">{item.short}</span>
        </button>
      ))}
      {docsEnabled && (
        <div className="mt-auto flex flex-col items-center gap-1.5 pt-1.5">
          <div className="w-8 border-t border-bus-border" />
          <button
            type="button"
            onClick={() => onSelect('docs')}
            title={t('navDocs')}
            className={navButtonClass(active === 'docs')}
          >
            <BookOpen size={16} />
            <span className="font-mono text-[9px] tracking-widest">{t('navDocsShort')}</span>
          </button>
        </div>
      )}
    </aside>
  )
}
