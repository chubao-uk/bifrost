import { useEffect, useState, type FormEvent } from 'react';
import { describe, type Api } from './api';

export function TopicWorkspace({ api, topicPath }: { api: Api; topicPath: string }) {
  const endpoint = topicPath + '/local-workspace';
  const [saved, setSaved] = useState<string | null>();
  const [path, setPath] = useState('');
  const [notice, setNotice] = useState('');
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let active = true;
    void api<{ path: string | null }>(endpoint).then(result => {
      if (!active) return;
      setSaved(result.path);
      setPath(result.path ?? '');
    }).catch(error => { if (active) setError(describe(error)); });
    return () => { active = false; };
  }, [api, endpoint]);

  async function update(clear: boolean) {
    setBusy(true);
    setError('');
    setNotice('');
    try {
      if (clear) {
        await api(endpoint, 'DELETE');
        setSaved(null);
        setPath('');
        setNotice('Local workspace cleared. Future runs use the runner’s default folder.');
      } else {
        const result = await api<{ path: string }>(endpoint, 'PUT', { path });
        setSaved(result.path);
        setPath(result.path);
        setNotice('Local workspace saved.');
      }
    } catch (error) { setError(describe(error)); }
    finally { setBusy(false); }
  }

  function save(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!busy && saved !== undefined && path.trim() && path !== saved) void update(false);
  }

  return <form className="topic-workspace stack" aria-label="Local workspace" onSubmit={save}>
    <h2>Local workspace</h2>
    <p className="muted">An enabled mention runner will start in this folder. Set up the runner separately to start an agent.</p>
    {saved === undefined && !error && <p role="status">Loading folder…</p>}
    <label>Local folder path<input value={path} onChange={event => {
      setPath(event.currentTarget.value);
      setNotice('');
    }} disabled={busy || saved === undefined} placeholder="/path/to/your/project" required
      autoComplete="off" spellCheck={false} /></label>
    {error && <p className="error" role="alert">{error}</p>}
    {notice && <p role="status">{notice}</p>}
    <div className="inline">
      <button className="primary" disabled={busy || saved === undefined || !path.trim() || path === saved}>Save folder</button>
      {saved && <button type="button" disabled={busy} onClick={() => void update(true)}>Clear folder</button>}
    </div>
  </form>;
}
