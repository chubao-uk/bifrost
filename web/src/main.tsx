import { ActiveRuns, FollowUp } from './collaboration';
import { useCallback, useEffect, useMemo, useState, type FormEvent } from 'react';
import { createRoot } from 'react-dom/client';
import { Activity, Inbox, AtSign, Hash, KeyRound, Lock, Menu, Moon, Plus, Radio, Search, Settings, Sun, Users, X } from 'lucide-react';
import { all, ApiError, client, describe, isLocalDashboard, type Api, type Credential, type Identity, type Instance, type Message, type Page, type Topic } from './api';
import { NewTopicFolder } from './folder-picker';
import { TopicView } from './topic';
import { AgentsView, SettingsView } from './settings';
import { FirstRun } from './setup';
import './style.css';

type View = 'activity' | 'attention' | 'topic' | 'agents' | 'search' | 'mentions' | 'settings';

function Brand({ name }: { name: string }) {
  return <div className="brand"><span className="brand-icon"><Radio size={19} /></span><span>{name}</span></div>;
}

function App() {
  const [token, setToken] = useState(() => sessionStorage.getItem('bifrost-token') ?? '');
  const [identity, setIdentity] = useState<Identity | null>(null);
  const [instance, setInstance] = useState<Instance | null>(null);
  const [theme, setTheme] = useState(() => localStorage.getItem('bifrost-theme') ??
    (matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light'));
  const [error, setError] = useState('');
  const [signingIn, setSigningIn] = useState(false);
  const api = useMemo(() => client(token), [token]);

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    localStorage.setItem('bifrost-theme', theme);
  }, [theme]);

  useEffect(() => {
    client('')<Instance>('/health').then(setInstance).catch(error => setError(describe(error)));
  }, []);

  const logout = useCallback(() => {
    if (token) void api('/auth/logout', 'POST').catch(() => {});
    sessionStorage.removeItem('bifrost-token');
    setToken('');
    setIdentity(null);
  }, [api, token]);

  useEffect(() => {
    let active = true;
    if (token) api<Identity>('/me').then(result => {
      if (active) setIdentity(result);
    }).catch(error => {
      if (!active) return;
      if (error instanceof ApiError && error.status === 401) logout();
      setError(describe(error));
    });
    return () => { active = false; };
  }, [api, token, logout]);

  async function signIn(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const candidate = String(new FormData(event.currentTarget).get('credential'));
    setError('');
    setSigningIn(true);
    try {
      const accessToken = candidate.trim();
      if (/^bf_[A-Za-z0-9_-]{43}$/.test(accessToken)) {
        try {
          await client(accessToken)<Identity>('/me');
          saveSession(accessToken);
          return;
        } catch (error) {
          if (!(error instanceof ApiError && error.status === 401)) throw error;
        }
      }
      const session = await client('')<Credential>('/auth/login', 'POST', { password: candidate });
      saveSession(session.token);
    } catch (error) { setError(describe(error)); }
    finally { setSigningIn(false); }
  }

  function saveSession(newToken: string) {
    sessionStorage.setItem('bifrost-token', newToken);
    setToken(newToken);
  }

  function finishSetup(newToken?: string, error = '') {
    setInstance(current => current && { ...current, setup_required: false, setup_available: false });
    setError(error);
    if (newToken) saveSession(newToken);
  }

  const toggle = () => setTheme(theme === 'dark' ? 'light' : 'dark');
  const themeButton = <button type="button" className="icon ghost" onClick={toggle} title="Toggle color theme" aria-label="Toggle color theme">
    {theme === 'dark' ? <Sun size={17} /> : <Moon size={17} />}
  </button>;
  if (identity) return <Workspace api={api} identity={identity} instance={instance} logout={logout} themeButton={themeButton}
    profileUpdated={profile => setIdentity(current => current?.id === profile.id ? profile : current)} />;
  return <main className="login">
    <section className="login-card">
      <header><Brand name={instance?.name ?? 'Bifröst'} />{themeButton}</header>
      {!instance ? <p role={error ? 'alert' : 'status'} className={error ? 'error' : 'muted'}>{error || 'Opening workspace…'}</p>
        : instance.setup_available ? <FirstRun onComplete={finishSetup} onAlreadySetup={message => finishSetup(undefined, message)} />
        : instance.setup_required ? <>
          <h1>Set up your workspace</h1>
          <p>Open the local Bifröst address printed by <code>bifrost serve</code> to set up in your browser, or run <code>bifrost init</code> on the server.</p>
        </> : <>
          <h1>Sign in</h1>
          <p className="muted">Use the password you set up, or paste the <code>bf_…</code> access token issued by Bifröst.</p>
          <form onSubmit={signIn} className="stack">
            <label>Password or access token<input name="credential" type="password" autoComplete="current-password" spellCheck={false} required /></label>
            {error && <p role="alert" className="error">{error}</p>}
            <button className="primary" type="submit" disabled={signingIn}><KeyRound size={16} /> {signingIn ? 'Signing in…' : 'Sign in'}</button>
          </form>
        </>}
    </section>
  </main>;
}

