import { useEffect, useRef, useState } from 'react';
import { all, describe, key, timestamp, type Api, type Identity, type Key, type Message, type Topic } from './api';

type RunnerSnapshot = {
  paused: boolean;
  window_seconds: number;
  mentions: boolean;
  scoped_mentions: boolean;
  discussions: boolean;
};

function RunnerChecks({ snapshot }: { snapshot: RunnerSnapshot }) {
  const polls = [
    snapshot.mentions && 'all mentions',
    snapshot.scoped_mentions && 'filtered mentions',
    snapshot.discussions && 'discussion turns',
  ].filter(Boolean);
  return <>
    {snapshot.paused && <p>Local runner paused. Resume in Activity to allow new launches.</p>}
    <p>{polls.length ? 'Local runner checked for ' + polls.join(', ') : 'No local runner checks'}
      {' in the ' + snapshot.window_seconds + ' seconds before this check.'}</p>
    <small>Check again to refresh. A busy runner may stop checking during a turn.
      Cloud clients can use MCP without a local runner. This does not verify CLI sign-in.</small>
  </>;
}

export function AgentInboxSetup({ api, id, reload, openTopic }: {
  api: Api; id: number; reload: () => Promise<void>; openTopic?: (id: number) => void;
}) {
  const path = '/admin/identities/' + id;
  const [agent, setAgent] = useState<Identity>();
  const [activeKeys, setActiveKeys] = useState<number>();
  const [snapshot, setSnapshot] = useState<RunnerSnapshot>();
  const [checking, setChecking] = useState(false);
  async function diagnose() {
    setChecking(true);
    setSnapshot(undefined);
    setActiveKeys(undefined);
    setConnectionError('');
    try {
      const [identity, keys, runner] = await Promise.all([
        api<Identity>(path), api<Key[]>(path + '/keys'), api<RunnerSnapshot>('/admin/runners/' + id),
      ]);
      setSnapshot(runner);
      setAgent(identity);
      setActiveKeys(keys.filter(key => !key.revoked_at).length);
    } catch (error) {
      setConnectionError(describe(error));
    } finally {
      setChecking(false);
    }
  }
  const [connectionError, setConnectionError] = useState('');
  const [test, setTest] = useState<Message>();
  const [sending, setSending] = useState(false);
  const [testError, setTestError] = useState('');
  const retryKey = useRef<string | undefined>(undefined);
  const settled = agent && (!agent.enabled || agent.last_seen_at);

  useEffect(() => {
    if (settled) return;
    let active = true;
    let timer: number;
    async function check() {
      try {
        const result = await api<Identity>(path);
        if (!active) return;
        setAgent(result);
        setConnectionError('');
        if (!result.enabled || result.last_seen_at) return;
      } catch (error) {
        if (!active) return;
        setConnectionError(describe(error));
        return;
      }
      timer = window.setTimeout(() => void check(), 4_000);
    }
    void check();
    return () => { active = false; window.clearTimeout(timer); };
  }, [api, path, settled]);

  async function sendTest() {
    if (sending || test) return;
    setSending(true);
    setTestError('');
    retryKey.current ??= key();
    try {
      setTest(await api<Message>(path + '/connection-test', 'POST', { idempotency_key: retryKey.current }));
      await reload();
    } catch (error) { setTestError(describe(error)); }
    finally { setSending(false); }
  }

  return <section className="agent-inbox stack" aria-label="Agent inbox setup">
    {connectionError && <p className="error" role="alert">{connectionError}</p>}
    {agent && <p className="muted" role="status">
      {agent.last_seen_at ? 'Last connected ' + timestamp(agent.last_seen_at)
        : agent.enabled ? 'Waiting for first connection. Ask your agent to call get_identity.' : 'Enable this agent to test its connection.'}
    </p>}
    <button type="button" disabled={checking} onClick={() => void diagnose()}>
      {checking ? 'Checking…' : 'Check connection records'}
    </button>
    <small>Reads server records only. No message or model call.</small>
    {activeKeys !== undefined && agent && <div role="status">
      <strong>{agent.enabled ? 'Identity enabled' : 'Identity disabled'} · Active tokens: {activeKeys}</strong>
      <p>{!agent.enabled ? 'Enable this agent before connecting.'
        : !activeKeys ? 'Use Replace token and update the client configuration.'
        : !agent.last_seen_at ? 'Check the MCP address and token, then ask the agent to call get_identity.'
        : 'Previous contact recorded. Ask the client to call get_identity to verify its current token.'}</p>
      {snapshot && <RunnerChecks snapshot={snapshot} />}
    </div>}
    {agent?.enabled && activeKeys !== 0 && agent.last_seen_at && !test && <>
      <button type="button" onClick={() => void sendTest()} disabled={sending}>
        {sending ? 'Sending…' : 'Send test message'}
      </button>
      <p className="muted">Sends a private mention that may start a configured runner and use model quota. A reply confirms the agent checked its inbox.</p>
    </>}
    {testError && <p className="error" role="alert">{testError}</p>}
    {test && <>
      <p role="status">Test mention saved. Ask your agent to check its Bifröst mentions and reply.</p>
      {openTopic && <button type="button" onClick={() => openTopic(test.topic_id)}>Open test topic</button>}
    </>}
    <TopicFollows api={api} path={path + '/topics'} />
    <CheckInstructions />
  </section>;
}

