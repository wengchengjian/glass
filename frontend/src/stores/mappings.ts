import { computed, shallowRef } from 'vue'
import { defineStore } from 'pinia'
import { accountsApi } from '@/api'
import type { AgentCapability, AgentOption, GameSchema, HotPick, MappingsResponse } from '@/types/api'

export interface DimOption {
  key: string
  label: string
  kind: 'num' | 'text'
}

export const useMappingsStore = defineStore('mappings', () => {
  const data = shallowRef<MappingsResponse>({
    sources: {},
    games: {},
    schemas: {},
    hot_picks: {},
    computed: {},
  })
  const loaded = shallowRef(false)
  const agentsCache = shallowRef<Record<string, AgentOption[]>>({})

  const gameNames = computed(() => {
    const names = Object.keys(data.value.games || {})
    return names.length ? names : ['Demo Game']
  })

  const sources = computed(() => data.value.sources || {})

  const gameIdLookup = computed(() => {
    const map: Record<string, string> = {}
    for (const [name, ids] of Object.entries(data.value.games || {})) {
      for (const [src, gid] of Object.entries(ids)) {
        map[`${src}:${gid}`] = name
      }
    }
    return map
  })

  function sourceName(code: string): string {
    return data.value.sources?.[code] || code
  }

  function gameName(source: string, gameId: string): string {
    return gameIdLookup.value[`${source}:${gameId}`] || `${source} ${gameId}`
  }

  function schemaFor(game: string): GameSchema {
    return (
      data.value.schemas?.[game] ||
      data.value.schemas?.['_default'] ||
      data.value.schemas?.['*'] ||
      {}
    )
  }

  function agentCapability(game: string): AgentCapability {
    // 「全部游戏」沿用通用 progression 标签，避免跨游戏视图里角色筛选整块消失。
    if (!game) {
      return {
        enabled: true,
        progression: true,
        constellation: 'level',
        refinement: 'rarity',
        c_max: 6,
        r_max: 5,
      }
    }
    return (
      schemaFor(game).agent || {
        enabled: false,
        progression: false,
        constellation: '',
        refinement: '',
        c_max: 0,
        r_max: 0,
      }
    )
  }

  function hotPicksFor(game: string): HotPick[] {
    return data.value.hot_picks?.[game] || []
  }

  function dimOptionsFor(game: string): DimOption[] {
    const schema = schemaFor(game)
    const out: DimOption[] = []
    const seen = new Set<string>()

    for (const f of schema.filters || []) {
      if (f.kind === 'toggle' || !f.key || seen.has(f.key)) continue
      seen.add(f.key)
      out.push({ key: f.key, label: f.label, kind: f.kind === 'text' ? 'text' : 'num' })
    }
    for (const d of schema.dimensions || []) {
      if (!d.key || seen.has(d.key)) continue
      seen.add(d.key)
      out.push({ key: d.key, label: d.label, kind: d.kind === 'text' ? 'text' : 'num' })
    }
    if (!seen.has('agent') && agentCapability(game).enabled) {
      out.unshift({ key: 'agent', label: 'Attribute', kind: 'text' })
    }
    return out
  }

  async function ensureLoaded(force = false): Promise<MappingsResponse> {
    if (loaded.value && !force) return data.value
    const res = await accountsApi.mappings()
    data.value = res
    loaded.value = true
    return res
  }

  async function fetchAgents(game: string): Promise<AgentOption[]> {
    const key = game || ''
    if (agentsCache.value[key]) return agentsCache.value[key]
    try {
      const res = await accountsApi.agents(key)
      const list = res.items || []
      agentsCache.value = { ...agentsCache.value, [key]: list }
      return list
    } catch {
      return []
    }
  }

  function reset(): void {
    loaded.value = false
    agentsCache.value = {}
  }

  return {
    data,
    loaded,
    gameNames,
    sources,
    sourceName,
    gameName,
    schemaFor,
    agentCapability,
    hotPicksFor,
    dimOptionsFor,
    ensureLoaded,
    fetchAgents,
    reset,
  }
})