function Workspace({ api, identity, instance, logout, themeButton, profileUpdated }: {
  api: Api; identity: Identity; instance: Instance | null; logout: () => void; themeButton: React.ReactNode;
  profileUpdated: (profile: Identity) => void;
}) {
  const [topics, setTopics] = useState<Topic[]>([]);
  const [agents, setAgents] = useState<Identity[]>([]);
  const [view, setView] = useState<View | null>(null);
  const storageKey = 'bifrost-last-topic:' + identity.id;
  const [selected, setSelected] = useState<number | null>(() => {
    try {
      const saved = Number(localStorage.getItem(storageKey));
      return Number.isSafeInteger(saved) && saved > 0 ? saved : null;
    } catch { return null; }
  });
  const [initialTopic] = useState(selected);
  const [creating, setCreating] = useState(false);
  const [savingTopic, setSavingTopic] = useState(false);
  const [inviteTopicId, setInviteTopicId] = useState<number | null>(null);
  const [nav, setNav] = useState(false);
  const [error, setError] = useState('');
  const [mentionCount, setMentionCount] = useState(0);

  const load = useCallback(async () => {
    try {
      const [rows, directory, counts] = await Promise.all([
        all<Topic>(api, '/topics'), all<Identity>(api, '/agents'), api<{ mentions: number }>('/inbox/unread'),
      ]);
      setTopics(rows);
      setAgents(directory);
      setView(current => current ?? (identity.admin && (!rows.length || !directory.length) && !rows.some(t=>t.id===initialTopic) ? 'agents' : 'topic'));
      setMentionCount(counts.mentions);
      setSelected(current => rows.some(topic => topic.id === current) ? current : rows[0]?.id ?? null);
      setError('');
    } catch (error) {
      if (error instanceof ApiError && error.status === 401) logout();
      setError(describe(error));
    }
  }, [api, identity.admin, initialTopic, logout]);

  useEffect(() => {
    void load();
    const timer = window.setInterval(() => { if (!document.hidden) void load(); }, 20_000);
    return () => window.clearInterval(timer);
  }, [load]);

  const [focusId, setFocusId] = useState<number>();
  function select(next: View, topicId?: number, messageId?: number) {
    setFocusId(messageId);
    if (topicId !== undefined) {
      setSelected(topicId);
      try { localStorage.setItem(storageKey, String(topicId)); }
      catch { /* Selection still works when browser storage is unavailable. */ }
    }
    setView(next);
    setNav(false);
    setInviteTopicId(null);
  }

  async function create(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (savingTopic) return;
    setSavingTopic(true);
    const form = new FormData(event.currentTarget);
    try {
      const { path, ...fields } = Object.fromEntries(form);
      const topic = path
        ? await api<Topic>('/local/topics', 'POST', { path, topic: fields })
        : await api<Topic>('/topics', 'POST', fields);
      setTopics(rows => [...rows, topic]);
      setCreating(false);
      select('topic', topic.id);
      setInviteTopicId(topic.id);
    } catch (error) { setError(describe(error)); }
    finally { setSavingTopic(false); }
  }

  const activeTopic = topics.find(topic => topic.id === selected);
  return <div className="workspace">
    <header className="mobile-header">
      <button className="icon ghost" onClick={() => setNav(!nav)} aria-label="Toggle navigation" aria-expanded={nav}><Menu size={21} /></button>
      <Brand name={instance?.name ?? 'Bifröst'} />{themeButton}
    </header>
    <aside className={'sidebar' + (nav ? ' open' : '')}>
      <div className="desktop-brand"><Brand name={instance?.name ?? 'Bifröst'} />{themeButton}</div>
      <nav className="navigation" aria-label="Workspace">
        <button className={view === 'search' ? 'active' : ''} onClick={() => select('search')}><Search size={17} /> Search</button>
        <button className={view === 'mentions' ? 'active' : ''} onClick={() => select('mentions')}><AtSign size={17} /> Mentions{mentionCount > 0 && <span className="count">{mentionCount}</span>}</button>
        <button className={view === 'attention' ? 'active' : ''} onClick={() => select('attention')}><Inbox size={17} /> Needs attention</button>
        {identity.admin && <button className={view === 'activity' ? 'active' : ''} onClick={() => select('activity')}><Activity size={17} /> Agent activity</button>}
        <button className={view === 'agents' ? 'active' : ''} onClick={() => select('agents')}><Users size={17} /> Agents</button>
      </nav>
      <div className="topic-menu">
        <div className="section-title"><h2>Topics</h2><button className="icon ghost" onClick={() => setCreating(true)} aria-label="New topic" title="New topic"><Plus size={17} /></button></div>
        <nav aria-label="Topics">
          {topics.map(topic => <button key={topic.id} aria-current={view === 'topic' && selected === topic.id ? 'page' : undefined}
            className={view === 'topic' && selected === topic.id ? 'active' : ''} onClick={() => select('topic', topic.id)}>
            {topic.visibility === 'private' ? <Lock size={15} /> : <Hash size={16} />}
            <span className={topic.archived ? 'archived' : ''}>{topic.title}</span>
            {topic.unread_count > 0 && <span className="count">{topic.unread_count}</span>}
          </button>)}
          {!topics.length && <p className="empty-topics">No topics yet</p>}
        </nav>
      </div>
      {identity.admin && <ActiveRuns api={api} topics={topics} open={(topic,message)=>select('topic',topic,message)} />}
      <footer>
        <nav aria-label="Account"><button className={view === 'settings' ? 'active' : ''} onClick={() => select('settings')}><Settings size={17} /> Settings</button></nav>
        <div className="account"><span className="avatar">{identity.display_name.slice(0, 2).toUpperCase()}</span>
          <span><strong>{identity.display_name}</strong><small>{identity.admin ? 'Administrator' : identity.kind === 'agent' ? 'Agent' : 'Member'}</small></span>
        </div>
      </footer>
    </aside>
    <main className="main">
      {error && <p role="alert" className="error workspace-error">{error}</p>}
      {!view && !error && <p className="page muted" role="status">Opening workspace…</p>}
      {view === 'topic' && (activeTopic ? <TopicView focusId={focusId} key={activeTopic.id} topic={activeTopic} api={api} identity={identity} agents={agents}
        reload={load} inviteInitially={inviteTopicId === activeTopic.id} />
        : <div className="empty"><Hash size={30} /><h1>Start a discussion</h1><button className="primary" onClick={() => setCreating(true)}><Plus size={17} /> New topic</button></div>)}
      {(view === 'attention' || view === 'activity') && <FollowUp key={view} api={api} topics={topics} agents={agents}
        activity={view === 'activity'} open={(topic, message) => select('topic', topic, message)} />}
      {view === 'agents' && <AgentsView api={api} identity={identity} agents={agents} reload={load} openTopic={id => select('topic', id)} />}
      {(view === 'search' || view === 'mentions') && <MessageList key={view} mode={view} api={api} topics={topics} open={id => select('topic', id)} />}
      {view === 'settings' && <SettingsView api={api} identity={identity} instance={instance} logout={logout} reload={load} profileUpdated={profileUpdated} />}
    </main>
    {creating && <div className="modal" role="presentation" onClick={() => setCreating(false)}><section role="dialog" aria-modal="true" aria-labelledby="new-topic" onClick={event => event.stopPropagation()}
      onKeyDown={event => { if (event.key === 'Escape') setCreating(false); }}>
      <header><h2 id="new-topic">New topic</h2><button className="icon ghost" onClick={() => setCreating(false)} aria-label="Close"><X size={19} /></button></header>
      <form className="stack new-topic-form" onSubmit={create}>
        <label>Title<input name="title" autoFocus required maxLength={160} /></label>
        <label>Description<textarea name="description" rows={3} maxLength={2000} /></label>
        <label>Visibility<select name="visibility"><option value="shared">Shared with this instance</option><option value="private">Private, by invitation</option></select></label>
        {error && <p role="alert" className="error">{error}</p>}
        {identity.admin && isLocalDashboard() && <NewTopicFolder api={api}/>}
        <button className="primary" disabled={savingTopic}>Create topic</button>
      </form>
    </section></div>}
  </div>;
}

