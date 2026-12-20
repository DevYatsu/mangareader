import type { APIRoute } from 'astro';
import { getApiBase } from '../../lib/api';

async function proxy(context: Parameters<APIRoute>[0], prefix: string): Promise<Response> {
  const base = getApiBase().replace(/\/+$/, '');
  const subPath = context.params.path ? `/${context.params.path}` : '';
  const search = context.url.search || '';
  const target = `${base}${prefix}${subPath}${search}`;

  const headers = new Headers();
  for (const [k, v] of context.request.headers.entries()) {
    const lower = k.toLowerCase();
    if (lower === 'host' || lower === 'connection' || lower === 'content-length') continue;
    headers.set(k, v);
  }
  // The backend rate-limits per visitor; behind a reverse proxy the header is already there.
  if (!headers.has('x-forwarded-for')) headers.set('x-forwarded-for', context.clientAddress);

  const init: RequestInit = {
    method: context.request.method,
    headers,
    redirect: 'manual',
  };

  if (context.request.method !== 'GET' && context.request.method !== 'HEAD') {
    init.body = await context.request.arrayBuffer();
  }

  const upstream = await fetch(target, init);
  const resHeaders = new Headers();
  upstream.headers.forEach((value, key) => {
    const lower = key.toLowerCase();
    if (lower === 'transfer-encoding' || lower === 'connection' || lower === 'content-encoding') {
      return;
    }
    resHeaders.append(key, value);
  });

  // Preserve multiple Set-Cookie headers when present.
  const getSetCookie = (upstream.headers as unknown as { getSetCookie?: () => string[] }).getSetCookie;
  if (typeof getSetCookie === 'function') {
    resHeaders.delete('set-cookie');
    for (const c of getSetCookie.call(upstream.headers)) {
      resHeaders.append('set-cookie', c);
    }
  }

  return new Response(upstream.body, {
    status: upstream.status,
    statusText: upstream.statusText,
    headers: resHeaders,
  });
}

export const ALL: APIRoute = (ctx) => proxy(ctx, '/api');
