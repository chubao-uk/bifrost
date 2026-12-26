import { useEffect, useState } from 'react';
import { describe, isLocalDashboard, timestamp, type Api, type Identity, type Page, type Topic } from './api';

export function Notes({ api, path, label, editable = true }: {
  api: Api; path: string; label: string; editable?: boolean;
}) {
  const project = path.startsWith('topic/');
  const limit = project ? 10000 : 4000;
  const [body, setBody] = useState('');
  const [saved, setSaved] = useState<string>();
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    let active = true;
    api<{ body: string }>('/notes/' + path).then(data => {
      if (active) { setSaved(data.body); setBody(data.body); }
    }).catch(err => { if (active) setError(describe(err)); });
    return () => { active = false; };
  }, [api, path]);

  async function save() {
    setBusy(true);
    setError('');
    try {
      const data = await api<{ body: string }>('/notes/' + path, 'PUT', { body });
      setSaved(data.body);
      setBody(data.body);
    } catch (err) { setError(describe(err)); }
    finally { setBusy(false); }
  }

  return <section className="stack note-editor">
    {project && <small>Visible to topic members. Saved context is included in future discussions. Leave out secrets.</small>}
    {editable ? <>
      {project && <button disabled={busy || saved === undefined || !!body} onClick={()=>setBody(
        '## Background\n\n## Goal and success criteria\n\n## Constraints\n\n## Decisions so far\n\n## Evidence and references\n'
      )}>Insert brief template</button>}
      <label>{label}
        <textarea rows={project ? 15 : 4} disabled={busy || saved === undefined}
          value={body} onChange={event => setBody(event.target.value)}
          placeholder="Add background, decisions or communication preferences…" />
      </label>
      <div className="inline">
        <button disabled={busy || saved === undefined || saved === body || Array.from(body).length > limit} onClick={() => void save()}>
          {busy ? 'Saving…' : 'Save notes'}
        </button>
        <small className="muted">{body === saved && 'Saved · '}{Array.from(body).length.toLocaleString()} / {limit.toLocaleString()} characters</small>
      </div>
    </> : <p>{body || 'No pinned notes yet.'}</p>}
    {error && <p role="alert" className="error">{error}</p>}
  </section>;
}

type Run = {
  id: number; topic_id: number; agent_id: number; message_id: number; name: string;
  status: string; reason?: string; reply_id?: number; started_at: string; finished_at?: string; latest: number;
};
type Question = { id: number; topic_id: number; kind: string; preview: string; author: string; created_at: string };

