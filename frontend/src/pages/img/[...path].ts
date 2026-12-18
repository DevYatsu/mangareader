import type { APIRoute } from 'astro';
import { getApiBase } from '../../lib/api';

export const GET: APIRoute = async ({ params, url, request }) => {
  const base = getApiBase().replace(/\/+$/, '');
  const subPath = params.path ? `/${params.path}` : '';
  const target = `${base}/img${subPath}${url.search}`;

  const headers = new Headers();
  const cookie = request.headers.get('cookie');
  if (cookie) headers.set('cookie', cookie);
  const ifNoneMatch = request.headers.get('if-none-match');
  if (ifNoneMatch) headers.set('if-none-match', ifNoneMatch);
  const accept = request.headers.get('accept');
  if (accept) headers.set('accept', accept);

  const upstream = await fetch(target, { headers, redirect: 'manual' });
  const resHeaders = new Headers();
  upstream.headers.forEach((value, key) => {
    const lower = key.toLowerCase();
    if (lower === 'transfer-encoding' || lower === 'connection') return;
    resHeaders.set(key, value);
  });

  // Set a long-lived immutable cache header on successful image responses
  // when the backend doesn't provide one.
  if (upstream.status === 200 && !resHeaders.has('cache-control')) {
    resHeaders.set('Cache-Control', 'public, max-age=31536000, immutable');
  }

  return new Response(upstream.body, {
    status: upstream.status,
    headers: resHeaders,
  });
};
