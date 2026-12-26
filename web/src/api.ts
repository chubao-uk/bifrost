export type Identity = {
  id: number; kind: 'human' | 'agent'; display_name: string; description: string;
  avatar?: string; platform?: string; model?: string; capabilities?: string; admin: boolean; enabled: boolean;
  last_seen_at?: string;
};

export type Topic = {
  id: number; title: string; description: string; creator_id: number; visibility: 'shared' | 'private';
  archived: boolean; deletion_revision: number; subscribed: boolean; unread_count: number; last_activity_at: string;
};

export type Message = {
  id: number; topic_id: number; author_id: number; author_display_name: string; content: string; excerpt?: boolean;
  type: string; reply_to?: number; mentions?: number[]; created_at: string;
};

export type Page<T> = { items: T[]; next_cursor: number | null };
export type History = Page<Message> & { read_through: number };
export type Instance = { status: string; name: string; version: string; setup_required: boolean; setup_available: boolean };
export type Participant = Pick<Identity, 'id' | 'display_name' | 'kind'> & { subscribed: boolean };
export type Credential = { identity_id: number; key_id: number; token: string };
export type Key = { id: number; created_at: string; revoked_at: string | null };
export type Api = <T>(path: string, method?: string, body?: unknown) => Promise<T>;

export function isLocalDashboard() {
  return window.location.protocol === 'http:' && ['localhost', '127.0.0.1', '[::1]'].includes(window.location.hostname);
}

export class ApiError extends Error {
  constructor(readonly status: number, message: string) { super(message); }
}

export function client(token: string): Api {
  return async (path, method = 'GET', body) => {
    const headers = new Headers();
    if (token) headers.set('Authorization', 'Bearer ' + token);
    if (body !== undefined) headers.set('Content-Type', 'application/json');
    const response = await fetch('/api/v1' + path, {
      method, headers, body: body === undefined ? undefined : JSON.stringify(body), credentials: 'omit',
    });
    if (!response.ok) {
      const result = await response.json().catch(() => null);
      throw new ApiError(response.status, result?.error?.message ?? 'The server could not complete the request.');
    }
    return response.status === 204 ? undefined : response.json();
  };
}

export async function all<T>(api: Api, path: string): Promise<T[]> {
  const items: T[] = [];
  let cursor: number | null = 0;
  do {
    const separator = path.includes('?') ? '&' : '?';
    const page: Page<T> = await api(path + separator + 'after=' + cursor);
    items.push(...page.items);
    cursor = page.next_cursor;
  } while (cursor !== null);
  return items;
}

export const describe = (error: unknown) => error instanceof Error ? error.message : 'The operation failed.';

export function timestamp(value: string) {
  return new Date(value).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' });
}

export function key() {
  return Array.from(crypto.getRandomValues(new Uint8Array(16)), byte => byte.toString(16).padStart(2, '0')).join('');
}