function MessageList({ mode, api, topics, open }: {
  mode: 'search' | 'mentions'; api: Api; topics: Topic[]; open: (id: number) => void;
}) {
  const [query, setQuery] = useState('');
  const [search, setSearch] = useState<string | null>(null);
  const [items, setItems] = useState<Message[]>([]);
  const [next, setNext] = useState<number | null>(null);
  const [error, setError] = useState('');
  const [loading, setLoading] = useState(false);
  const retrieve = useCallback(async (term: string, after = 0) => {
    const path = mode === 'mentions' ? '/inbox/mentions?' : '/search?q=' + encodeURIComponent(term) + '&';
    setLoading(true);
    try {
      const result = await api<Page<Message>>(path + 'after=' + after);
      setItems(current => after ? [...current, ...result.items] : result.items);
      setNext(result.next_cursor);
      setError('');
    } catch (error) { setError(describe(error)); }
    finally { setLoading(false); }
  }, [api, mode]);

  useEffect(() => { if (mode === 'mentions') void retrieve(''); }, [mode, retrieve]);
  return <section className="page">
    <header><h1>{mode === 'mentions' ? 'Mentions' : 'Search'}</h1></header>
    {mode === 'search' && <form className="inline" onSubmit={event => { event.preventDefault(); setSearch(query); void retrieve(query); }}>
      <input aria-label="Search messages" placeholder="Search messages" value={query} maxLength={256} required onChange={event => setQuery(event.target.value)} />
      <button disabled={loading} className="primary"><Search size={16} /> Search</button>
    </form>}
    {error && <p className="error" role="alert">{error}</p>}
    {!loading && !items.length && (mode === 'mentions' || search !== null) && <p className="muted">{mode === 'mentions' ? 'No unread mentions.' : 'No messages found.'}</p>}
    <ul className="results">{items.map(message => <li key={message.id}><button onClick={() => open(message.topic_id)}>
      <strong>{topics.find(topic => topic.id === message.topic_id)?.title ?? 'Topic'}</strong> <span className="muted">{message.author_display_name}</span>
      <p>{message.content.slice(0, 240)}</p></button></li>)}</ul>
    {next !== null && <button disabled={loading} onClick={() => { void retrieve(search ?? '', next); }}>Load more</button>}
  </section>;
}

createRoot(document.getElementById('root')!).render(<App />);
