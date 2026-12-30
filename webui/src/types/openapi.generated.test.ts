import { describe, expect, it } from 'vitest';
import {
  OPENAPI_ROUTES,
  OPENAPI_SPEC_VERSION,
  type HarImportSummary,
  type ListenerStartRequest,
  type TrafficAnalysis,
} from './openapi.generated';

describe('OpenAPI generated TypeScript contract', () => {
  it('declares OpenAPI 3.1.0 and exposes all Wave 1-3 core routes', () => {
    expect(OPENAPI_SPEC_VERSION).toBe('3.1.0');
    const paths = new Set<string>(OPENAPI_ROUTES.map((r) => r.path));
    for (const required of [
      '/api/v1/openapi.json',
      '/api/v1/version',
      '/api/v1/flows',
      '/api/v1/flows/analyze',
      '/api/v1/flows/import/har',
      '/api/v1/flows/{id}/inspect',
      '/api/v1/flows/{id}/explain-rules',
      '/api/v1/flows/{id}/server-replay',
      '/api/v1/rules/transactions',
      '/api/v1/listeners',
      '/api/v1/policy',
    ]) {
      expect(paths.has(required)).toBe(true);
    }
  });

  it('produces structurally accurate TypeScript interfaces for wire payloads', () => {
    const analysis: TrafficAnalysis = {
      total_flows: 2,
      error_flows: 1,
      error_rate: 0.5,
      status_buckets: { '2xx': 1, '3xx': 0, '4xx': 0, '5xx': 1, no_status: 0 },
      hosts: [{ host: 'api.example.com', count: 2, error_count: 1 }],
      top_failing_endpoints: [
        {
          method: 'GET',
          host: 'api.example.com',
          path_template: '/v1/users/{id}',
          count: 2,
          error_count: 1,
          error_rate: 0.5,
          p50_ms: 12,
          p95_ms: 180,
          max_ms: 180,
          status_counts: { '200': 1, '502': 1 },
          sample_flow_id: 'f1',
          sample_error_flow_id: 'f2',
        },
      ],
      slowest_endpoints: [],
    };
    const harSummary: HarImportSummary = {
      imported: 1,
      skipped: 0,
      flow_ids: ['f1'],
    };
    const listenerReq: ListenerStartRequest = {
      id: 'rev-https',
      port: 8443,
      mode: { type: 'reverse', upstream: 'http://127.0.0.1:3000', tls: true },
    };

    expect(analysis.status_buckets['5xx']).toBe(1);
    expect(harSummary.imported).toBe(1);
    expect(listenerReq.mode.type).toBe('reverse');
  });
});
