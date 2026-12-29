import { describe, expect, it } from 'vitest';
import {
  formatSemanticJson,
  hasRichSemanticView,
  semanticBadgeLabel,
  socketIoBadgeLabel,
} from './semanticView';
import type { BodyInspection } from '@/types/api';

function baseInspection(content: BodyInspection['content']): BodyInspection {
  return {
    direction: 'request',
    metadata: { body_size: 42, stored_bytes: 42 },
    content,
    budget_exceeded: false,
  };
}

describe('semanticView helpers', () => {
  it('detects when a semantic panel adds value over raw views', () => {
    expect(hasRichSemanticView(null)).toBe(false);
    expect(hasRichSemanticView(baseInspection({ kind: 'json', value: { a: 1 }, root_type: 'object' }))).toBe(false);
    expect(
      hasRichSemanticView(
        baseInspection({
          kind: 'graphql_request',
          operation_type: 'query',
          operation_name: 'GetUser',
          query: 'query GetUser { user { id } }',
        }),
      ),
    ).toBe(true);
    expect(
      hasRichSemanticView({
        ...baseInspection({ kind: 'text', text: 'raw', line_count: 1, truncated: false }),
        parse_error: 'invalid JSON',
      }),
    ).toBe(true);
  });

  it('formats concise labels for GraphQL, form, multipart, and XML', () => {
    expect(
      semanticBadgeLabel({
        kind: 'graphql_request',
        operation_type: 'mutation',
        operation_name: 'UpdateItem',
        query: 'mutation UpdateItem { ok }',
        batch_count: 2,
      }),
    ).toBe('GraphQL mutation UpdateItem (2 batched)');

    expect(
      semanticBadgeLabel({
        kind: 'graphql_response',
        has_data: true,
        error_count: 1,
      }),
    ).toBe('GraphQL response · data, 1 error');

    expect(
      semanticBadgeLabel({
        kind: 'form_url_encoded',
        fields: [{ name: 'a', value: '1' }],
        total_fields: 3,
        truncated: true,
      }),
    ).toBe('Form · 3 fields (truncated)');

    expect(
      semanticBadgeLabel({
        kind: 'multipart',
        boundary: 'B',
        parts: [],
        total_parts: 2,
        truncated: false,
      }),
    ).toBe('Multipart · 2 parts');

    expect(
      semanticBadgeLabel({
        kind: 'xml',
        root_tag: 'rss',
        text: '<rss/>',
        truncated: false,
      }),
    ).toBe('XML · <rss>');
  });

  it('formats JSON safely', () => {
    expect(formatSemanticJson({ ok: true })).toContain('"ok": true');
  });

  it('recognizes MessagePack, CBOR, and Socket.IO semantic views', () => {
    expect(
      hasRichSemanticView(baseInspection({ kind: 'message_pack', value: { a: 1 }, root_type: 'object' })),
    ).toBe(true);
    expect(
      hasRichSemanticView(baseInspection({ kind: 'cbor', value: [1, 2], root_type: 'array' })),
    ).toBe(true);
    expect(semanticBadgeLabel({ kind: 'message_pack', value: {}, root_type: 'object' })).toBe(
      'MessagePack · object',
    );
    expect(semanticBadgeLabel({ kind: 'cbor', value: [], root_type: 'array' })).toBe(
      'CBOR · array',
    );
    expect(
      socketIoBadgeLabel({
        engine_type: 'message',
        packet_type: 'event',
        namespace: '/chat',
        ack_id: 12,
        event_name: 'msg',
      }),
    ).toBe('Socket.IO event /chat "msg" #12');
    expect(socketIoBadgeLabel({ engine_type: 'ping' })).toBe('Engine.IO · ping');
  });
});