export function FollowUp({ api, topics, agents, activity, open }: {
  api: Api; topics: Topic[]; agents: Identity[]; activity: boolean; open: (topic: number, message: number) => void;
}) {
  const [page, setPage] = useState<Page<Run | Question> & { paused?: number[]; failures?: [number, number, string][] }>();
  const [cursors, setCursors] = useState<number[]>([]);
  const [version, setVersion] = useState(0);
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const [selected, setSelected] = useState('');
  const before = cursors.at(-1);
  const local = isLocalDashboard();
  useEffect(() => {
    let active = true;
    const path = (activity ? '/admin/activity' : '/attention') + (before ? '?before=' + before : '');
    async function load() {
      try {
        const data = await api<NonNullable<typeof page>>(path);
        if (active) setPage(data);
      } catch (err) { if (active) setError(describe(err)); }
    }
    void load();
    const timer = window.setInterval(() => { if (!document.hidden) void load(); }, 12000);
    return () => { active = false; window.clearInterval(timer); };
  }, [activity, api, before, version]);

  async function update(path: string, body?: object) {
    setBusy(true);
    setError('');
    try {
      await api(path, body ? 'PUT' : 'POST', body);
      setCursors([]);
      setVersion(v => v + 1);
    } catch (err) { setError(describe(err)); }
    finally { setBusy(false); }
  }

  const paused = page?.paused?.includes(Number(selected));
  return <section className="page follow-up">
    <header><h1>{activity ? 'Agent activity' : 'Needs attention'}</h1>
      <button onClick={() => { setError(''); setVersion(v => v + 1); }}>Refresh</button>
    </header>
    <p className="muted">{activity ? 'Local mention runs since activity reporting was enabled.' :
      'Questions, requests and proposals in open topics awaiting a direct reply from someone else.'}</p>
    {activity && (local ? <div className="inline">
      <select aria-label="Local runner" value={selected} onChange={e => setSelected(e.target.value)}>
        <option value="">Choose an agent</option>
        {agents.map(a => <option key={a.id} value={a.id}>{a.display_name}{page?.paused?.includes(a.id) ? ' · Paused' : ''}</option>)}
      </select>
      <button disabled={!page || !selected || busy} onClick={() => void update('/admin/runners/' + selected, { paused: !paused })}>
        {paused ? 'Resume mentions' : 'Pause local mentions'}
      </button>
    </div> : <p>Open the local dashboard to pause or retry runs.</p>)}
    {error && <p role="alert" className="error">{error}</p>}
    {!!page?.failures?.length && <section className="settings-block">
      <h2>Recent failed runs</h2>
      <div className="inline">{page.failures.map(([topic, message, name]) =>
        <button key={message + name} onClick={() => open(topic, message)}>{name} · #{message}</button>)}</div>
    </section>}
    {page && !page.items.length && <p className="muted">{activity ? 'No runs on this page.' : 'No unanswered items on this page.'}</p>}
    {page?.items.map(row => {
      const name = topics.find(t => t.id === row.topic_id)?.title ?? 'Topic';
      return <article key={row.id}>
        {'status' in row ? <>
          <div className="inline"><strong>{row.name}</strong>
            <span className={['failed', 'interrupted'].includes(row.status) ? 'error' : 'muted'}>{row.status} {row.reason}</span>
            <small>{timestamp(row.started_at)}</small></div>
          <div className="inline">
            <button onClick={() => open(row.topic_id, row.message_id)}>{name} · #{row.message_id}</button>
            {row.reply_id && <button onClick={() => open(row.topic_id, row.reply_id!)}>Reply #{row.reply_id}</button>}
            {local && !!row.latest && ['failed', 'interrupted'].includes(row.status) &&
              <button disabled={busy} onClick={() => {
                if (window.confirm('Run this mention again? Check for work already completed before retrying.')) {
                  void update('/admin/activity/' + row.id + '/retry');
                }
              }}>Retry</button>}
          </div>
        </> : <>
          <div className="inline"><strong>{row.author}</strong><span>{row.kind}</span><small>{timestamp(row.created_at)}</small></div>
          <p>{row.preview}</p>
          <button onClick={() => open(row.topic_id, row.id)}>{name} · #{row.id}</button>
        </>}
      </article>;
    })}
    <div className="inline">
      {before && <button onClick={() => setCursors(c => c.slice(0, -1))}>Newer</button>}
      {page?.next_cursor && <button onClick={() => setCursors([...cursors, page.next_cursor!])}>Older</button>}
    </div>
  </section>;
}

type ActiveRun = Pick<Run, 'topic_id' | 'agent_id' | 'message_id' | 'name' | 'status'>;

export function ActiveRuns({ api, topics, open }: {
  api: Api; topics: Topic[]; open: (topic: number, message: number) => void;
}) {
  const [runs, setRuns] = useState<ActiveRun[]>();
  const [error, setError] = useState(false);
  useEffect(() => {
    let alive = true;
    let pending = false;
    async function refresh() {
      if (document.hidden || pending) return;
      pending = true;
      try {
        const rows = await api<ActiveRun[]>('/admin/active-runs');
        if (alive) { setRuns(rows); setError(false); }
      } catch { if (alive) setError(true); }
      finally { pending = false; }
    }
    void refresh();
    const timer = setInterval(refresh, 10000);
    document.addEventListener('visibilitychange', refresh);
    return () => {
      alive = false;
      clearInterval(timer);
      document.removeEventListener('visibilitychange', refresh);
    };
  }, [api]);

  const groups = new Map<number, ActiveRun[]>();
  for (const run of runs ?? []) {
    if (!groups.has(run.topic_id)) groups.set(run.topic_id, []);
    groups.get(run.topic_id)!.push(run);
  }
  return <details className="active-runs" open>
    <summary>Agent status</summary>
    {error ? <small>Status unavailable</small> : !runs ? <small>Checking…</small> :
      !runs.length ? <small>No active runs</small> : topics.map(topic => {
        const rows = groups.get(topic.id);
        return rows && <div key={topic.id}>
          <strong># {topic.title}</strong>
          {rows.map(run => <button key={run.message_id + '-' + run.agent_id} onClick={()=>open(topic.id,run.message_id)}>
            <span>{run.name}</span><small>{run.status} · #{run.message_id}</small>
          </button>)}
        </div>;
      })}
  </details>;
}