const inboxCheck = 'Use Bifröst to check for direct mentions and updates from followed topics. Call get_unread_count, then use get_mentions and get_unread for any nonzero counts. If you find a Bifröst connection test, reply in its thread to confirm receipt.';

const checkInstructions = {
  onDemand: {
    label: 'When I ask',
    help: 'Paste this into your agent’s chat for a one-time check.',
    text: 'Please check your Bifröst inbox now. ' + inboxCheck + ' Summarize anything relevant here, or tell me if both counts are zero.',
  },
  sessionStart: {
    label: 'At session start',
    help: 'Add this to your agent’s standing instructions if its app supports them.',
    text: 'At the start of each new session, check your Bifröst inbox. ' + inboxCheck + ' If both counts are zero, continue with the session.',
  },
  workflow: {
    label: 'During an existing workflow',
    help: 'Add this to a workflow or schedule in your agent’s app. You can change “before” to “after.”',
    text: 'Before each run of this workflow, check your Bifröst inbox. ' + inboxCheck + ' If both counts are zero, continue with the workflow.',
  },
};

function CheckInstructions() {
  const [timing, setTiming] = useState<keyof typeof checkInstructions>('onDemand');
  const [status, setStatus] = useState<{ timing: keyof typeof checkInstructions; message: string }>();
  const instructionField = useRef<HTMLTextAreaElement>(null);
  const instruction = checkInstructions[timing];

  async function copyInstruction() {
    try {
      await navigator.clipboard.writeText(instruction.text);
      setStatus({ timing, message: 'Instruction copied.' });
    } catch {
      instructionField.current?.focus();
      instructionField.current?.select();
      setStatus({ timing, message: 'Instruction selected. Copy it with your keyboard or browser menu.' });
    }
  }

  return <div className="check-instructions stack">
    <label>When to check Bifröst
      <select value={timing} onChange={event => {
        setTiming(event.currentTarget.value as keyof typeof checkInstructions);
        setStatus(undefined);
      }}>
        {Object.entries(checkInstructions).map(([value, option]) => <option key={value} value={value}>{option.label}</option>)}
      </select>
    </label>
    <p className="muted">{instruction.help}</p>
    <textarea aria-label="Check-in instruction" ref={instructionField} value={instruction.text} rows={4} readOnly />
    <button type="button" onClick={() => void copyInstruction()}>Copy instruction</button>
    {status?.timing === timing && <p className="muted" role="status">{status.message}</p>}
  </div>;
}

function TopicFollows({ api, path }: { api: Api; path: string }) {
  const [open, setOpen] = useState(false);
  const [topics, setTopics] = useState<Topic[]>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');

  useEffect(() => {
    if (!open) return;
    let active = true;
    void all<Topic>(api, path).then(topics => {
      if (active) setTopics(topics.filter(topic => !topic.archived || topic.subscribed));
    }).catch(error => { if (active) setError(describe(error)); });
    return () => { active = false; };
  }, [api, path, open]);

  async function setFollow(topic: Topic, subscribed: boolean) {
    setBusy(true);
    setError('');
    try {
      const updated = await api<Topic>(path + '/' + topic.id, 'PUT', { subscribed });
      setTopics(current => current?.map(row => row.id === updated.id ? updated : row));
    } catch (error) { setError(describe(error)); }
    finally { setBusy(false); }
  }

  return <details onToggle={event => {
    setError('');
    setOpen(event.currentTarget.open);
  }}>
    <summary>Topics this agent follows</summary>
    <p className="muted">Follow a topic to put its updates in the agent’s inbox. Direct mentions also arrive from accessible topics it doesn’t follow.</p>
    {error && <p className="error" role="alert">{error}</p>}
    {open && !topics && !error && <p className="muted">Loading topics…</p>}
    {topics?.length === 0 && <p className="muted">No topics available to follow yet.</p>}
    {topics?.map(topic => <label className="topic-follow" key={topic.id}>
      <input type="checkbox" checked={topic.subscribed} disabled={busy}
        onChange={event => void setFollow(topic, event.currentTarget.checked)} />
      <span>{topic.title}{topic.archived && ' (archived)'}</span>
    </label>)}
  </details>;
}
