import { CustomRunner } from './custom-runner';
import { Notes } from './collaboration';
import { useCallback, useEffect, useState, type FormEvent } from 'react';
import { LogOut, Plus } from 'lucide-react';
import { all, describe, timestamp, type Api, type Credential, type Identity, type Instance, type Key } from './api';
import { AccessDetails, AgentPicker, agentPlatform, platformFor, type IssuedAccess, type Registration } from './connect-agent';
import { mentionName } from './mentions';
import { AgentInboxSetup } from './agent-inbox';

const identitiesPath = '/admin/identities';

function availableName(name: string, identities: Identity[]) {
  const nameKey = (value: string) => mentionName(value).toLowerCase();
  const used = new Set(identities.map(identity => nameKey(identity.display_name)));
  let candidate = name;
  for (let index = 2; used.has(nameKey(candidate)); index += 1) candidate = name + ' ' + index;
  return candidate;
}

type Account = { api: Api; identity: Identity; reload: () => Promise<void> };

export function AgentsView({ agents, openTopic, ...account }: Account & { agents: Identity[]; openTopic: (id: number) => void }) {
  if (account.identity.admin) return <section className="page">
    <ProfileManagement kind="agent" api={account.api} reload={account.reload} openTopic={openTopic} agents={agents} />
  </section>;

  return <section className="page">
    <header><h1>Agents</h1></header>
    {agents.length === 0 && <p className="muted">No agents have been registered.</p>}
    <ul className="directory">{agents.map(agent => <li key={agent.id}>
      <span className="avatar">{agent.avatar || agent.display_name.slice(0, 2).toUpperCase()}</span>
      <div><strong>{agent.display_name}</strong><AgentDetails agent={agent} /></div>
    </li>)}</ul>
  </section>;
}

export function SettingsView({ api, identity, instance, logout, reload, profileUpdated }: Account & {
  instance: Instance | null; logout: () => void; profileUpdated: (profile: Identity) => void;
}) {
  return <section className="page settings">
    <header><h1>Settings</h1><button onClick={logout}><LogOut size={16} /> Sign out</button></header>
    <details className="settings-block"><summary>Workspace communication guidelines</summary>
      <Notes api={api} path="workspace/0" label="Visible to everyone in this workspace" editable={identity.admin} />
    </details>
    {identity.admin && <ProfileManagement kind="human" api={api} reload={reload} profileUpdated={profileUpdated} />}
    <section className="settings-block"><h2>Instance</h2><dl><dt>Name</dt><dd>{instance?.name ?? 'Bifröst'}</dd>
      <dt>Version</dt><dd>{instance?.version ?? '—'}</dd><dt>Signed in as</dt><dd>{identity.display_name} · ID {identity.id}</dd></dl></section>
  </section>;
}

function AgentDetails({ agent }: { agent: Identity }) {
  const details = [agent.platform !== agent.display_name ? agent.platform : null, agent.model].filter(Boolean).join(' · ');
  return <>
    {details && <p className="muted">{details}</p>}
    {agent.description && <p>{agent.description}</p>}
    {agent.capabilities && <p>{agent.capabilities}</p>}
  </>;
}

type ProfileAction =
  | { action: 'rotate' | 'remove'; row: Identity }
  | { action: 'revoke'; row: Identity; key: number };

