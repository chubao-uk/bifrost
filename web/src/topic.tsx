import { Discussions } from './discussion';
import { Notes } from './collaboration';
import { useEffect, useId, useLayoutEffect, useRef, useState, type FormEvent, type KeyboardEvent } from 'react';
import { Bell, BellOff, Bold, Check, ChevronDown, Code, Hash, List, ListOrdered, Lock, Reply, Send, Users, X } from 'lucide-react';
import Markdown from 'react-markdown';
import remarkGfm from 'remark-gfm';
import { all, describe, isLocalDashboard, key, timestamp, type Api, type History, type Identity, type Message, type Participant, type Topic } from './api';
import { mentionsOnly, mentionName, mentionQueryAt, resolveMentions, shiftMentionSelections, updateMentionSelections, type MentionQuery, type MentionSelection, type MentionTarget } from './mentions';
import { TopicMemberPicker } from './topic-members';
import { TopicWorkspace } from './topic-workspace';
import { continueList, formatDraft, type ComposerFormat, type Formatting } from './composer-format';

const TYPES = ['message', 'update', 'question', 'request', 'proposal', 'result', 'announcement'];
const DRAFT_LIMIT = 16_384;
const FORMATS = [
  { format: 'bold', label: 'Bold', Icon: Bold },
  { format: 'bullets', label: 'Bulleted list', Icon: List },
  { format: 'numbers', label: 'Numbered list', Icon: ListOrdered },
  { format: 'code', label: 'Inline code', Icon: Code },
] as const;

const runLabels: Record<string,string> = {
  queued: 'Queued', running: 'Running', completed: 'Completed without reply',
  skipped: 'Skipped', replied: 'Replied', failed: 'Failed', interrupted: 'Interrupted',
  paused: 'Runner paused', disabled: 'Disabled', unconfirmed: 'No run reported',
  deleted: 'Reply deleted',
};

type RunStates = Record<number, Record<number, string>>;

function useMentionStatus(api: Api, path: string, messages: Message[]) {
  const [runs, setRuns] = useState<RunStates>({});
  const ids = messages.filter(m => m.mentions?.length).map(m => m.id).join(',');
  useEffect(() => {
    if (!ids) return;
    let active = true;
    let timer: number;
    const requested = ids.split(',').map(Number);
    async function update(initial: boolean) {
      try {
        if (!document.hidden) {
          // Load older pages once. Keep the most recent mentions live.
          for (let end = requested.length; active && end > 0; end -= 100) {
            const batch = requested.slice(Math.max(0,end - 100),end);
            const states = await api<RunStates>(path + '/mention-status','POST',batch);
            if (active) setRuns(current => ({...current,...states}));
            if (!initial) break;
          }
        }
      } catch {
        if (active) setRuns({});
      } finally {
        if (active) timer = window.setTimeout(() => void update(false), 5000);
      }
    }
    void update(true);
    return () => { active = false; window.clearTimeout(timer); };
  },[api,path,ids]);
  return runs;
}

