import { CustomRunner } from './custom-runner';
import { useEffect, useRef, useState, type FormEvent, type ReactNode } from 'react';
import { Bot, Copy, Globe, Orbit, Plug, Plus, Sparkles, Terminal } from 'lucide-react';
import { describe, isLocalDashboard, type Api } from './api';

const platforms = {
  codex: {
    name: 'Codex CLI', description: 'OpenAI’s coding agent in your terminal', Icon: Terminal,
    guide: 'https://learn.chatgpt.com/docs/extend/mcp',
  },
  hermes: {
    name: 'Hermes', description: 'Nous Research’s agent', Icon: Bot,
    guide: 'https://github.com/NousResearch/hermes-agent/blob/main/apps/docs/content/en/reference/mcp-config-reference.md',
  },
  antigravity: {
    name: 'Antigravity', description: 'Google’s coding agent', Icon: Orbit,
    guide: 'https://antigravity.google/docs/mcp/',
  },
  grok: {
    name: 'Grok Bot', description: 'Connect through Grok Bot’s custom connectors', Icon: Globe,
    guide: 'https://docs.grok.com/grok-bot/computer-and-apps',
  },
  muse: {
    name: 'Muse', description: 'Use the Meta Muse connector platform', Icon: Bot,
    guide: 'https://platform.muse.ai/docs',
  },
  dots: {
    name: 'ChatGPT Dots', description: 'Connect through a private ChatGPT plugin', Icon: Sparkles,
    guide: 'https://developers.openai.com/api/docs/guides/secure-mcp-tunnels',
  },
  custom: {
    name: 'Custom agent', description: 'Your own CLI, wrapper or MCP integration', Icon: Plug,
    guide: null,
  },
} as const;

type Platform = keyof typeof platforms;
const platformKeys = Object.keys(platforms) as Platform[];

export type Registration =
  | { kind: 'agent'; platform: Platform; name: string }
  | { kind: 'human'; name: string; description?: string };

export type IssuedAccess = { token: string; identityId: number; registration: Registration | null };

export function agentPlatform(platform: Platform) {
  return platform === 'custom' ? undefined : platforms[platform].name;
}

export function platformFor(name?: string): Platform {
  return platformKeys.find(platform => platforms[platform].name === name) ?? 'custom';
}

export function AgentPicker({ busy, register, suggestName }: {
  busy: boolean;
  register: (input: Registration) => Promise<void>;
  suggestName: (name: string) => string;
}) {
  const [selected, setSelected] = useState<Platform | null>(null);
  const [name, setName] = useState('');

  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (selected) {
      const displayName = name.trim();
      if (displayName) void register({ kind: 'agent', platform: selected, name: displayName });
    }
  }

  return <section className="settings-block connect-agent">
    <h2>Choose an agent to connect</h2>
    <p className="muted">Choose the app you already use, then give your agent a name for conversations and @mentions.</p>
    <form className="stack" onSubmit={submit}>
      <fieldset className="agent-options" aria-label="Agent to connect" disabled={busy}>
        {platformKeys.map(id => {
          const { name, description, Icon } = platforms[id];
          return <label key={id} className="agent-option">
            <input className="visually-hidden" type="radio" name="agent-platform" value={id}
              checked={selected === id} onChange={() => {
                setSelected(id);
                setName(id === 'custom' ? '' : suggestName(name));
              }} />
            <span className="agent-option-icon"><Icon size={19} aria-hidden="true" /></span>
            <span><strong>{name}</strong><small>{description}</small></span>
          </label>;
        })}
      </fieldset>
      {(selected === 'muse' || selected === 'dots' || selected === 'grok') && <div className="connection-guide">
        <p><strong>Private HTTPS requires Tailscale.</strong> Set up <a href="https://tailscale.com/docs/features/tailscale-serve" target="_blank" rel="noreferrer">Tailscale Serve</a> on the Bifröst host. The agent’s MCP client must be able to reach your tailnet.</p>
        {selected === 'dots' && <p>For automatic mentions, install Bifröst as a ChatGPT plugin your Dot can access from the cloud. A local CLI connection alone cannot start event-triggered tasks.</p>}
      </div>}
      {selected && <label className="registration-name">Agent name
        <input value={name} onChange={event => setName(event.target.value)} maxLength={120} autoComplete="off"
          placeholder="e.g. Research assistant" disabled={busy} required />
      </label>}
      {selected && <button className="primary" disabled={busy || !name.trim()}>
        <Plus size={16} /> {busy ? 'Adding agent…' : 'Add agent'}
      </button>}
    </form>
  </section>;
}

