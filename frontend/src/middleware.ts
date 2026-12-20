import { defineMiddleware } from 'astro:middleware';
import { brotliCompress, gzip, constants as zlibConstants } from 'node:zlib';
import { promisify } from 'node:util';

const brotliCompressAsync = promisify(brotliCompress);
const gzipAsync = promisify(gzip);

const COMPRESSIBLE_PREFIXES = [
  'text/',
  'application/json',
  'application/javascript',
  'application/xml',
  'image/svg+xml',
];

function isCompressible(contentType: string | null): boolean {
  if (!contentType) return false;
  const ct = contentType.toLowerCase();
  return COMPRESSIBLE_PREFIXES.some((prefix) => ct.includes(prefix));
}

export const onRequest = defineMiddleware(async (context, next) => {
  const request = context.request;
  let response = await next();
  const path = context.url.pathname;

  // --- Response compression (Brotli preferred, Gzip fallback) ---
  const status = response.status;
  const contentType = response.headers.get('content-type');
  const acceptEncoding = request.headers.get('accept-encoding') || '';

  const skipCompression =
    status < 200 ||
    status === 204 ||
    status === 304 ||
    response.headers.has('content-encoding') ||
    !isCompressible(contentType) ||
    request.method === 'HEAD';

  if (!skipCompression) {
    const useBrotli = acceptEncoding.includes('br');
    const useGzip = acceptEncoding.includes('gzip');

    if (useBrotli || useGzip) {
      const buf = Buffer.from(await response.arrayBuffer());

      if (buf.byteLength < 1024) {
        // Tiny payload — return as-is without compressing.
        response = new Response(buf, {
          status: response.status,
          statusText: response.statusText,
          headers: response.headers,
        });
      } else {
        const compressed = useBrotli
          ? await brotliCompressAsync(buf, {
              params: { [zlibConstants.BROTLI_PARAM_QUALITY]: 4 },
            })
          : await gzipAsync(buf, { level: 6 });

        const headers = new Headers(response.headers);
        headers.delete('content-length');
        headers.set('content-encoding', useBrotli ? 'br' : 'gzip');

        const vary = headers.get('vary');
        if (vary) {
          if (!vary.toLowerCase().includes('accept-encoding')) {
            headers.set('vary', `${vary}, Accept-Encoding`);
          }
        } else {
          headers.set('vary', 'Accept-Encoding');
        }

        response = new Response(compressed, {
          status: response.status,
          statusText: response.statusText,
          headers,
        });
      }
    }
  }

  // --- Security headers ---
  if (!response.headers.has('X-Content-Type-Options')) {
    response.headers.set('X-Content-Type-Options', 'nosniff');
  }

  // Token URLs must not leak into referrer headers.
  if (path.startsWith('/register/') || path.startsWith('/reset/')) {
    response.headers.set('Referrer-Policy', 'no-referrer');
  }

  // Let API, image proxy, and OAuth routes own their own cache headers.
  if (path.startsWith('/api/') || path.startsWith('/img/') || path.startsWith('/auth/')) {
    return response;
  }

  if (path.startsWith('/_astro/') || path.startsWith('/fonts/')) {
    response.headers.set('Cache-Control', 'public, max-age=31536000, immutable');
    return response;
  }

  if (path === '/favicon.svg') {
    response.headers.set('Cache-Control', 'public, max-age=86400');
    return response;
  }

  const hasSessionCookie = Boolean(request.headers.get('cookie')?.includes('mangaread_session='));
  const isPrivateRoute =
    path.startsWith('/library') ||
    path.startsWith('/settings') ||
    path.startsWith('/login') ||
    path.startsWith('/register') ||
    path.startsWith('/forgot-password') ||
    path.startsWith('/reset') ||
    path.startsWith('/admin') ||
    path.startsWith('/setup') ||
    path.startsWith('/mod');

  if (hasSessionCookie || isPrivateRoute || response.status >= 400) {
    response.headers.set('Cache-Control', 'private, no-store');
  } else if (
    request.method === 'GET' &&
    response.status === 200 &&
    contentType?.includes('text/html') &&
    !response.headers.has('Cache-Control')
  ) {
    response.headers.set('Cache-Control', 'public, max-age=15, stale-while-revalidate=60');
  }

  return response;
});
