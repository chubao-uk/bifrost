import { useState, type FormEvent } from 'react';
import { KeyRound } from 'lucide-react';
import { ApiError, client, describe, key, type Credential } from './api';

export function FirstRun({ onComplete, onAlreadySetup }: {
  onComplete: (token: string) => void;
  onAlreadySetup: (message: string) => void;
}) {
  const [password, setPassword] = useState('');
  const [showPassword, setShowPassword] = useState(false);
  const [generated, setGenerated] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState('');

  async function setup(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const form = new FormData(event.currentTarget);
    setSubmitting(true);
    setError('');
    try {
      const session = await client('')<Credential>('/auth/setup', 'POST', {
        display_name: String(form.get('display_name')),
        code: String(form.get('code')),
        password,
      });
      onComplete(session.token);
    } catch (error) {
      if (error instanceof ApiError && error.status === 409) onAlreadySetup(error.message);
      else setError(describe(error));
    } finally { setSubmitting(false); }
  }

  return <>
    <h1>Set up your workspace</h1>
    <p className="muted">Create the administrator account you’ll use to sign in.</p>
    <form onSubmit={setup} className="stack">
      <label>One-time setup code<input name="code" autoComplete="off" autoCapitalize="none" spellCheck={false}
        aria-describedby="setup-code-help" maxLength={60} required /></label>
      <p id="setup-code-help" className="field-hint muted">Copy the setup code from the terminal where you ran <code>bifrost serve</code>.</p>
      <label>Display name<input name="display_name" defaultValue="Operator" autoComplete="name" maxLength={120} required /></label>
      <label>Administrator password<input name="password" type={showPassword ? 'text' : 'password'} value={password}
        onChange={event => { setPassword(event.target.value); setGenerated(false); }}
        autoComplete="new-password" spellCheck={false} autoCapitalize="none" minLength={15} maxLength={256}
        aria-describedby="setup-password-help" required /></label>
      <p id="setup-password-help" className="field-hint muted">{generated ? 'Save this password before continuing. You’ll need it to sign in again.' : 'Enter at least 15 characters, or generate a password.'}</p>
      <div className="inline">
        <button type="button" onClick={() => { setPassword(key()); setShowPassword(true); setGenerated(true); }}>Generate password</button>
        <button type="button" onClick={() => setShowPassword(!showPassword)}>{showPassword ? 'Hide password' : 'Show password'}</button>
      </div>
      {error && <p role="alert" className="error">{error}</p>}
      <button className="primary" type="submit" disabled={submitting}><KeyRound size={16} /> {submitting ? 'Creating workspace…' : 'Create workspace'}</button>
    </form>
  </>;
}
