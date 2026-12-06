/**
 * Simplified world landmass polygons ([lon, lat]) and city coordinate registry
 * for the interactive orthographic/isometric 3D crawler globe.
 */

export type LonLat = [number, number]

export interface CityPoint {
  id: string
  name: string
  en: string
  lon: number
  lat: number
}

// Accurate simplified landmass polygons (degree lon/lat) focused on crisp silhouettes
// across Asia / China / Europe / Americas / Africa / Oceania.
export const WORLD_POLYGONS: ReadonlyArray<ReadonlyArray<LonLat>> = [
  // Eurasia mainland (detailed East Asia / China / SEA / India / Europe coastline)
  [
    [-9, 37], [-9, 43], [-2, 43], [-5, 48], [2, 51], [6, 53], [9, 55], [10, 58],
    [5, 61], [10, 64], [18, 69], [28, 71], [40, 67], [58, 70], [72, 73], [95, 76],
    [115, 73], [136, 71], [162, 69], [178, 66], [172, 61], [162, 56], [156, 51],
    [142, 54], [140, 48], [135, 44], [131, 42.5], [129, 35.2], [126.5, 35], [126, 38],
    [124, 39.8], [122, 39], [121.5, 40.8], [119.5, 39.8], [117.8, 39], [119, 37.8],
    [122.5, 37.3], [120.4, 36], [119.3, 34.5], [121.8, 31.8], [121.9, 30.8], [122.2, 29.8],
    [121.4, 28.4], [120.6, 27.2], [119.6, 26], [118.2, 24.5], [116.7, 23.3], [114.2, 22.3],
    [113.5, 22], [111.5, 21.5], [110.2, 20.3], [108.4, 21.5], [106.8, 20.8], [106, 18],
    [108.5, 16], [109.2, 12.2], [106.5, 9.8], [104.5, 10.5], [101, 13.4], [100, 10],
    [103.8, 1.3], [101.2, 3], [99.6, 6.5], [98.2, 10], [97.4, 16.2], [94.5, 16],
    [92, 21], [89, 22], [86.5, 20], [80.2, 13], [77.5, 8], [74.8, 13], [72.8, 19],
    [69, 22.5], [66.8, 24.8], [62, 25.2], [56.5, 26.5], [50, 29.5], [56, 22],
    [52, 16], [44, 12.6], [39, 21], [35, 29.5], [32.5, 31.3], [36, 36], [27, 37],
    [26, 40], [23, 38], [20, 40], [14, 45.5], [16, 40], [12, 42], [9, 44], [5, 43.3],
    [0, 39], [-5.5, 36], [-9, 37],
  ],
  // Japan (Honshu + Kyushu + Hokkaido simplified)
  [
    [130.2, 31.2], [131.5, 33.5], [135.5, 34.4], [139.8, 35.4], [141, 38],
    [141.5, 41.2], [145, 43.5], [141.8, 45.2], [139.8, 42], [139.5, 39.5],
    [136.8, 37], [133, 35.5], [130, 33.5], [130.2, 31.2],
  ],
  // Taiwan
  [
    [120.2, 22], [121.6, 22.6], [121.9, 25.2], [120.8, 24.8], [120.1, 23], [120.2, 22],
  ],
  // Hainan
  [
    [108.8, 18.4], [110.5, 18.6], [111, 19.9], [109.6, 20], [108.6, 19.2], [108.8, 18.4],
  ],
  // Philippines
  [
    [120, 14.5], [122.4, 18.2], [123.5, 13.5], [126, 7.5], [122, 6.8], [120, 14.5],
  ],
  // Borneo / Maritime SEA
  [
    [109.2, 1.5], [115, 6.5], [118.8, 5], [117.5, -3.5], [111.5, -3], [109.2, 1.5],
  ],
  // Sumatra & Java
  [
    [95.5, 5.5], [104, -1.5], [105.8, -5.8], [114, -8.4], [111, -7.8], [102, -3.8], [95.5, 5.5],
  ],
  // UK & Ireland
  [
    [-5.5, 50.1], [1.6, 51.3], [0, 53.5], [-1.8, 55.8], [-3.2, 58.6], [-5.5, 57.5],
    [-4.8, 54.5], [-5.2, 51.7], [-5.5, 50.1],
  ],
  // Africa
  [
    [-17, 15], [-13, 28], [-6, 35.8], [10, 37], [15, 32], [25, 32], [32.5, 31],
    [38, 21], [43, 12], [51, 11.5], [41, -1], [40, -11], [35, -24], [28, -33],
    [18.5, -34.4], [14, -22], [12, -6], [9, 4], [2, 6], [-8, 5], [-16, 11], [-17, 15],
  ],
  // Australia
  [
    [114, -22], [122, -17], [131, -12], [136, -12], [142, -11], [146, -18],
    [153, -27], [150, -37], [141, -38], [135, -34], [128, -32], [115, -34], [114, -22],
  ],
  // North America
  [
    [-166, 65], [-140, 70], [-115, 69], [-92, 63], [-80, 62], [-64, 58], [-55, 50],
    [-66, 44], [-71, 41], [-75, 35], [-81, 25], [-83, 30], [-90, 29], [-97, 26],
    [-96, 19], [-87, 21], [-83, 10], [-78, 8], [-85, 11], [-93, 15], [-105, 20],
    [-112, 31], [-117, 32.5], [-122.5, 38], [-124.5, 48], [-136, 58], [-152, 60], [-166, 65],
  ],
  // Greenland
  [
    [-44, 60], [-22, 70], [-18, 81], [-52, 82], [-72, 77], [-54, 68], [-44, 60],
  ],
  // South America
  [
    [-78, 9], [-62, 10], [-50, 1], [-35, -6], [-38, -15], [-43, -23], [-53, -34],
    [-65, -42], [-68, -54], [-74, -52], [-72, -36], [-71, -18], [-81, -5], [-78, 9],
  ],
]

