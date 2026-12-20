// Pure same-origin `next` validator shared by server code and client scripts.
// Rejects protocol-relative URLs, backslashes and control characters so the
// value can never become an open redirect or a header-injection vector.
export function safeNextPath(raw: string | null | undefined): string | null {
  if (!raw || !raw.startsWith('/')) return null;
  if (raw.startsWith('//')) return null;
  if (raw.includes('\\')) return null;
  // C0/C1 control characters must not reach Location headers or URL parsers.
  if (/[\u0000-\u001F\u007F-\u009F]/.test(raw)) return null;
  return raw;
}