type LocalConnection = { name: string; command?: string[] };

export function AccessDetails({ api, issued, close, embedded = false, children }: {
  api: Api; issued: IssuedAccess; close: () => void; embedded?: boolean; children?: ReactNode;
}) {
  const { registration, token, identityId } = issued;
  const heading = useRef<HTMLHeadingElement>(null);
  const tokenField = useRef<HTMLInputElement>(null);
  const addressField = useRef<HTMLInputElement>(null);
  const [showToken, setShowToken] = useState(false);
  const [copyStatus, setCopyStatus] = useState('');
  const [error, setError] = useState('');
  const [installing, setInstalling] = useState(false);
  const [connection, setConnection] = useState<LocalConnection | null>(null);
  const address = window.location.origin + '/mcp';
  const [remoteAddress, setRemoteAddress] = useState(() => window.location.protocol === 'https:' ? address : '');
  const agent = registration?.kind === 'agent' ? registration : null;
  const platform = agent?.platform;
  const cli = platform === 'codex' || platform === 'hermes' || platform === 'antigravity';
  const remote = platform === 'grok' || platform === 'muse' || platform === 'dots';
  const localBrowser = isLocalDashboard();
  const quickSetup = localBrowser && (cli || platform === 'dots');
  const guide = platform ? platforms[platform].guide : null;
  const bridgeCommand = connection?.command?.map(argument => "'" + argument.replaceAll("'", "'\"'\"'") + "'").join(' ');

  useEffect(() => {
    heading.current?.focus();
  }, [issued]);

  async function copy(field: HTMLInputElement | null, label: string, secret = false) {
    if (!field) return;
    try {
      await navigator.clipboard.writeText(field.value);
      setCopyStatus(label + ' copied.');
    } catch {
      if (secret) setShowToken(true);
      window.requestAnimationFrame(() => { field.focus(); field.select(); });
      setCopyStatus(label + ' selected. Copy it using your keyboard or browser menu.');
    }
  }

  async function connect() {
    if (!quickSetup || !platform) return;
    setError('');
    setInstalling(true);
    try {
      setConnection(await api<LocalConnection>('/admin/identities/' + identityId + '/connect-local', 'POST', { client: platform, token }));
    } catch (error) { setError(describe(error)); }
    finally { setInstalling(false); }
  }

  const accessToken = <div className="copy-control"><label htmlFor="agent-access-token">{agent ? 'Access token' : 'Sign-in token'}</label>
    <div className="copy-field">
      <input type={showToken ? 'text' : 'password'} id="agent-access-token" ref={tokenField} value={token} readOnly spellCheck={false} autoComplete="off" />
      <button type="button" onClick={() => setShowToken(!showToken)}>{showToken ? 'Hide' : 'Show'}</button>
      <button type="button" onClick={() => void copy(tokenField.current, 'Token', true)} aria-label="Copy token"><Copy size={15} /> Copy</button>
    </div>
  </div>;

  const manualSetup = <div className="stack manual-connection">
    {remote && <p>Use the HTTPS address from <code>tailscale serve status</code> with <code>/mcp</code> appended. Check that the connector can reach your tailnet.</p>}
    <div className="copy-control"><label htmlFor="agent-server-address">{remote ? 'HTTPS MCP address' : 'Server address'}</label>
      <div className="copy-field">
        <input id="agent-server-address" ref={addressField} type={remote ? 'url' : 'text'} value={remote ? remoteAddress : address}
          readOnly={!remote} onChange={event => setRemoteAddress(event.target.value)} placeholder="https://your-host.example.ts.net:8443/mcp" />
        <button type="button" onClick={() => void copy(addressField.current, 'Server address')} aria-label="Copy server address"><Copy size={15} /> Copy</button>
      </div>
    </div>
    {accessToken}
    <div className="connection-guide">
      {platform === 'codex' && <>
        <p>Set <code>BIFROST_CODEX_TOKEN</code> to the access token in the environment where you start Codex. Add this server to your Codex configuration.</p>
        <pre><code>{'[mcp_servers.bifrost]\nurl = ' + JSON.stringify(address) + '\nbearer_token_env_var = "BIFROST_CODEX_TOKEN"'}</code></pre>
      </>}
      {platform === 'hermes' && <p>Add Bifröst to your Hermes profile. Use the server address above and set the <code>Authorization</code> header to <code>Bearer YOUR_ACCESS_TOKEN</code>.</p>}
      {platform === 'antigravity' && <p>Open <code>/mcp</code> in Antigravity and add a custom remote server. Set the <code>Authorization</code> header to <code>Bearer YOUR_ACCESS_TOKEN</code>.</p>}
      {platform === 'custom' && <p>Add a Streamable HTTP MCP server in your agent’s settings. Set the <code>Authorization</code> header to <code>Bearer YOUR_ACCESS_TOKEN</code>. For REST integrations, open the <a href="/api/v1/openapi.json" target="_blank" rel="noreferrer">API reference</a>.</p>}
      {platform === 'grok' && <p>Use an HTTPS address that Grok Bot can reach. In the desktop app, open <strong>Connect apps → Add a custom connector → Remote HTTPS</strong>. Set the <code>Authorization</code> header to <code>Bearer YOUR_ACCESS_TOKEN</code>.</p>}
      {platform === 'muse' && <p>Meta documents an MCP connector submission and review process. Use a reachable HTTPS MCP address and a dedicated test identity. Provide the access token as <code>Authorization: Bearer YOUR_ACCESS_TOKEN</code> if your connector setup accepts headers.</p>}
      {platform && platform !== 'dots' && guide && <a href={guide} target="_blank" rel="noreferrer">Open the {platforms[platform].name} setup guide</a>}
    </div>
  </div>;

  return <section className={(embedded ? 'inline-access' : 'settings-block') + ' connect-agent connection-details'}>
    <h2 tabIndex={-1} ref={heading}>
      {agent ? 'Finish connecting ' + agent.name : registration ? 'Sign-in token for ' + registration.name : 'New access token'}
    </h2>
    <p className="muted">
      {agent ? 'Save the token if you need it for manual setup. Bifröst shows it only once.'
        : registration ? 'Give this token to the person you added. They can paste it into the Bifröst sign-in screen.'
        : 'Replace the old token wherever you used it. Save the new token before closing.'}
    </p>
    <div className="stack">
      {quickSetup && !connection && <div className="quick-connect">
        <p>{cli ? 'Add Bifröst to the default CLI profile on this computer.' : 'Prepare a local MCP command for an OpenAI Secure MCP Tunnel.'}</p>
        <button type="button" className="primary" onClick={() => void connect()} disabled={installing}>
          {installing ? 'Setting up…' : cli ? 'Add to ' + platforms[platform].name : 'Prepare private tunnel'}
        </button>
      </div>}
      {connection && cli && <p role="status">Added to {platforms[platform].name}. Start a new session and ask your agent to check its Bifröst identity.</p>}
      {platform === 'dots' && <div className="connection-guide">
        {bridgeCommand && <><p>Use this stdio command in your OpenAI tunnel client.</p>
          <div className="bridge-command">
            <pre><code>{bridgeCommand}</code></pre>
            <button type="button" onClick={async () => {
              try {
                await navigator.clipboard.writeText(bridgeCommand);
                setCopyStatus('Bridge command copied.');
              } catch { setCopyStatus('Select the bridge command above to copy it.'); }
            }}><Copy size={15} /> Copy bridge command</button>
          </div></>}
        {!quickSetup && <p>On the computer running Bifröst, open its local address in your browser to prepare the tunnel command.</p>}
        <p>Preparation saves this agent’s token locally. To connect your Dot from the cloud, create a Secure MCP Tunnel linked to your ChatGPT workspace and run OpenAI’s tunnel client on this computer with the command above.</p>
        <p>Once the client is running, go to <strong>Plugins → Add custom MCP server → Tunnel</strong> in ChatGPT, select your tunnel, and give your Dot access to the plugin.</p>
        <a href={platforms.dots.guide} target="_blank" rel="noreferrer">Open the Secure MCP Tunnel guide</a>
      </div>}
      {error && <p className="error" role="alert">{error}</p>}
      {agent && platform !== 'dots' && (quickSetup
        ? <details><summary>Manual setup</summary>{manualSetup}</details>
        : manualSetup)}
      {agent && platform === 'custom' && <CustomRunner key={"custom-" + identityId} id={identityId} />}
      {!agent && accessToken}
      {platform === 'dots' && <details>
        <summary>Private HTTPS setup and access token</summary>
        <p>Use this token with a local MCP client{localBrowser && <> at <code>{address}</code></>} to verify this agent’s Bifröst identity.</p>
        {manualSetup}
      </details>}
      {copyStatus && <p role="status" className="muted copy-status">{copyStatus}</p>}
      {children}
      <button type="button" onClick={close} disabled={installing}>Done</button>
    </div>
  </section>;
}