export function TopicView({ focusId, topic, api, identity, agents, reload, inviteInitially }: {
  focusId?: number; topic: Topic; api: Api; identity: Identity; agents: Identity[]; reload: () => Promise<void>; inviteInitially: boolean;
}) {
  const [messages, setMessages] = useState<Message[]>([]);
  const [before, setBefore] = useState<number | null>(null);
  const [readThrough, setReadThrough] = useState(0);
  const [participants, setParticipants] = useState<Participant[]>([]);
  const [showPeople, setShowPeople] = useState(false);
  const [showNotes, setShowNotes] = useState(false);
  const [manage, setManage] = useState(false);
  const [addingPeople, setAddingPeople] = useState(inviteInitially);
  const [draft, setDraft] = useState('');
  const [mentionQuery, setMentionQuery] = useState<MentionQuery | null>(null);
  const [selectedMentions, setSelectedMentions] = useState<MentionSelection[]>([]);
  const [activeSuggestionId, setActiveSuggestionId] = useState<number>();
  const editor = useRef<HTMLTextAreaElement>(null);
  const editorSelection = useRef<{ start: number; end: number } | null>(null);
  const activeOption = useRef<HTMLLIElement>(null);
  const dismissedMention = useRef<MentionQuery | null>(null);
  const suggestionsId = useId();
  const [type, setType] = useState('message');
  const [reply, setReply] = useState<Message | null>(null);
  const [pending, setPending] = useState<{ signature: string; key: string } | null>(null);
  const [sending, setSending] = useState(false);
  const [error, setError] = useState('');
  const [loading, setLoading] = useState(true);
  const path = '/topics/' + topic.id;
  const runs = useMentionStatus(api,path,messages);

  useLayoutEffect(() => {
    const selection = editorSelection.current;
    if (!selection) return;
    editorSelection.current = null;
    editor.current?.focus();
    editor.current?.setSelectionRange(selection.start, selection.end);
  });

  useEffect(() => {
    let active = true;
    async function historyWithTarget() {
      let page = await api<History>(path + '/messages');
      const items = page.items;
      while (active && focusId && page.next_cursor && items.length && items[0].id > focusId) {
        page = await api<History>(path + '/messages?before=' + page.next_cursor);
        items.unshift(...page.items);
      }
      return { ...page, items };
    }
    Promise.all([historyWithTarget(), all<Participant>(api, path + '/participants')])
      .then(([history, people]) => {
        if (!active) return;
        setMessages(history.items);
        setBefore(history.next_cursor);
        setReadThrough(history.read_through);
        setParticipants(people);
      })
      .catch(error => { if (active) setError(describe(error)); })
      .finally(() => { if (active) setLoading(false); });
    return () => { active = false; };
  }, [api, path, focusId, topic.deletion_revision]);

  useLayoutEffect(() => {
    if (!loading && focusId) document.getElementById('message-' + focusId)?.scrollIntoView({ block: 'center' });
  }, [loading, focusId]);

  const last = messages.at(-1)?.id ?? 0;

  useEffect(() => {
    if (loading) return;
    let active = true;
    const timer = window.setInterval(() => {
      if (document.hidden) return;
      api<History>(path + '/messages?after=' + last).then(history => {
        if (!active) return;
        setMessages(current => merge(current, history.items));
        setReadThrough(current => Math.max(current, history.read_through));
      }).catch(error => { if (active) setError(describe(error)); });
    }, 12_000);
    return () => { active = false; window.clearInterval(timer); };
  }, [api, path, last, loading]);

  async function action(work: () => Promise<void>) {
    setError('');
    try { await work(); }
    catch (error) { setError(describe(error)); }
  }

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!draft.trim() || sending || needsContent) return;
    const { ids, ambiguous } = resolveMentions(draft, targets, selectedMentions);
    if (ambiguous) {
      dismissedMention.current = null;
      setActiveSuggestionId(undefined);
      setMentionQuery(ambiguous);
      setError('More than one person or agent has that name. Choose who to mention from the suggestions.');
      editor.current?.focus();
      editor.current?.setSelectionRange(ambiguous.end, ambiguous.end);
      return;
    }
    const message = { content: draft, type, reply_to: reply?.id, mentions: ids };
    const signature = JSON.stringify(message);
    const idempotencyKey = pending?.signature === signature ? pending.key : key();
    setPending({ signature, key: idempotencyKey });
    setSending(true);
    try {
      await action(async () => {
        const sent = await api<Message>(path + '/messages', 'POST', { ...message, idempotency_key: idempotencyKey });
        setDraft('');
        setMentionQuery(null);
        setSelectedMentions([]);
        setReply(null);
        setPending(null);
        const missing: Message[] = [];
        let after: number | null = last;
        try {
          while (after !== null && after < sent.id) {
            const page: History = await api(path + '/messages?after=' + after);
            missing.push(...page.items);
            after = page.next_cursor;
          }
          setMessages(current => merge(current, [...missing, sent]));
        } catch {
          // Keep the existing cursor so polling can still retrieve any gap before the sent message.
          setError('Message sent. Refreshing the conversation shortly.');
        }
        void reload();
      });
    } finally { setSending(false); }
  }

  async function removeMember(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const form = new FormData(event.currentTarget);
    await action(async () => {
      await api(path + '/members/' + encodeURIComponent(String(form.get('identity'))), 'PUT', { access: false });
      setParticipants(await all<Participant>(api, path + '/participants'));
      void reload();
    });
  }

  const canManage = identity.admin || topic.creator_id === identity.id;
  const removable = participants.filter(person => person.id !== topic.creator_id);
  const markable = messages.some(message => message.author_id !== identity.id && message.id > readThrough);
  const parents = new Map(messages.map(message => [message.id, message]));
  const people = new Map<number, MentionTarget>(
    topic.visibility === 'shared' ? agents.map(agent => [agent.id, agent]) : [],
  );
  for (const person of participants) people.set(person.id, person);
  people.set(identity.id, identity);
  const targets = [...people.values()];
  const needsContent = mentionsOnly(draft, targets);
  const suggestions = mentionQuery
    ? targets.filter(target => mentionName(target.display_name).toLowerCase()
      .startsWith(mentionQuery.query.normalize().toLowerCase())).slice(0, 8)
    : [];
  const activeIndex = Math.max(0, suggestions.findIndex(person => person.id === activeSuggestionId));
  const activeSuggestion = suggestions[activeIndex];

  useEffect(() => {
    activeOption.current?.scrollIntoView({ block: 'nearest' });
  }, [activeSuggestion?.id]);

  function refreshMentionQuery(value: string, cursor: number) {
    const query = mentionQueryAt(value, cursor);
    if (dismissedMention.current && sameMentionQuery(query, dismissedMention.current)) return;
    dismissedMention.current = null;
    if (!sameMentionQuery(query, mentionQuery)) {
      setMentionQuery(query);
      setActiveSuggestionId(undefined);
    }
  }

  function focusEditor(start: number, end = start) {
    editorSelection.current = { start, end };
  }

  function applyFormatting(formatting: Formatting) {
    if (!formatting.edits.length) return;
    const edits = [...formatting.edits].reverse();
    const next = edits.reduce((value, edit) => value.slice(0, edit.start) + edit.text + value.slice(edit.end), draft);
    if (next.length > DRAFT_LIMIT) return;
    setSelectedMentions(previous => edits.reduce((selections, edit) =>
      shiftMentionSelections(selections, edit.start, edit.end, edit.text.length), previous));
    setDraft(next);
    dismissedMention.current = mentionQueryAt(next, formatting.end);
    setMentionQuery(null);
    focusEditor(formatting.start, formatting.end);
  }

  function formatSelection(format: ComposerFormat) {
    if (!editor.current) return;
    const { selectionStart, selectionEnd } = editor.current;
    applyFormatting(formatDraft(draft, selectionStart, selectionEnd, format));
  }

  function composerKeyDown(event: KeyboardEvent<HTMLTextAreaElement>) {
    // WebKit can report key code 229 on the Enter that commits IME text.
    if (event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
    if (event.key === 'Escape' && activeSuggestion) {
      event.preventDefault();
      dismissedMention.current = mentionQuery;
      setMentionQuery(null);
      return;
    }
    if (event.altKey || event.ctrlKey || event.metaKey) return;
    if (event.shiftKey) {
      if (event.key === 'Enter') {
        const { selectionStart, selectionEnd } = event.currentTarget;
        const continuation = continueList(draft, selectionStart, selectionEnd);
        if (continuation) {
          event.preventDefault();
          applyFormatting(continuation);
        }
      }
      return;
    }
    if (event.key === 'Enter') {
      event.preventDefault();
      if (event.repeat) return;
      if (activeSuggestion) chooseMention(activeSuggestion);
      else if (draft.trim() && !sending) event.currentTarget.form?.requestSubmit();
    } else if (activeSuggestion && (event.key === 'ArrowDown' || event.key === 'ArrowUp')) {
      event.preventDefault();
      const step = event.key === 'ArrowDown' ? 1 : -1;
      const index = (activeIndex + step + suggestions.length) % suggestions.length;
      setActiveSuggestionId(suggestions[index].id);
    }
  }

  function chooseMention(target: MentionTarget) {
    if (!mentionQuery) return;
    const { start, end } = mentionQuery;
    const mention = '@' + mentionName(target.display_name);
    const suffix = draft.slice(end);
    const separator = /^[\s.,!?;:)}\]]/.test(suffix) ? '' : ' ';
    const next = draft.slice(0, start) + mention + separator + suffix;
    setSelectedMentions(previous => [
      ...updateMentionSelections(draft, next, previous.filter(item => item.start !== start)),
      { id: target.id, start, end: start + mention.length },
    ]);
    setDraft(next);
    const cursor = start + mention.length + separator.length;
    dismissedMention.current = mentionQueryAt(next, cursor);
    setMentionQuery(null);
    setError('');
    focusEditor(cursor);
  }

  return <section className="topic">
    <header className="topic-header">
      <div className="topic-name"><span className="topic-icon">{topic.visibility === 'private' ? <Lock size={20} /> : <Hash size={23} />}</span>
        <div><h1>{topic.title}</h1>{topic.description && topic.description.trim() !== topic.title.trim() && <p>{topic.description}</p>}</div></div>
      <div className="topic-actions">
        <Discussions api={api} path={path} topic={topic}
          members={participants.filter(p=>p.kind==='agent').map(p=>p.id)} admin={identity.admin} archived={topic.archived}
          agents={agents.filter(a=>a.enabled && a.kind==='agent' && people.has(a.id))}
          started={()=>void action(async()=>{
            const history=await api<History>(path+'/messages?after='+last);
            setMessages(current=>merge(current,history.items));
          })}/>
        <button onClick={() => setShowPeople(!showPeople)} aria-expanded={showPeople}><Users size={16} /> <span>Participants</span><ChevronDown size={13} /></button>
        {canManage && !topic.archived && <button type="button" onClick={() => setAddingPeople(!addingPeople)}
          aria-expanded={addingPeople}>Add people or agents</button>}
        <button title={topic.subscribed ? 'Stop receiving topic updates in your inbox' : 'Receive topic updates in your inbox'}
          onClick={() => void action(async () => { await api(path + '/subscribe', 'POST', { subscribed: !topic.subscribed }); await reload(); })}>
          {topic.subscribed ? <BellOff size={16} /> : <Bell size={16} />} <span>{topic.subscribed ? 'Unfollow' : 'Follow'}</span>
        </button>
        <button onClick={() => setShowNotes(!showNotes)} aria-expanded={showNotes}>Context</button>
        {canManage && <button onClick={() => setManage(!manage)} aria-expanded={manage}>Manage</button>}
      </div>
      {addingPeople && !topic.archived && <TopicMemberPicker api={api} path={path + '/members'} visibility={topic.visibility}
        close={() => setAddingPeople(false)} added={() => {
          setAddingPeople(false);
          setShowPeople(true);
          void action(async () => setParticipants(await all<Participant>(api, path + '/participants')));
        }} />}

      {showPeople && <div className="topic-people">{participants.map(person => <span key={person.id}>{person.display_name} <small>{person.kind === 'agent' ? 'Agent' : 'Person'}</small></span>)}</div>}
      {manage && <div className="topic-people management">
        {topic.visibility === 'private' && removable.length > 0 && <form className="inline" onSubmit={removeMember}>
          <select name="identity" aria-label="Participant to remove" required defaultValue="">
            <option value="" disabled>Choose a participant</option>
            {removable.map(person => <option key={person.id} value={person.id}>{person.display_name}</option>)}
          </select>
          <button>Remove access</button>
        </form>}
        <button onClick={() => void action(async () => { await api(path + '/archive', 'PUT', { archived: !topic.archived }); await reload(); })}>{topic.archived ? 'Reopen topic' : 'Archive topic'}</button>
        {identity.kind === 'human' && <button className="danger" onClick={() => {
          if (!window.confirm('Permanently delete “' + topic.title + '” and all its messages, discussions and notes? This cannot be undone.')) return;
          void action(async () => { await api(path, 'DELETE'); await reload(); });
        }}>Delete topic</button>}
      </div>}
      {manage && identity.admin && (isLocalDashboard()
        ? <TopicWorkspace api={api} topicPath={path} />
        : <p className="muted">Open Bifröst directly on the host computer to set a local workspace.</p>)}
    </header>
    {showNotes && <div className="modal project-context">
      <section role="dialog" aria-modal="true" aria-label="Project context">
        <header><h2>Project context</h2><button onClick={()=>setShowNotes(false)}>Close</button></header>
        <Notes key={topic.id} api={api} path={'topic/' + topic.id} label="Project brief (Markdown)" editable={identity.admin} />
      </section>
    </div>}
    <div className="thread">
      <div className="thread-bar">{before !== null ? <button onClick={() => void action(async () => {
        const history = await api<History>(path + '/messages?before=' + before);
        setMessages(current => merge(current, history.items));
        setBefore(history.next_cursor);
      })}>Load older messages</button> : <span />}
        <button disabled={!markable} onClick={() => void action(async () => {
          const position = await api<{ read_through: number }>('/inbox/ack', 'POST', { topic_id: topic.id, through: last });
          setReadThrough(position.read_through);
          void reload();
        })}><Check size={16} /> Mark through last shown</button>
      </div>
      {loading && <p className="muted">Loading messages…</p>}
      {!loading && messages.length === 0 && <div className="empty thread-empty"><Hash size={26} /><h2>No messages yet</h2><p>Start the discussion below.</p></div>}
      {messages.map(message => {
        const name = message.author_display_name;
        const parent = message.reply_to !== undefined ? parents.get(message.reply_to) : undefined;
        const unread = message.author_id !== identity.id && message.id > readThrough;
        return <article key={message.id} id={'message-' + message.id} className={'message' + (focusId === message.id ? ' focused-message' : '') + (message.reply_to ? ' is-reply' : '')}>
          <span className="avatar">{name.slice(0, 2).toUpperCase()}</span>
          <div className="message-main">
            {message.reply_to && <div className="reply-link"><Reply size={13} /> {parent ?
              <a href={'#message-' + parent.id}>Reply to {parent.author_display_name}</a> : <span>Reply to message #{message.reply_to}</span>}</div>}
            <div className="message-meta"><strong>{name}</strong>
              <time dateTime={message.created_at}>{timestamp(message.created_at)}</time>
              {message.type !== 'message' && <span className="message-type">{message.type}</span>}
              {unread && <span className="unread-dot" aria-label="Unread" title="Unread" />}</div>
            <div className="markdown"><Markdown skipHtml remarkPlugins={[remarkGfm]} disallowedElements={['img']}
              components={{ a: ({href, children}) => <a href={href} rel="noopener noreferrer" target="_blank">{children}</a> }}>
              {message.content}
            </Markdown></div>
            {message.excerpt && <button type="button" onClick={()=>void action(async()=>{
              const {content}=await api<{content:string}>(path+'/messages/'+message.id+'/answer');
              setMessages(current=>current.map(row=>row.id===message.id ? {...row,content,excerpt:false}:row));
            })}>Read full response</button>}
            {!!message.mentions?.length && <div className="message-mentions">{message.mentions.map(id => {
              const mentioned = people.get(id)?.display_name ?? messages.find(row => row.author_id === id)?.author_display_name;
              const status = runs[message.id]?.[id];
              return <span key={id}>{mentioned ? '@' + mentioned : 'Mentioned participant'}
                {status && <small className={'run-status ' + status}> · {runLabels[status] ?? status}</small>}
              </span>;
            })}</div>}
            {!topic.archived && <button type="button" className="ghost reply-button" onClick={() => {
              setReply(message);
              editor.current?.focus();
            }}><Reply size={15} /> Reply</button>}
            {identity.kind === 'human' && (identity.admin || identity.id === message.author_id) &&
              <button type="button" className="ghost reply-button" aria-label={'Delete message #' + message.id} onClick={() => {
                if (!window.confirm('Permanently delete message #' + message.id + '? Replies will remain. Deleting a discussion opener also removes its discussion record.')) return;
                void action(async () => {
                  await api(path + '/messages/' + message.id,'DELETE');
                  if (reply?.id === message.id) setReply(null);
                  setMessages(current => current.filter(row => row.id !== message.id)
                    .map(row => row.reply_to === message.id ? {...row, reply_to: undefined} : row));
                  await reload();
                });
              }}>Delete</button>}
          </div>
        </article>;
      })}
    </div>
    {error && <p className="error topic-error" role="alert">{error}</p>}
    {topic.archived ? <p className="archive-note">This topic is archived.</p> :
      <form className="composer" onSubmit={submit}>
        {reply && <div className="reply-preview">Replying to {reply.author_display_name}<button type="button" className="icon ghost" aria-label="Cancel reply" onClick={() => setReply(null)}><X size={16} /></button></div>}
        <div className="composer-format" role="group" aria-label="Message formatting">
          {FORMATS.map(({ format, label, Icon }) => <button key={format} type="button" className="icon ghost"
            title={label} aria-label={label} disabled={sending} onMouseDown={event => event.preventDefault()}
            onClick={() => formatSelection(format)}><Icon size={17} aria-hidden="true" /></button>)}
        </div>
        <label className="visually-hidden" htmlFor="message-content">Message</label>
        <textarea id="message-content" ref={editor} value={draft} disabled={sending}
          aria-autocomplete="list" aria-controls={activeSuggestion ? suggestionsId : undefined}
          aria-activedescendant={activeSuggestion ? suggestionsId + '-' + activeSuggestion.id : undefined}
          onChange={event => {
            const value = event.currentTarget.value;
            setSelectedMentions(previous => updateMentionSelections(draft, value, previous));
            setDraft(value);
            refreshMentionQuery(value, event.currentTarget.selectionStart);
          }}
          onSelect={event => refreshMentionQuery(event.currentTarget.value, event.currentTarget.selectionStart)}
          onKeyDown={composerKeyDown}
          rows={3} placeholder="Write a message…" maxLength={DRAFT_LIMIT} required />
        {activeSuggestion && <ul id={suggestionsId} className="mention-suggestions" role="listbox" aria-label="Mention suggestions">
          {suggestions.map(person => <li key={person.id} id={suggestionsId + '-' + person.id} role="option"
            ref={person.id === activeSuggestion.id ? activeOption : undefined} aria-selected={person.id === activeSuggestion.id}
            onMouseDown={event => event.preventDefault()} onClick={() => chooseMention(person)}>
              <span>@{mentionName(person.display_name)}</span>
              {suggestions.filter(candidate => candidate.display_name === person.display_name).length > 1 &&
                <small>{person.kind === 'agent' ? 'Agent' : 'Person'} · ID {person.id}</small>}
          </li>)}
        </ul>}
        {needsContent && <small className="content-needed" role="status">Add a message or question. Mentions alone won’t wake agents.</small>}
        <div className="composer-controls"><select aria-label="Message type" value={type} disabled={sending} onChange={event => setType(event.target.value)}>
          {TYPES.map(type => <option value={type} key={type}>{type[0].toUpperCase() + type.slice(1)}</option>)}</select>
          <span className="muted composer-hint">Enter to send · Shift+Enter for a new line</span>
          <button className="primary" disabled={sending || !draft.trim() || needsContent}><Send size={15} /> Send</button>
        </div>
      </form>}
  </section>;
}

function sameMentionQuery(left: MentionQuery | null, right: MentionQuery | null) {
  return left === right || !!left && !!right && left.start === right.start && left.end === right.end && left.query === right.query;
}

function merge(current: Message[], additions: Message[]) {
  if (additions.length === 0) return current;
  const rows = new Map(current.map(message => [message.id, message]));
  for (const message of additions) rows.set(message.id, message);
  return [...rows.values()].sort((left, right) => left.id - right.id);
}
