/**
 * Zero-dependency, XSS-safe Markdown renderer for legal pages.
 *
 * Strategy: HTML-escape the raw input first so no raw HTML/script can execute,
 * then apply Markdown transformations on the escaped text. Link URLs are
 * validated against a strict scheme allowlist.
 */

const ALLOWED_SCHEMES = new Set(['http:', 'https:', 'mailto:']);

function escapeHtml(s: string): string {
  return s
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

function slugify(text: string): string {
  return text
    .toLowerCase()
    .replace(/[^a-z0-9\s-]/g, '')
    .replace(/\s+/g, '-')
    .replace(/-+/g, '-')
    .replace(/^-|-$/g, '') || 'section';
}

function isSafeUrl(url: string): boolean {
  const trimmed = url.trim();
  if (trimmed.startsWith('/')) return true; // relative
  try {
    const parsed = new URL(trimmed);
    return ALLOWED_SCHEMES.has(parsed.protocol);
  } catch {
    return false;
  }
}

interface Heading {
  id: string;
  text: string;
  level: number;
}

/** Extract h2/h3 headings (and h1/h4) with slug IDs for table-of-contents. */
export function extractHeadings(src: string): Heading[] {
  const headings: Heading[] = [];
  const usedIds = new Set<string>();
  const lines = src.split('\n');
  let inCodeBlock = false;

  for (const line of lines) {
    if (line.trimStart().startsWith('```')) {
      inCodeBlock = !inCodeBlock;
      continue;
    }
    if (inCodeBlock) continue;

    const m = line.match(/^(#{1,4})\s+(.+)$/);
    if (!m) continue;
    const level = m[1].length;
    const rawText = m[2].trim();
    // Strip inline markdown for the plain-text version
    const text = rawText
      .replace(/\*\*(.+?)\*\*/g, '$1')
      .replace(/\*(.+?)\*/g, '$1')
      .replace(/`(.+?)`/g, '$1')
      .replace(/\[(.+?)\]\(.+?\)/g, '$1');
    let id = slugify(text);
    let counter = 2;
    while (usedIds.has(id)) {
      id = `${slugify(text)}-${counter}`;
      counter++;
    }
    usedIds.add(id);
    headings.push({ id, text, level });
  }
  return headings;
}

/** Render inline markdown (bold, italic, code, links) on already-escaped text. */
function renderInline(escaped: string): string {
  let out = escaped;

  // Inline code first — protect its content from other transformations
  const codeSpans: string[] = [];
  out = out.replace(/`([^`]+)`/g, (_, code) => {
    codeSpans.push(`<code>${code}</code>`);
    return `\x00CODE${codeSpans.length - 1}\x00`;
  });

  // Links: [label](url) — validate URL scheme
  out = out.replace(/\[([^\]]+)\]\(([^)]+)\)/g, (_, label, url) => {
    if (!isSafeUrl(url)) return label; // drop unsafe links, keep label text
    return `<a href="${url}" target="_blank" rel="noopener noreferrer">${label}</a>`;
  });

  // Bold: **text**
  out = out.replace(/\*\*([^*]+)\*\*/g, '<strong>$1</strong>');

  // Italic: *text* (not preceded/followed by another *)
  out = out.replace(/(?<!\*)\*([^*]+)\*(?!\*)/g, '<em>$1</em>');

  // Restore code spans
  out = out.replace(/\x00CODE(\d+)\x00/g, (_, i) => codeSpans[Number(i)]);

  return out;
}

/**
 * Render Markdown source to an HTML string.
 * Safe against XSS: all raw HTML is escaped, link schemes are allowlisted.
 */
export function renderMarkdown(src: string): string {
  if (!src.trim()) return '';

  const escaped = escapeHtml(src);
  const lines = escaped.split('\n');
  const html: string[] = [];

  let i = 0;
  let inCodeBlock = false;
  let codeBlockLang = '';
  let codeBlockLines: string[] = [];

  // Block-level state
  let listType: 'ul' | 'ol' | null = null;
  let listItems: string[] = [];

  const closeList = () => {
    if (listType && listItems.length > 0) {
      const tag = listType;
      html.push(`<${tag}>${listItems.map((item) => `<li>${item}</li>`).join('')}</${tag}>`);
    }
    listType = null;
    listItems = [];
  };

  const headingIds = new Set<string>();
  const usedIds = new Set<string>();

  while (i < lines.length) {
    const line = lines[i];
    const trimmed = line.trim();

    // Fenced code block
    if (trimmed.startsWith('```')) {
      closeList();
      if (!inCodeBlock) {
        inCodeBlock = true;
        codeBlockLang = trimmed.slice(3).trim();
        codeBlockLines = [];
      } else {
        inCodeBlock = false;
        const langClass = codeBlockLang
          ? ` class="language-${escapeHtml(codeBlockLang)}"`
          : '';
        html.push(`<pre${langClass}><code>${codeBlockLines.join('\n')}</code></pre>`);
        codeBlockLines = [];
      }
      i++;
      continue;
    }
    if (inCodeBlock) {
      codeBlockLines.push(line);
      i++;
      continue;
    }

    // Horizontal rule
    if (/^(-{3,}|\*{3,}|_{3,})$/.test(trimmed)) {
      closeList();
      html.push('<hr />');
      i++;
      continue;
    }

    // Heading
    const hMatch = line.match(/^(#{1,4})\s+(.+)$/);
    if (hMatch) {
      closeList();
      const level = hMatch[1].length;
      const rawText = hMatch[2].trim();
      const text = renderInline(rawText);
      // Plain text for slug
      const plain = rawText
        .replace(/\*\*(.+?)\*\*/g, '$1')
        .replace(/\*(.+?)\*/g, '$1')
        .replace(/`(.+?)`/g, '$1')
        .replace(/\[(.+?)\]\(.+?\)/g, '$1');
      let id = slugify(plain);
      let counter = 2;
      while (usedIds.has(id)) {
        id = `${slugify(plain)}-${counter}`;
        counter++;
      }
      usedIds.add(id);
      headingIds.add(id);
      html.push(`<h${level} id="${id}">${text}</h${level}>`);
      i++;
      continue;
    }

    // Blockquote
    if (trimmed.startsWith('>')) {
      closeList();
      const quoteLines: string[] = [];
      while (i < lines.length && lines[i].trim().startsWith('>')) {
        quoteLines.push(lines[i].trim().replace(/^>\s?/, ''));
        i++;
      }
      const inner = quoteLines.map((l) => renderInline(l)).join('<br />');
      html.push(`<blockquote>${inner}</blockquote>`);
      continue;
    }

    // Unordered list
    const ulMatch = line.match(/^\s*[-*]\s+(.+)$/);
    if (ulMatch) {
      if (listType !== 'ul') {
        closeList();
        listType = 'ul';
      }
      listItems.push(renderInline(ulMatch[1]));
      i++;
      continue;
    }

    // Ordered list
    const olMatch = line.match(/^\s*\d+\.\s+(.+)$/);
    if (olMatch) {
      if (listType !== 'ol') {
        closeList();
        listType = 'ol';
      }
      listItems.push(renderInline(olMatch[1]));
      i++;
      continue;
    }

    // Any other non-empty line closes the list
    if (trimmed) {
      closeList();
    }

    // Paragraph / line break
    if (trimmed) {
      html.push(`<p>${renderInline(trimmed)}</p>`);
    }
    i++;
  }

  closeList();

  // If code block was left unclosed, close it gracefully
  if (inCodeBlock && codeBlockLines.length > 0) {
    html.push(`<pre><code>${codeBlockLines.join('\n')}</code></pre>`);
  }

  return html.join('\n');
}