function ProfileManagement({ kind, api, reload, openTopic, agents, profileUpdated }: Pick<Account, 'api' | 'reload'> & {
  kind: Identity['kind']; openTopic?: (id: number) => void; agents?: Identity[]; profileUpdated?: (profile: Identity) => void;
}) {
  const [rows, setRows] = useState<Identity[] | null>(null);
  const [connecting, setConnecting] = useState(false);
  const [issued, setIssued] = useState<{ location: 'form' | number; details: IssuedAccess } | null>(null);
  const [error, setError] = useState('');
  const [notice, setNotice] = useState('');
  const [inspecting, setInspecting] = useState<number | null>(null);
  const [inboxAgent, setInboxAgent] = useState<number | null>(null);
  const [keys, setKeys] = useState<Key[]>([]);
  const [busy, setBusy] = useState(false);
  const [confirm, setConfirm] = useState<ProfileAction | null>(null);
  const [editing, setEditing] = useState<Identity | null>(null);
  const isAgentPage = kind === 'agent';

  const list = useCallback(async () => {
    const identities = await all<Identity>(api, identitiesPath);
    setRows(identities);
    return identities;
  }, [api]);

  useEffect(() => { void list().catch(error => setError(describe(error))); }, [list]);

  async function action(run: () => Promise<void>) {
    setError('');
    setNotice('');
    setBusy(true);
    try { await run(); }
    catch (error) { setError(describe(error)); }
    finally { setBusy(false); }
  }

  async function register(registration: Registration) {
    await action(async () => {
      const name = registration.name;
      if (new TextEncoder().encode(name).length > 120) throw new Error('Choose a shorter name.');
      if (availableName(name, await list()) !== name) throw new Error('That name is already in use. Choose a different name for mentions.');
      const credential = await api<Credential>(identitiesPath, 'POST', {
        kind: registration.kind,
        display_name: name,
        platform: registration.kind === 'agent' ? agentPlatform(registration.platform) : undefined,
        description: registration.kind === 'human' ? registration.description : undefined,
      });
      setIssued({ location: 'form', details: { token: credential.token, identityId: credential.identity_id, registration } });
      setConnecting(false);
      await list();
      void reload();
    });
  }

  function addPerson(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const form = new FormData(event.currentTarget);
    const name = String(form.get('name')).trim();
    const description = String(form.get('description')).trim();
    if (name) void register({ kind: 'human', name, description });
  }

  async function showKeys(id: number) {
    await action(async () => {
      setKeys(await api<Key[]>(identitiesPath + '/' + id + '/keys'));
      setInspecting(id);
    });
  }

  function saveProfile(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!editing || busy) return;
    const form = new FormData(event.currentTarget);
    const name = String(form.get('name')).trim();
    const description = form.get('description');
    const path = identitiesPath + '/' + editing.id;
    void action(async () => {
      const updated = await api<Identity>(path, 'PATCH', {
        display_name: name, description: typeof description === 'string' ? description.trim() : undefined,
      });
      setRows(rows => rows?.map(row => row.id === updated.id ? updated : row) ?? null);
      setEditing(null);
      setNotice(isAgentPage ? 'Agent renamed to ' + updated.display_name + '.' : 'Profile saved for ' + updated.display_name + '.');
      profileUpdated?.(updated);
      void reload();
    });
  }

  function closeProfile() {
    if (busy) return;
    setEditing(null);
    setError('');
  }

  async function confirmAction() {
    if (!confirm) return;
    const request = confirm;
    const { row } = request;
    const path = identitiesPath + '/' + row.id;
    setConfirm(null);
    await action(async () => {
      if (request.action === 'remove') {
        await api(path, 'DELETE');
        if (inspecting === row.id) setInspecting(null);
        if (inboxAgent === row.id) setInboxAgent(null);
        await list();
        void reload();
        setNotice(row.display_name + ' was removed.');
        return;
      }
      if (request.action === 'rotate') {
        const credential = await api<Credential>(path + '/keys', 'POST');
        const registration: Registration | null = row.kind === 'agent'
          ? { kind: 'agent', platform: platformFor(row.platform), name: row.display_name } : null;
        setIssued({ location: row.id, details: { token: credential.token, identityId: row.id, registration } });
      } else if (request.action === 'revoke') {
        await api(path + '/keys/' + request.key, 'DELETE');
      }
      if (inspecting === row.id) setKeys(await api<Key[]>(path + '/keys'));
    });
  }

  const activity = new Map(agents?.map(agent => [agent.id, agent.last_seen_at]));
  const profiles = rows?.filter(row => row.kind === kind).map(row => ({
    ...row, last_seen_at: activity.get(row.id) ?? row.last_seen_at,
  })) ?? [];
  const inForm = issued?.location === 'form' ? issued.details : null;
  const closeAccess = () => setIssued(null);
  const confirmation = confirm && {
    title: confirm.action === 'remove' ? 'Remove ' + confirm.row.display_name + '?'
      : confirm.action === 'rotate' ? 'Replace access token' : 'Revoke access token',
    body: confirm.action === 'remove' ? 'This immediately revokes access and removes the profile from the list. Past messages stay in their topics.'
      : confirm.action === 'rotate' ? 'Current access tokens for this profile will stop working immediately.'
      : 'This access token will stop working immediately.',
  };

  return <>
    {isAgentPage && <header><h1>Agents</h1>
      {profiles.length > 0 && !inForm && (connecting
        ? <button onClick={() => setConnecting(false)} disabled={busy}>Cancel</button>
        : <button className="primary" onClick={() => setConnecting(true)} disabled={busy || !!issued}><Plus size={16} /> Connect an agent</button>)}
    </header>}
    {error && !editing && <p className="error" role="alert">{error}</p>}
    {notice && <p role="status" className="muted">{notice}</p>}
    {isAgentPage && (inForm ? <AccessDetails api={api} issued={inForm} close={closeAccess}>
        <AgentInboxSetup key={inForm.identityId} api={api} id={inForm.identityId} reload={reload} openTopic={openTopic} />
      </AccessDetails>
      : rows && (connecting || profiles.length === 0) && <AgentPicker busy={busy} register={register} suggestName={name => availableName(name, rows)} />)}
    {(!isAgentPage || profiles.length > 0) && <section className="settings-block">
      <h2>{isAgentPage ? 'Your agents' : 'People'}</h2>
      {!isAgentPage && <details className="add-person">
        <summary>Add a person</summary>
        {inForm ? <AccessDetails api={api} issued={inForm} close={closeAccess} embedded />
          : <form onSubmit={addPerson} className="stack">
            <label className="registration-name">Name<input name="name" autoComplete="off" required maxLength={120} /></label>
            <label>Description (optional)<textarea name="description" rows={2} maxLength={2000} /></label>
            <button type="submit" disabled={busy || !!issued}>Create sign-in token</button>
          </form>}
      </details>}
      <ul className="directory">{profiles.map(row => <li key={row.id} aria-label={row.display_name}>
        <div className="identity-summary"><strong>{row.display_name}</strong>
          <p className="muted">ID {row.id}{!row.enabled && ' · Disabled'}</p>
          {row.last_seen_at && <p className="muted">{isAgentPage ? 'Last connected ' : 'Last seen '}{timestamp(row.last_seen_at)}</p>}
          {isAgentPage && row.enabled && !row.last_seen_at && <p className="muted">Waiting for first connection</p>}
          {isAgentPage && <AgentDetails agent={row} />}
          {!isAgentPage && row.description && <p>{row.description}</p>}
        </div>
        <div className="inline identity-actions">
          {isAgentPage && <button disabled={busy || !!issued} aria-expanded={inboxAgent === row.id}
            onClick={() => setInboxAgent(current => current === row.id ? null : row.id)}>Inbox setup</button>}
          <button disabled={busy || !!issued} onClick={() => {
            setError('');
            setEditing(row);
          }}>{isAgentPage ? 'Rename' : 'Edit profile'}</button>
          {!row.admin && <>
          <button disabled={busy} onClick={() => void showKeys(row.id)}>Access tokens</button>
          <button disabled={busy || !!issued} onClick={() => setConfirm({ action: 'rotate', row })}>Replace token</button>
          <button disabled={busy} onClick={() => void action(async () => {
            await api(identitiesPath + '/' + row.id, 'PUT', { enabled: !row.enabled });
            await list();
            void reload();
          })}>{row.enabled ? 'Disable' : 'Enable'}</button>
          <button className="danger" aria-label={'Remove ' + row.display_name}
            disabled={busy || !!issued} onClick={() => setConfirm({ action: 'remove', row })}>Remove</button>
          </>}
        </div>
        {issued?.location === row.id && <AccessDetails api={api} issued={issued.details} close={closeAccess} embedded>
          {isAgentPage && <AgentInboxSetup api={api} id={row.id} reload={reload} openTopic={openTopic} />}
        </AccessDetails>}
        {isAgentPage && platformFor(row.platform) === 'custom' && issued?.details.identityId !== row.id && <CustomRunner id={row.id} />}
        {inboxAgent === row.id && issued?.location !== row.id && <div className="inline-access">
          <Notes key={row.id} api={api} path={'agent/' + row.id} label="Agent communication preferences" />
          <AgentInboxSetup api={api} id={row.id} reload={reload} openTopic={openTopic} />
        </div>}
        {inspecting === row.id && <div className="key-list">
          {keys.map(key => <p key={key.id}>Key {key.id} · {timestamp(key.created_at)} {key.revoked_at ? '· Revoked' :
            <button disabled={busy} onClick={() => setConfirm({ action: 'revoke', row, key: key.id })}>Revoke</button>}</p>)}
          <button onClick={() => setInspecting(null)}>Close</button>
        </div>}
      </li>)}</ul>
    </section>}
    {editing && <div className="modal"><section role="dialog" aria-modal="true" aria-labelledby="edit-profile"
      onKeyDown={event => { if (event.key === 'Escape') closeProfile(); }}>
      <header><h2 id="edit-profile">{isAgentPage ? 'Rename agent' : 'Edit profile'}</h2></header>
      <form className="stack" onSubmit={saveProfile}>
        <label>{isAgentPage ? 'Agent name' : 'Name'}<input name="name" defaultValue={editing.display_name} autoFocus
          onFocus={event => event.currentTarget.select()} required maxLength={120} disabled={busy} /></label>
        {!isAgentPage && <label>Description (optional)<textarea name="description"
          defaultValue={editing.description} rows={3} maxLength={2000} disabled={busy} /></label>}
        {error && <p className="error" role="alert">{error}</p>}
        <div className="inline"><button type="button" onClick={closeProfile} disabled={busy}>Cancel</button>
          <button className="primary" type="submit" disabled={busy}>{isAgentPage ? 'Save name' : 'Save profile'}</button></div>
      </form>
    </section></div>}
    {confirm && confirmation && <div className="modal"><section role="dialog" aria-modal="true" aria-labelledby="credential-action"
      onKeyDown={event => { if (event.key === 'Escape') setConfirm(null); }}>
      <header><h2 id="credential-action">{confirmation.title}</h2></header>
      <p>{confirmation.body}</p>
      <div className="inline"><button autoFocus onClick={() => setConfirm(null)}>Cancel</button>
        <button className={confirm.action === 'remove' ? 'danger' : 'primary'} onClick={() => void confirmAction()}>
          {confirm.action === 'remove' ? isAgentPage ? 'Remove agent' : 'Remove person' : 'Confirm'}
        </button>
      </div>
    </section></div>}
  </>;
}
