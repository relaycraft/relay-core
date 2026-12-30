#!/usr/bin/env node
// Deterministic zero-dependency TypeScript contract generator from RelayCore's OpenAPI 3.1 spec.
//
// Usage:
//   node scripts/gen-openapi-types.mjs          # regenerate webui/src/types/openapi.generated.ts
//   node scripts/gen-openapi-types.mjs --check  # fail with exit code 1 if generated file drifted

import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, '..');
const OPENAPI_RS = path.join(REPO_ROOT, 'relay-core-http/src/routes/openapi.rs');
const OUTPUT_TS = path.join(REPO_ROOT, 'webui/src/types/openapi.generated.ts');

function extractOpenApiSpec(rustSource) {
  const match = rustSource.match(/const OPENAPI_TEMPLATE: &str = r##"([\s\S]*?)"##;/);
  if (!match) {
    throw new Error(`Could not locate OPENAPI_TEMPLATE in ${OPENAPI_RS}`);
  }
  return JSON.parse(match[1]);
}

function isValidIdent(key) {
  return /^[A-Za-z_$][A-Za-z0-9_$]*$/.test(key);
}

function formatPropKey(key) {
  return isValidIdent(key) ? key : JSON.stringify(key);
}

function resolveRef(ref, allSchemas) {
  const prefix = '#/components/schemas/';
  if (!ref.startsWith(prefix)) {
    throw new Error(`Unsupported $ref: ${ref}`);
  }
  const name = ref.slice(prefix.length);
  if (!allSchemas[name]) {
    throw new Error(`Dangling $ref '${ref}': schema '${name}' not found in components.schemas`);
  }
  return name;
}

function schemaToTs(schema, allSchemas, indent = '') {
  if (!schema || typeof schema !== 'object') {
    return 'unknown';
  }
  if (schema.$ref) {
    return resolveRef(schema.$ref, allSchemas);
  }
  if (Array.isArray(schema.oneOf)) {
    return schema.oneOf.map((s) => schemaToTs(s, allSchemas, indent)).join(' | ');
  }
  if (Array.isArray(schema.enum)) {
    return schema.enum.map((v) => JSON.stringify(v)).join(' | ');
  }

  const rawType = schema.type;
  if (Array.isArray(rawType)) {
    const parts = rawType.map((t) => {
      if (t === 'null') return 'null';
      return schemaToTs({ ...schema, type: t }, allSchemas, indent);
    });
    return [...new Set(parts)].join(' | ');
  }

  switch (rawType) {
    case 'string':
      return 'string';
    case 'integer':
    case 'number':
      return 'number';
    case 'boolean':
      return 'boolean';
    case 'null':
      return 'null';
    case 'array': {
      const itemType = schemaToTs(schema.items, allSchemas, indent);
      return itemType.includes(' | ') ? `(${itemType})[]` : `${itemType}[]`;
    }
    case 'object': {
      const props = schema.properties;
      if (props && typeof props === 'object' && Object.keys(props).length > 0) {
        const required = new Set(Array.isArray(schema.required) ? schema.required : []);
        const nextIndent = `${indent}  `;
        const lines = ['{'];
        for (const [k, propSchema] of Object.entries(props)) {
          if (propSchema && typeof propSchema.description === 'string') {
            lines.push(`${nextIndent}/** ${propSchema.description} */`);
          }
          const opt = required.has(k) ? '' : '?';
          const tsType = schemaToTs(propSchema, allSchemas, nextIndent);
          lines.push(`${nextIndent}${formatPropKey(k)}${opt}: ${tsType};`);
        }
        lines.push(`${indent}}`);
        return lines.join('\n');
      }
      if (schema.additionalProperties && typeof schema.additionalProperties === 'object') {
        const valType = schemaToTs(schema.additionalProperties, allSchemas, indent);
        return `Record<string, ${valType}>`;
      }
      return 'Record<string, unknown>';
    }
    default:
      return 'unknown';
  }
}

function generateTypeScript(spec) {
  const schemas = spec.components?.schemas ?? {};
  const schemaNames = Object.keys(schemas).sort();

  const out = [];
  out.push('/* eslint-disable */');
  out.push('// AUTO-GENERATED from relay-core-http/src/routes/openapi.rs — DO NOT EDIT.');
  out.push('// Regenerate with: node scripts/gen-openapi-types.mjs');
  out.push('');
  out.push(`export const OPENAPI_SPEC_VERSION = ${JSON.stringify(spec.openapi)} as const;`);
  out.push('');

  for (const name of schemaNames) {
    const schema = schemas[name];
    if (schema.description) {
      out.push(`/** ${schema.description} */`);
    }
    if (schema.type === 'object' && schema.properties && !schema.oneOf && !schema.enum) {
      const body = schemaToTs(schema, schemas, '');
      out.push(`export interface ${name} ${body}`);
    } else {
      const tsType = schemaToTs(schema, schemas, '');
      out.push(`export type ${name} = ${tsType};`);
    }
    out.push('');
  }

  // Emit deterministic route registry for HTTP/desktop SDK consumers.
  const paths = spec.paths ?? {};
  const routeEntries = [];
  for (const routePath of Object.keys(paths).sort()) {
    const methods = paths[routePath];
    for (const method of Object.keys(methods).sort()) {
      const op = methods[method];
      if (!op || !op.operationId) continue;
      // Validate any schema $refs used inside requestBody / responses
      const reqSchema = op.requestBody?.content?.['application/json']?.schema;
      if (reqSchema) schemaToTs(reqSchema, schemas, '');
      for (const resp of Object.values(op.responses ?? {})) {
        const respSchema = resp?.content?.['application/json']?.schema;
        if (respSchema) schemaToTs(respSchema, schemas, '');
      }
      routeEntries.push({
        operationId: op.operationId,
        method: method.toUpperCase(),
        path: routePath,
      });
    }
  }

  out.push('export interface OpenApiRoute {');
  out.push('  readonly operationId: string;');
  out.push('  readonly method: string;');
  out.push('  readonly path: string;');
  out.push('}');
  out.push('');
  out.push('export const OPENAPI_ROUTES = [');
  for (const r of routeEntries) {
    out.push(
      `  { operationId: ${JSON.stringify(r.operationId)}, method: ${JSON.stringify(r.method)}, path: ${JSON.stringify(r.path)} },`,
    );
  }
  out.push('] as const satisfies readonly OpenApiRoute[];');
  out.push('');

  return out.join('\n');
}

const checkMode = process.argv.includes('--check');
const rustSource = fs.readFileSync(OPENAPI_RS, 'utf8');
const spec = extractOpenApiSpec(rustSource);
const generated = generateTypeScript(spec);

if (checkMode) {
  const existing = fs.existsSync(OUTPUT_TS) ? fs.readFileSync(OUTPUT_TS, 'utf8') : '';
  if (existing !== generated) {
    console.error(
      `ERROR: ${path.relative(REPO_ROOT, OUTPUT_TS)} is out of sync with ${path.relative(REPO_ROOT, OPENAPI_RS)}.\n` +
        'Run `node scripts/gen-openapi-types.mjs` and commit the updated file.',
    );
    process.exit(1);
  }
  console.log(`OK: ${path.relative(REPO_ROOT, OUTPUT_TS)} matches OpenAPI 3.1 spec.`);
} else {
  fs.mkdirSync(path.dirname(OUTPUT_TS), { recursive: true });
  fs.writeFileSync(OUTPUT_TS, generated, 'utf8');
  console.log(`Generated ${path.relative(REPO_ROOT, OUTPUT_TS)} (${generated.split('\n').length} lines).`);
}