// China mainland inner silhouette for subtle deeper accent shading when active
export const CHINA_HIGHLIGHT_POLYGON: ReadonlyArray<LonLat> = [
  [75, 39], [80, 44], [87, 49], [96, 44], [105, 42], [112, 44], [120, 50], [126, 53],
  [134, 48], [131, 43], [124, 40], [121.5, 40.8], [119.5, 39.8], [117.8, 39],
  [122.5, 37.3], [120.4, 36], [119.3, 34.5], [121.8, 31.8], [122.2, 29.8],
  [120.6, 27.2], [118.2, 24.5], [114.2, 22.3], [110.2, 20.3], [108.4, 21.5],
  [104, 22.5], [100, 21.5], [97.5, 24.5], [97, 28], [92, 27.5], [86, 28],
  [79, 31], [74, 36], [75, 39],
]

// Real IP Execution Node Cities (Green — well-spaced coastal & northern hubs)
export const REAL_NODE_CITIES: ReadonlyArray<CityPoint> = [
  { id: 'hk', name: '香港', en: 'Hong Kong', lon: 115.2, lat: 21.4 },
  { id: 'sh', name: '上海', en: 'Shanghai', lon: 122.4, lat: 31.4 },
  { id: 'bj', name: '北京', en: 'Beijing', lon: 116.4, lat: 41.2 },
  { id: 'sg', name: '新加坡', en: 'Singapore', lon: 103.82, lat: 1.35 },
  { id: 'tokyo', name: '东京', en: 'Tokyo', lon: 139.69, lat: 35.69 },
]

// Active Proxy IP Egress Hubs (Blue — strictly well-spaced >= 5° from all other cities)
export const PROXY_POOL_CITIES: ReadonlyArray<CityPoint> = [
  { id: 'wh', name: '武汉', en: 'Wuhan', lon: 113.5, lat: 30.2 },
  { id: 'xa', name: '西安', en: 'Xi’an', lon: 108.5, lat: 35.8 },
  { id: 'qd', name: '青岛', en: 'Qingdao', lon: 121.6, lat: 37.2 },
  { id: 'km', name: '昆明', en: 'Kunming', lon: 103.2, lat: 24.4 },
  { id: 'sy', name: '沈阳', en: 'Shenyang', lon: 124.2, lat: 42.6 },
]

// Target Crawl Website Server Cities (Warm Amber — distinct non-overlapping hubs)
export const TARGET_SITE_CITIES: Record<
  string,
  CityPoint & { source: string; siteLabel: string; domain: string }
> = {
  'demo-market': {
    id: 'target-demo-market',
    source: 'demo-market',
    siteLabel: 'Demo Market',
    domain: 'demo-market.example',
    name: 'Singapore',
    en: 'Singapore',
    lon: 103.82,
    lat: 1.35,
  },
  'demo-exchange': {
    id: 'target-demo-exchange',
    source: 'demo-exchange',
    siteLabel: 'Demo Exchange',
    domain: 'demo-exchange.example',
    name: 'Frankfurt',
    en: 'Frankfurt',
    lon: 8.68,
    lat: 50.11,
  },
}

export function stableHash(input: string): number {
  let h = 2166136261
  for (let i = 0; i < input.length; i++) {
    h ^= input.charCodeAt(i)
    h = Math.imul(h, 16777619)
  }
  return h >>> 0
}

/** Resolve a real worker/host string into a consistent real-IP city. */
export function resolveRealNodeCity(label: string, fallbackIndex = 0): CityPoint {
  const s = label.toLowerCase()
  if (s.includes('hk') || s.includes('香港') || s.includes('cloud')) return REAL_NODE_CITIES[0]
  if (s.includes('sh') || s.includes('上海') || s.includes('pc') || s.includes('mac'))
    return REAL_NODE_CITIES[1]
  if (s.includes('bj') || s.includes('北京') || s.includes('phone') || s.includes('redmi'))
    return REAL_NODE_CITIES[2]
  if (s.includes('sg') || s.includes('新加坡')) return REAL_NODE_CITIES[3]
  if (s.includes('jp') || s.includes('tokyo') || s.includes('东京')) return REAL_NODE_CITIES[4]
  return REAL_NODE_CITIES[(stableHash(label) + fallbackIndex) % 3]
}

/** Resolve an ephemeral proxy egress IP into a deterministic proxy city. */
export function resolveProxyCity(egress: string, fallbackIndex = 0): CityPoint {
  const idx = egress ? stableHash(egress) % PROXY_POOL_CITIES.length : fallbackIndex % PROXY_POOL_CITIES.length
  return PROXY_POOL_CITIES[idx]
}
