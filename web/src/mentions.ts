import type { Identity } from './api';

export type MentionTarget = Pick<Identity, 'id' | 'display_name' | 'kind'>;
export type MentionQuery = { start: number; end: number; query: string };
export type MentionSelection = { start: number; end: number; id: number };

export function mentionName(value: string) {
  return value.normalize().trim().replace(/\s+/g, ' ');
}

export function mentionQueryAt(draft: string, cursor: number): MentionQuery | null {
  if (cursor === 0) return null;
  const start = draft.lastIndexOf('@', cursor - 1);
  if (start < 0 || (start > 0 && !/[\s([{]/.test(draft[start - 1]))) return null;
  const query = draft.slice(start + 1, cursor);
  return query.length <= 120 && !query.includes('\n') ? { start, end: cursor, query } : null;
}

export function updateMentionSelections(
  previous: string,
  next: string,
  selections: MentionSelection[],
): MentionSelection[] {
  if (!selections.length || previous === next) return selections;
  let start = 0;
  while (start < previous.length && start < next.length && previous[start] === next[start]) start += 1;
  let oldEnd = previous.length;
  let newEnd = next.length;
  while (oldEnd > start && newEnd > start && previous[oldEnd - 1] === next[newEnd - 1]) {
    oldEnd -= 1;
    newEnd -= 1;
  }
  return shiftMentionSelections(selections, start, oldEnd, newEnd - start);
}

export function shiftMentionSelections(selections: MentionSelection[], start: number, end: number, length: number) {
  const shift = length - (end - start);
  return selections.flatMap(selection => {
    if (selection.end <= start) return [selection];
    if (selection.start >= end) return [{ ...selection, start: selection.start + shift, end: selection.end + shift }];
    return [];
  });
}

export function resolveMentions(draft: string, targets: MentionTarget[], selections: MentionSelection[]) {
  const names = new Map<string, MentionTarget[]>();
  for (const target of targets) {
    const alias = mentionName(target.display_name).toLowerCase();
    if (alias) names.set(alias, [...(names.get(alias) ?? []), target]);
  }
  const ids = new Set<number>();
  if (!names.size || !draft.includes('@')) return { ids: [] };
  for (const selection of selections) {
    const text = draft.slice(selection.start, selection.end);
    const before = draft[selection.start - 1];
    const after = draft[selection.end];
    if (text.startsWith('@')
      && (!before || /[\s([{*_~`]/.test(before))
      && (!after || /[\s.,!?;:)}\]*_~`]/.test(after))
      && names.get(text.slice(1).toLowerCase())?.some(target => target.id === selection.id)) {
      ids.add(selection.id);
    }
  }

  const alternatives = [...names.keys()].sort((a, b) => b.length - a.length)
    .map(alias => alias.replace(/[.*+?^$(){}|[\]\\]/g, '\\$&')).join('|');
  const pattern = new RegExp('(^|[\\s([{])@(' + alternatives + ')(?=$|[\\s.,!?;:)}\\]])', 'giu');
  for (const match of draft.matchAll(pattern)) {
    const candidates = names.get(match[2].toLowerCase()) ?? [];
    const start = match.index + match[1].length;
    const end = start + 1 + match[2].length;
    const selected = selections.find(selection => selection.start === start && selection.end === end);
    if (selected && candidates.some(candidate => candidate.id === selected.id)) {
      ids.add(selected.id);
    } else if (candidates.length === 1) {
      ids.add(candidates[0].id);
    } else if (candidates.length > 1) {
      return { ids: [], ambiguous: { start, end, query: match[2] } };
    }
  }
  return { ids: [...ids].sort((left, right) => left - right) };
}

export function mentionsOnly(draft: string, targets: MentionTarget[]) {
  if (!draft.includes('@')) return false;
  let text = mentionName(draft).toLowerCase();
  const names = targets.map(target => '@' + mentionName(target.display_name).toLowerCase())
    .sort((a, b) => b.length - a.length);
  for (const name of names) text = text.replaceAll(name, ' ');
  return text !== mentionName(draft).toLowerCase() && text.split(/\s+/u).every(word => word.startsWith('@') || !/[\p{L}\p{N}]/u.test(word));
}
