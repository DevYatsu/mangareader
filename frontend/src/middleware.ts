import { defineMiddleware } from 'astro:middleware';

export const onRequest = defineMiddleware(async (context, next) => {
  const response = await next();
  const path = context.url.pathname;

  if (!response.headers.has('X-Content-Type-Options')) {
    response.headers.set('X-Content-Type-Options', 'nosniff');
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

  const hasSessionCookie = Boolean(context.request.headers.get('cookie')?.includes('mangaread_session='));
  const isPrivateRoute =
    path.startsWith('/library') ||
    path.startsWith('/settings') ||
    path.startsWith('/login') ||
    path.startsWith('/admin') ||
    path.startsWith('/mod');

  if (hasSessionCookie || isPrivateRoute || response.status >= 400) {
    response.headers.set('Cache-Control', 'private, no-store');
  } else {
    response.headers.set('Cache-Control', 'public, max-age=15, stale-while-revalidate=60');
  }

  return response;
});
