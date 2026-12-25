export type ComposerFormat = 'bold' | 'code' | 'bullets' | 'numbers';

export type DraftEdit = { start: number; end: number; text: string };
export type Formatting = { edits: DraftEdit[]; start: number; end: number };
const listMarker = /^(\s*)([-+*]|\d{1,9}[.)])(?:[ \t]+|$)/;

export function formatDraft(draft: string, start: number, end: number, format: ComposerFormat): Formatting {
  if (format === 'bold' || format === 'code') {
    const selected = draft.slice(start, end);
    if (selected.trim()) {
      start += selected.length - selected.trimStart().length;
      end -= selected.length - selected.trimEnd().length;
    } else start = end;
    const content = draft.slice(start, end);
    const longestRun = Math.max(0, ...(content.match(/`+/g) ?? []).map(run => run.length));
    const marker = format === 'bold' ? '**' : '`'.repeat(longestRun + 1);
    const padding = format === 'code' && (content.startsWith('`') || content.endsWith('`')) ? ' ' : '';
    return {
      edits: [
        { start, end: start, text: marker + padding },
        { start: end, end, text: padding + marker },
      ],
      start: start + marker.length + padding.length,
      end: end + marker.length + padding.length,
    };
  }

  const first = start ? draft.lastIndexOf('\n', start - 1) + 1 : 0;
  const lastSelected = end > start && draft[end - 1] === '\n' ? end - 1 : end;
  const lineEnd = draft.indexOf('\n', lastSelected);
  const lines = draft.slice(first, lineEnd < 0 ? draft.length : lineEnd).split('\n');
  const edits: DraftEdit[] = [];
  let offset = first;
  let number = 1;
  for (const line of lines) {
    const match = listMarker.exec(line);
    if (lines.length === 1 || line.trim()) {
      const indent = match?.[1] ?? (/^[ \t]*/.exec(line)?.[0] ?? '');
      edits.push({
        start: offset + indent.length,
        end: offset + (match?.[0].length ?? indent.length),
        text: format === 'numbers' ? number++ + '. ' : '- ',
      });
    }
    offset += line.length + 1;
  }
  const adjust = (position: number) => edits.reduce((next, edit) => {
    if (position < edit.start) return next;
    return next + edit.text.length - (Math.min(position, edit.end) - edit.start);
  }, position);
  return { edits, start: adjust(start), end: adjust(end) };
}

export function continueList(draft: string, start: number, end: number): Formatting | undefined {
  if (start !== end || (end < draft.length && draft[end] !== '\n')) return;
  const lineStart = start ? draft.lastIndexOf('\n', start - 1) + 1 : 0;
  const line = draft.slice(lineStart, end);
  const marker = listMarker.exec(line);
  if (!marker) return;
  if (!line.slice(marker[0].length).trim()) {
    return { edits: [{ start: lineStart, end, text: '' }], start: lineStart, end: lineStart };
  }
  const [, indent, bullet] = marker;
  const next = bullet.length === 1 ? bullet : (Number.parseInt(bullet, 10) + 1) + bullet.slice(-1);
  const text = '\n' + indent + next + ' ';
  return { edits: [{ start, end, text }], start: start + text.length, end: start + text.length };
}
