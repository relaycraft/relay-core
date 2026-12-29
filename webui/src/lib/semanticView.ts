import type { BodyInspection, InspectedContent, SocketIoPacket } from '@/types/api';

/**
 * Whether a core semantic inspection adds structured information beyond the raw JSON/Text/Hex
 * views already rendered by `BodyDisplay`.
 */
export function hasRichSemanticView(inspection: BodyInspection | null | undefined): boolean {
  if (!inspection) return false;
  if (inspection.budget_exceeded || inspection.parse_error || inspection.metadata.filename) {
    return true;
  }
  switch (inspection.content.kind) {
    case 'graphql_request':
    case 'graphql_response':
    case 'message_pack':
    case 'cbor':
    case 'form_url_encoded':
    case 'multipart':
    case 'xml':
      return true;
    default:
      return false;
  }
}

/** Concise one-line badge summarizing a semantically decoded body. */
export function semanticBadgeLabel(content: InspectedContent): string {
  switch (content.kind) {
    case 'graphql_request': {
      const op = content.operation_type ?? 'operation';
      const name = content.operation_name ? ` ${content.operation_name}` : '';
      const batch = content.batch_count ? ` (${content.batch_count} batched)` : '';
      return `GraphQL ${op}${name}${batch}`;
    }
    case 'graphql_response': {
      const parts: string[] = [];
      if (content.has_data) parts.push('data');
      if (content.error_count > 0) {
        parts.push(`${content.error_count} error${content.error_count === 1 ? '' : 's'}`);
      }
      return `GraphQL response${parts.length ? ` · ${parts.join(', ')}` : ''}`;
    }
    case 'form_url_encoded':
      return `Form · ${content.total_fields} field${content.total_fields === 1 ? '' : 's'}${content.truncated ? ' (truncated)' : ''}`;
    case 'multipart':
      return `Multipart · ${content.total_parts} part${content.total_parts === 1 ? '' : 's'}${content.truncated ? ' (truncated)' : ''}`;
    case 'xml':
      return content.root_tag ? `XML · <${content.root_tag}>` : 'XML';
    case 'json':
      return `JSON · ${content.root_type}`;
    case 'message_pack':
      return `MessagePack · ${content.root_type}`;
    case 'cbor':
      return `CBOR · ${content.root_type}`;
    case 'grpc':
      return `gRPC · ${content.body.messages.length} message${content.body.messages.length === 1 ? '' : 's'}`;
    case 'binary':
      return `Binary · ${content.preview_bytes}/${content.total_bytes} B`;
    case 'text':
      return `Text · ${content.line_count} line${content.line_count === 1 ? '' : 's'}`;
    case 'empty':
      return 'Empty';
  }
}

/** Concise badge summarizing a decoded Engine.IO / Socket.IO packet. */
export function socketIoBadgeLabel(packet: SocketIoPacket): string {
  if (packet.engine_type !== 'message') {
    return `Engine.IO · ${packet.engine_type}`;
  }
  const parts = [`Socket.IO ${packet.packet_type ?? 'message'}`];
  if (packet.namespace && packet.namespace !== '/') {
    parts.push(packet.namespace);
  }
  if (packet.event_name) {
    parts.push(`"${packet.event_name}"`);
  }
  if (packet.ack_id != null) {
    parts.push(`#${packet.ack_id}`);
  }
  return parts.join(' ');
}

/** Safely pretty-print arbitrary JSON values from semantic inspection without throwing. */
export function formatSemanticJson(value: unknown): string {
  try {
    return JSON.stringify(value, null, 2);
  } catch {
    return String(value);
  }
}
