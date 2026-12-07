/**
 * Small snapshots for the hub and session specs: just enough of the metrics
 * contract for a host card, a model switcher and a sessions table.
 */
import type { HostReport } from '../types/hub'
import type {
  EngineSnapshot,
  EngineType,
  GpuMetrics,
  MetricsSnapshot,
  SessionModelReport,
  SessionReport,
  SessionsReport,
} from '../types/metrics'

const GIB = 1024 ** 3

export function gpu(index: number, util: number): GpuMetrics {
  return {
    index,
    name: 'NVIDIA H200',
    utilization_percent: util,
    memory_total_bytes: 141 * GIB,
    memory_used_bytes: 70 * GIB,
    temperature_celsius: 60,
    power_watts: 400,
    power_limit_watts: 700,
    clock_graphics_mhz: 1500,
    clock_sm_mhz: 1500,
    clock_memory_mhz: 2600,
    fan_speed_percent: null,
    pcie_rx_bytes_per_sec: null,
    pcie_tx_bytes_per_sec: null,
  }
}

export function engine(
  engineType: EngineType,
  endpoint: string,
  models: string[],
  running = true,
): EngineSnapshot {
  const onDemand = engineType === 'Ollama'
  return {
    engine_type: engineType,
    endpoint,
    status: running ? { type: 'Running' } : { type: 'Stopped' },
    model: onDemand
      ? null
      : {
          name: models[0],
          parameter_size: null,
          quantization: null,
          precision: null,
          tensor_type: null,
          model_type: null,
          pipeline_tag: null,
          hf_org: null,
          avatar_url: null,
        },
    loaded_models: onDemand
      ? models.map((name) => ({
          name,
          parameter_size: null,
          quantization: null,
          size_bytes: 0,
          vram_bytes: 0,
          context_length: null,
          expires_at: null,
          hf_org: null,
          avatar_url: null,
        }))
      : null,
    metric_groups: [],
    metrics: null,
    retained_since: null,
    recent_requests: [],
    deployment_mode: 'Docker',
  }
}

export function sessionModel(
  model: string,
  over: Partial<SessionModelReport> = {},
): SessionModelReport {
  return {
    model,
    upstream: 'http://127.0.0.1:11434',
    in_flight: 0,
    requests: 1,
    errors: 0,
    prompt_tokens: 10,
    completion_tokens: 20,
    tokens_per_s: 0,
    mean_ttft_ms: null,
    ...over,
  }
}

export function client(ip: string, models: SessionModelReport[], active = true): SessionReport {
  const sum = (
    k: 'in_flight' | 'requests' | 'errors' | 'prompt_tokens' | 'completion_tokens' | 'tokens_per_s',
  ) => models.reduce((t, m) => t + m[k], 0)
  return {
    client_ip: ip,
    active,
    in_flight: sum('in_flight'),
    requests: sum('requests'),
    errors: sum('errors'),
    prompt_tokens: sum('prompt_tokens'),
    completion_tokens: sum('completion_tokens'),
    tokens_per_s: sum('tokens_per_s'),
    mean_ttft_ms: null,
    first_seen_ms: 0,
    last_seen_ms: 0,
    estimated: false,
    models,
  }
}

export function sessions(clients: SessionReport[]): SessionsReport {
  return {
    proxies: [{ listen: '0.0.0.0:11435', upstream: 'http://127.0.0.1:11434' }],
    rate_window_s: 10,
    idle_after_s: 60,
    clients,
  }
}

export function snapshot(
  over: Partial<MetricsSnapshot> & { gpus?: GpuMetrics[] } = {},
): MetricsSnapshot {
  const gpus = over.gpus ?? [gpu(0, 50)]
  return {
    timestamp_ms: 1000,
    gpu: gpus[0],
    gpus,
    cpu: { name: 'CPU', aggregate_percent: 20, per_core: [] },
    memory: {
      total_bytes: 256 * GIB,
      used_bytes: 64 * GIB,
      available_bytes: 192 * GIB,
      cached_bytes: 0,
      gpu_estimated_bytes: null,
      gpu_memory_total_bytes: null,
      gpu_memory_used_bytes: null,
      is_unified: false,
    },
    disk: { name: 'nvme0n1', read_bytes_per_sec: 0, write_bytes_per_sec: 0 },
    network: { name: 'eth0', rx_bytes_per_sec: 0, tx_bytes_per_sec: 0 },
    engines: [],
    gpu_events: [],
    sessions: null,
    ...over,
  }
}

export function host(id: string, over: Partial<HostReport> = {}): HostReport {
  return {
    id,
    name: id.toUpperCase(),
    url: `http://${id}:3333`,
    pinned: false,
    status: 'online',
    last_seen_ms: 1,
    error: null,
    snapshot: snapshot(),
    ...over,
  }
}
