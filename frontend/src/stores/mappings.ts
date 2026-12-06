import { computed, shallowRef } from 'vue'
import { defineStore } from 'pinia'
import { clusterApi } from '@/api'
import type { MappingsResponse } from '@/types/api'

export const useMappingsStore = defineStore('mappings', () => {
  const data = shallowRef<MappingsResponse>({
    sources: {},
    games: {},
    schemas: {},
    computed: {},
  })
  const loaded = shallowRef(false)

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

  async function ensureLoaded(force = false): Promise<MappingsResponse> {
    if (loaded.value && !force) return data.value
    const res = await clusterApi.mappings()
    data.value = res
    loaded.value = true
    return res
  }

  function reset(): void {
    loaded.value = false
  }

  return {
    data,
    loaded,
    gameNames,
    sources,
    sourceName,
    gameName,
    ensureLoaded,
    reset,
  }
})
