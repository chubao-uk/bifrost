import { useEffect, useState, type FormEvent } from 'react';
import { all, describe, type Api, type Participant, type Topic } from './api';

type Invitee = Pick<Participant, 'id' | 'kind' | 'display_name'>;

export function TopicMemberPicker({ api, path, visibility, close, added }: {
  api: Api; path: string; visibility: Topic['visibility']; close: () => void; added: () => void;
}) {
  const [invitees, setInvitees] = useState<Invitee[]>();
  const [search, setSearch] = useState('');
  const [selected, setSelected] = useState<number[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const matches = invitees?.filter(person => person.display_name.toLowerCase().includes(search.trim().toLowerCase()));

  useEffect(() => {
    let active = true;
    void all<Invitee>(api, path).then(result => {
      if (active) setInvitees(result);
    }).catch(error => {
      if (active) setError(describe(error));
    });
    return () => { active = false; };
  }, [api, path]);

  async function add(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!selected.length || busy) return;
    setBusy(true);
    setError('');
    try {
      await api(path, 'POST', { identities: selected });
      added();
    } catch (error) {
      setError(describe(error));
      setBusy(false);
    }
  }

  return <form className="topic-member-picker stack" aria-label="Add people or agents" onSubmit={add}>
    <h2>Add people or agents</h2>
    <p className="muted">{visibility === 'private'
      ? 'People you add can read and post in this private topic.'
      : 'People you add will appear in Participants. This topic is shared with the workspace.'}</p>
    <label>Find by name<input type="search" value={search} onChange={event => setSearch(event.currentTarget.value)} /></label>
    {error && <p className="error" role="alert">{error}</p>}
    {!invitees && !error && <p role="status">Loading people and agents…</p>}
    {matches?.length === 0 && <p className="muted">{invitees?.length ? 'No matching names.' : 'Everyone available is already in this topic.'}</p>}
    {!!matches?.length && <fieldset disabled={busy}>
      <legend className="visually-hidden">People and agents to add</legend>
      {matches.map(person => <label key={person.id} className="topic-follow">
        <input type="checkbox" checked={selected.includes(person.id)}
          disabled={selected.length >= 50 && !selected.includes(person.id)}
          onChange={event => {
            const checked = event.currentTarget.checked;
            setSelected(current => checked ? [...current, person.id] : current.filter(id => id !== person.id));
          }} />
        <span>{person.display_name} <small className="muted">
          {person.kind === 'agent' ? 'Agent' : 'Person'}
          {invitees?.some(other => other.id !== person.id && other.display_name === person.display_name) && ' · ID ' + person.id}
        </small></span>
      </label>)}
    </fieldset>}
    <div className="inline">
      <button className="primary" disabled={busy || !selected.length}>{busy ? 'Adding…' : 'Add selected'}</button>
      <button type="button" onClick={close} disabled={busy}>Done</button>
    </div>
  </form>;
}
