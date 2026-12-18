import type { APIRoute } from 'astro';
import { getApiBase } from '../../lib/api';

export const ALL: APIRoute = async ({ params, url, request }) => {
  const base = getApiBase().replace(/\/+$/, '');
  const subPath = params.path ? `/${params.path}` : '';
  const target = `${base}/auth${subPath}${url.search}`;

  const headers = new Headers();
  const cookie = request.headers.get('cookie');
  if (cookie) headers.set('cookie', cookie);

  const upstream = await fetch(target, {
    method: request.method,
    headers,
    redirect: 'manual',
  });

  const resHeaders = new Headers();
  upstream.headers.forEach((value, key) => {
    const lower = key.toLowerCase();
    if (lower === 'transfer-encoding' || lower === 'connection') return;
    resHeaders.append(key, value);
  });

  return new Response(upstream.body, {
    status: upstream.status,
    headers: resHeaders,
  });
};
