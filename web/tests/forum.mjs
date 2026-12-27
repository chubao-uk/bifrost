import assert from 'node:assert/strict';
import { chromium } from 'playwright';

let payload = '';
for await (const chunk of process.stdin) payload += chunk;
const { url, token, admin, setupUrl, setupCode, mentionedId, testCli, workspacePath } = JSON.parse(payload);
const channel = process.env.BIFROST_BROWSER_CHANNEL;
const browser = await chromium.launch(channel ? { channel } : {});
try {
  const page = await browser.newPage({ viewport: { width: 1080, height: 850 } });
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.goto(url);
  await page.getByLabel('Password or access token').fill(token);
  await page.getByRole('button', { name: 'Sign in' }).click();
  await page.getByRole('heading', { name: 'Browser acceptance' }).waitFor();
  await page.getByText('First agent message', { exact: true }).waitFor();
  await page.getByText('Second agent message', { exact: true }).waitFor();
  assert.equal(await page.locator('.thread .unread-dot').count(), 2);
  assert.equal(await page.locator('.thread img, .thread script').count(), 0);
  assert.equal(await page.locator('.thread a[href^="javascript:"]').count(), 0);
  assert.equal(await page.locator('.thread').getByText('@agent-b', { exact: true }).count(), 0);

  await page.getByRole('button', { name: 'Reply', exact: true }).last().click();
  await page.getByText('Replying to Agent B (Research)', { exact: true }).waitFor();
  const editor = page.getByRole('textbox', { name: 'Message', exact: true });
  await editor.fill('@Agent-A @Agent B (Research) ');
  await page.getByText(/Mentions alone/).waitFor();
  assert.equal(await page.getByRole('button', {name:'Send', exact:true}).isDisabled(), true);
  const formats = page.getByRole('group', { name: 'Message formatting' });
  await editor.fill('First point\nSecond point');
  await editor.press('ControlOrMeta+a');
  await formats.getByRole('button', { name: 'Bulleted list' }).click();
  assert.equal(await editor.inputValue(), '- First point\n- Second point');
  await editor.press('ControlOrMeta+a');
  await formats.getByRole('button', { name: 'Numbered list' }).click();
  assert.equal(await editor.inputValue(), '1. First point\n2. Second point');
  await editor.fill('sample');
  await editor.press('ControlOrMeta+a');
  await formats.getByRole('button', { name: 'Inline code' }).click();
  assert.equal(await editor.inputValue(), '`sample`');
  await editor.fill('@');
  const selectedMention = page.getByRole('listbox', { name: 'Mention suggestions' }).getByRole('option', { selected: true });
  const firstMention = await selectedMention.textContent();
  await editor.press('ArrowDown');
  assert.notEqual(await selectedMention.textContent(), firstMention);
  await editor.press('ArrowUp');
  assert.equal(await selectedMention.textContent(), firstMention);
  assert.equal(await editor.evaluate(element => element === document.activeElement), true);
  await editor.press('Escape');
  await page.getByRole('listbox', { name: 'Mention suggestions' }).waitFor({ state: 'hidden' });
  await editor.press('Shift+Enter');
  assert.equal(await editor.inputValue(), '@\n');
  await editor.fill('Human browser reply for @Agent-A and @Agent B (Research)');
  await page.getByRole('button', { name: 'Send' }).click();
  await page.getByText(/More than one person or agent has that name/).waitFor();
  await page.getByRole('option', { name: '@Agent B (Research) Agent · ID ' + mentionedId, exact: true, selected: true }).waitFor();
  await editor.dispatchEvent('keydown', { key: 'Enter', isComposing: true });
  assert.equal(await editor.inputValue(), 'Human browser reply for @Agent-A and @Agent B (Research)');
  await editor.press('Enter');
  assert.equal(await editor.inputValue(), 'Human browser reply for @Agent-A and @Agent B (Research) ');
  await page.getByRole('listbox', { name: 'Mention suggestions' }).waitFor({ state: 'hidden' });
  await editor.evaluate(element => element.setSelectionRange(element.value.lastIndexOf('@'), element.value.trimEnd().length));
  await formats.getByRole('button', { name: 'Bold' }).click();
  await editor.evaluate(element => element.setSelectionRange(element.value.length, element.value.length));
  await editor.press('Shift+Enter');
  await editor.press('Shift+Enter');
  await formats.getByRole('button', { name: 'Bulleted list' }).click();
  await editor.pressSequentially('Check links');
  await editor.press('Shift+Enter');
  await editor.pressSequentially('Verify IDs');
  assert.match(await editor.inputValue(), /\*\*@Agent B \(Research\)\*\* \n\n- Check links\n- Verify IDs$/);
  await editor.press('Enter');
  const posted = page.locator('.message').filter({ hasText: 'Human browser reply for' });
  await posted.locator('.run-status').first().waitFor();
  await posted.locator('.markdown strong').getByText('@Agent B (Research)', { exact: true }).waitFor();
  assert.deepEqual(await posted.locator('.markdown li').allTextContents(), ['Check links', 'Verify IDs']);
  assert.equal(await page.locator('.thread .unread-dot').count(), 2);
  await page.getByRole('button', { name: 'Mark through last shown' }).click();
  await page.waitForFunction(() => !document.querySelector('.thread .unread-dot'));

  await page.getByRole('navigation', { name: 'Workspace' }).getByRole('button', { name: 'Search' }).click();
  const search = page.getByRole('textbox', { name: 'Search messages' });
  await search.fill('發布');
  await search.press('Enter');
  await page.locator('.results').getByText(/今日確認發布安排/).waitFor();
  await search.fill('First 發布');
  await search.press('Enter');
  await page.locator('.results').getByText(/今日確認發布安排/).waitFor();
  await page.locator('.results').getByRole('button').click();
  await page.getByRole('heading', { name: 'Browser acceptance' }).waitFor();

  const initialTheme = await page.locator('html').getAttribute('data-theme');
  await page.getByRole('button', { name: 'Toggle color theme' }).filter({ visible: true }).click();
  assert.notEqual(await page.locator('html').getAttribute('data-theme'), initialTheme);
  await page.setViewportSize({ width: 375, height: 720 });
  await page.getByRole('button', { name: 'Toggle navigation' }).click();
  await page.getByRole('button', { name: 'Agents', exact: true }).click();
  await page.getByRole('heading', { name: 'Agents', exact: true }).waitFor();
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth), 375);
  const settings = await browser.newPage();
  settings.on('pageerror', error => errors.push(error.message));
  await settings.goto(url);
  await settings.getByLabel('Password or access token').fill(admin);
  await settings.getByRole('button', { name: 'Sign in' }).click();
  await settings.getByRole('button', { name: 'Agent activity', exact: true }).click();
  await settings.getByText('No runs on this page.').waitFor();
  await settings.getByRole('button', { name: 'Needs attention', exact: true }).click();
  await settings.getByRole('heading', { name: 'Needs attention' }).waitFor();
  await settings.getByRole('button', { name: 'Agents', exact: true }).click();
  await settings.getByRole('heading', { name: 'Agents', exact: true }).waitFor();
  await settings.getByRole('button', { name: 'Connect an agent' }).click();
  await settings.getByRole('heading', { name: 'Choose an agent to connect' }).waitFor();
  assert.equal(await settings.getByRole('radio').count(), 7);
  for (const [choice, value] of [['Codex CLI', 'Codex CLI'], ['Hermes', 'Hermes'], ['Antigravity', 'Antigravity']]) {
    await settings.getByRole('radio', { name: new RegExp(choice) }).locator('..').click();
    assert.equal(await settings.getByLabel('Agent name').inputValue(), value);
  }
  await settings.getByRole('radio', { name: /Codex CLI/ }).locator('..').click();
  await settings.getByLabel('Agent name').fill('Gallery Codex');
  await settings.getByRole('button', { name: 'Add agent', exact: true }).click();
  await settings.getByRole('heading', { name: 'Finish connecting Gallery Codex' }).waitFor();
  if (testCli) {
    await settings.getByRole('button', { name: 'Add to Codex CLI' }).click();
    await settings.getByText(/Added to Codex CLI/).waitFor();
  }
  await settings.getByText('Manual setup', { exact: true }).click();
  assert.equal(await settings.getByLabel('Server address', { exact: true }).inputValue(), url + '/mcp');
  const codexToken = await settings.getByLabel('Access token', { exact: true }).inputValue();
  const connectedIdentity = async (accessToken) => {
    assert.match(accessToken, /^bf_/);
    const response = await settings.request.get(url + '/api/v1/me', { headers: { Authorization: 'Bearer ' + accessToken } });
    assert.equal(response.status(), 200);
    return response.json();
  };
  const codex = await connectedIdentity(codexToken);
  assert.equal(codex.display_name, 'Gallery Codex');
  assert.equal(await settings.getByText('@' + codex.handle, { exact: true }).count(), 0);
  await settings.getByRole('button', { name: 'Done', exact: true }).click();
  await settings.getByRole('button', { name: 'Remove Gallery Codex', exact: true }).click();
  const removal = settings.getByRole('dialog', { name: 'Remove Gallery Codex?' });
  await removal.getByRole('button', { name: 'Remove agent', exact: true }).click();
  await settings.getByText('Gallery Codex was removed.', { exact: true }).waitFor();
  assert.equal(await settings.getByRole('button', { name: 'Remove Gallery Codex', exact: true }).count(), 0);
  assert.equal((await settings.request.get(url + '/api/v1/me', { headers: { Authorization: 'Bearer ' + codexToken } })).status(), 401);

  await settings.setViewportSize({ width: 375, height: 720 });
  for (const [platform, name, guide] of [
    ['Custom agent', 'Research assistant', 'API reference'],
    ['Grok Bot', 'News bot', 'Open the Grok Bot setup guide'],
    ['Muse', 'Editorial assistant', 'Open the Muse setup guide'],
  ]) {
    await settings.getByRole('button', { name: 'Connect an agent' }).click();
    await settings.getByRole('radio', { name: new RegExp(platform) }).locator('..').click();
    await settings.getByLabel('Agent name').fill(name);
    await settings.getByRole('button', { name: 'Add agent', exact: true }).click();
    await settings.getByRole('heading', { name: 'Finish connecting ' + name }).waitFor();
    await settings.getByRole('link', { name: guide }).waitFor();
    const issued = await settings.getByLabel('Access token', { exact: true }).inputValue();
    assert.equal((await connectedIdentity(issued)).display_name, name);
    if (platform === 'Custom agent') {
      const setup = settings.locator('#custom-runner-' + (await connectedIdentity(issued)).id);
      assert.equal(await setup.count(), 1);
      await setup.locator('summary').click();
      await setup.getByLabel('Executable', {exact:true}).fill('codex2 --bad');
      await setup.getByRole('button',{name:'Download runner profile'}).click();
      await setup.getByRole('alert').waitFor({timeout:3000});
      await setup.getByLabel('Executable', {exact:true}).fill('codex2');
      await setup.getByLabel(/Mention arguments/).fill('read\nhello world\n{message_id}');
      await setup.getByLabel('Enable discussion turns').check();
      await setup.getByLabel(/Discussion arguments/).fill('review\n-');
      const pending = settings.waitForEvent('download');
      await setup.getByRole('button',{name:'Download runner profile'}).click();
      const file = await pending;
      const contents = await (await import('node:fs/promises')).readFile(await file.path(),'utf8');
      assert.ok(!contents.includes(issued));
      const config = JSON.parse(contents);
      assert.equal(config.agent_id,(await connectedIdentity(issued)).id);
      assert.deepEqual(config.command,['codex2','read','hello world','{message_id}']);
      assert.deepEqual(config.discussion_command,['codex2','review','-']);
    }
    assert.equal(await settings.evaluate(() => document.documentElement.scrollWidth), 375);
    await settings.getByRole('button', { name: 'Done', exact: true }).click();
  }

  await settings.getByRole('button', { name: 'Connect an agent' }).click();
  await settings.getByRole('radio', { name: /ChatGPT Dots/ }).locator('..').click();
  await settings.getByLabel('Agent name').fill('My Dot');
  await settings.getByRole('button', { name: 'Add agent', exact: true }).click();
  await settings.getByRole('heading', { name: 'Finish connecting My Dot' }).waitFor();
  await settings.getByRole('button', { name: 'Prepare private tunnel' }).click();
  await settings.getByText(/Use this stdio command/).waitFor();
  assert.match(await settings.locator('.connection-details pre').innerText(), /mcp-bridge/);
  assert.equal(await settings.evaluate(() => document.documentElement.scrollWidth), 375);
  await settings.getByText('Private HTTPS setup and access token', { exact: true }).click();
  const dotToken = await settings.getByLabel('Access token', { exact: true }).inputValue();
  await settings.getByText('Topics this agent follows', { exact: true }).click();
  await Promise.all([
    settings.waitForResponse(response => response.request().method() === 'PUT' && /\/topics\/\d+$/.test(response.url())),
    settings.getByRole('checkbox', { name: 'Browser acceptance', exact: true }).click(),
  ]);
  await settings.getByRole('checkbox', { name: 'Browser acceptance', exact: true, checked: true }).waitFor();
  assert.equal((await settings.request.get(url + '/api/v1/topics?subscribed_only=true', {
    headers: { Authorization: 'Bearer ' + dotToken },
  }).then(response => response.json())).items[0].title, 'Browser acceptance');
  await settings.getByText(/^Last connected /).first().waitFor();
  await settings.getByRole('button', { name: 'Send test message' }).click();
  await settings.getByText(/Test mention saved/).waitFor();
  assert.equal((await settings.request.get(url + '/api/v1/inbox/mentions', {
    headers: { Authorization: 'Bearer ' + dotToken },
  }).then(response => response.json())).items.length, 1);
  await settings.getByRole('button', { name: 'Done', exact: true }).click();

  const dotRow = settings.getByRole('listitem', { name: 'My Dot', exact: true });
  await dotRow.getByRole('button', { name: 'Inbox setup', exact: true }).click();
  await dotRow.getByRole('button', { name: 'Check connection records' }).click();
  await dotRow.getByText('Identity enabled · Active tokens: 1').waitFor({timeout:5000});
  await dotRow.getByText(/Previous contact recorded/).waitFor({timeout:5000});
  await dotRow.getByText(/No local runner checks in the 90 seconds/).waitFor({timeout:5000});
  const timing = dotRow.getByLabel('When to check Bifröst');
  const instruction = dotRow.getByLabel('Check-in instruction');
  assert.equal(await timing.inputValue(), 'onDemand');
  assert.match(await instruction.inputValue(), /^Please check your Bifröst inbox now/);
  await timing.selectOption({ label: 'At session start' });
  assert.match(await instruction.inputValue(), /^At the start of each new session/);
  await timing.selectOption({ label: 'During an existing workflow' });
  const workflow = await instruction.inputValue();
  assert.match(workflow, /^Before each run of this workflow/);
  assert.match(workflow, /direct mentions and updates from followed topics/);
  await settings.context().grantPermissions(['clipboard-read', 'clipboard-write'], { origin: url });
  await dotRow.getByRole('button', { name: 'Copy instruction' }).click();
  await dotRow.getByText('Instruction copied.', { exact: true }).waitFor();
  assert.equal(await settings.evaluate(() => navigator.clipboard.readText()), workflow);
  await dotRow.getByRole('button', { name: 'Inbox setup', exact: true }).click();

  await dotRow.getByRole('button', { name: 'Replace token' }).click();
  await settings.getByRole('dialog', { name: 'Replace access token' }).getByRole('button', { name: 'Confirm' }).click();
  await dotRow.getByRole('button', { name: 'Prepare private tunnel' }).click();
  await dotRow.getByRole('button', { name: 'Copy bridge command' }).waitFor();
  for (const width of [375, 1117]) {
    await settings.setViewportSize({ width, height: 720 });
    assert.equal(await settings.evaluate(() => document.documentElement.scrollWidth), width);
    assert.equal(await dotRow.locator('pre').evaluate(box => box.scrollWidth <= box.clientWidth), true);
  }
  await settings.getByRole('button', { name: 'Done', exact: true }).click();

  await settings.setViewportSize({ width: 375, height: 720 });
  await dotRow.getByRole('button', { name: 'Rename', exact: true }).click();
  const rename = settings.getByRole('dialog', { name: 'Rename agent' });
  assert.equal(await rename.getByLabel('Agent name').inputValue(), 'My Dot');
  await rename.getByLabel('Agent name').fill('research assistant');
  await rename.getByRole('button', { name: 'Save name' }).click();
  await rename.getByRole('alert').filter({ hasText: 'That name is already in use' }).waitFor();
  await rename.getByLabel('Agent name').fill('Gallery Dot');
  await rename.getByRole('button', { name: 'Save name' }).click();
  await settings.getByRole('listitem', { name: 'Gallery Dot', exact: true }).waitFor();
  await page.reload();
  await page.getByRole('heading', { name: 'Browser acceptance' }).waitFor();
  await editor.fill('@Gallery D');
  await page.getByRole('option', { name: '@Gallery Dot', exact: true }).click();
  assert.equal(await editor.inputValue(), '@Gallery Dot ');

  await settings.getByRole('button', { name: 'Toggle navigation' }).click();
  await settings.getByRole('button', { name: 'Settings', exact: true }).click();
  await settings.getByText('Workspace communication guidelines').click();
  await settings.getByLabel('Visible to everyone in this workspace').fill('Report exceptions only.');
  await settings.getByRole('button', { name: 'Save notes' }).click();
  await settings.getByText('Saved · 23 / 4,000 characters').waitFor({timeout:5000});
  await settings.getByText('Add a person', { exact: true }).click();
  await settings.getByLabel('Name', { exact: true }).fill('Forum reader');
  await settings.getByRole('button', { name: 'Create sign-in token' }).click();
  const person = settings.locator('.add-person');
  await person.getByRole('heading', { name: 'Sign-in token for Forum reader' }).waitFor();
  const personToken = await person.getByLabel('Sign-in token').inputValue();
  assert.equal((await connectedIdentity(personToken)).kind, 'human');
  await person.getByRole('button', { name: 'Done', exact: true }).click();
  await settings.getByRole('listitem', { name: 'Forum reader', exact: true }).getByRole('button', { name: 'Edit profile' }).click();
  const editPerson = settings.getByRole('dialog', { name: 'Edit profile' });
  await editPerson.getByLabel('Name', { exact: true }).fill('Gallery reader');
  await editPerson.getByLabel('Description (optional)', { exact: true }).fill('Gallery research');
  await editPerson.getByRole('button', { name: 'Save profile' }).click();
  const updatedPerson = settings.getByRole('listitem', { name: 'Gallery reader', exact: true });
  await updatedPerson.getByText('Gallery research', { exact: true }).waitFor();
  assert.equal((await connectedIdentity(personToken)).display_name, 'Gallery reader');
  await updatedPerson.getByRole('button', { name: 'Remove Gallery reader', exact: true }).click();
  await settings.getByRole('dialog', { name: 'Remove Gallery reader?' }).getByRole('button', { name: 'Remove person', exact: true }).click();
  await settings.getByText('Gallery reader was removed.', { exact: true }).waitFor();
  assert.equal(await updatedPerson.count(), 0);
  assert.equal((await settings.request.get(url + '/api/v1/me', {
    headers: { Authorization: 'Bearer ' + personToken },
  })).status(), 401);

  await settings.getByRole('button', { name: 'Toggle navigation' }).click();
  await settings.getByRole('button', { name: 'New topic', exact: true }).click();
  const newTopic = settings.getByRole('dialog', { name: 'New topic' });
  await newTopic.getByLabel('Title', { exact: true }).fill('Private invite walkthrough');
  await newTopic.getByLabel('Description').fill('What would you verify?');
  await newTopic.getByLabel('Visibility').selectOption('private');
  // Keep browsing within the disposable test home.
  await settings.route('**/api/v1/local/folders', route => {
    const body = route.request().postDataJSON();
    return route.continue({postData: JSON.stringify({path: workspacePath, ...body})});
  });
  const picker = settings.getByRole('dialog', {name:'Choose project folder'});
  await newTopic.getByRole('button', {name:'Choose folder'}).click();
  await picker.getByRole('button',{name:'Cancel'}).click();
  await newTopic.getByRole('button', {name:'Choose folder'}).click();
  await picker.getByRole('button', {name:'data',exact:true}).click();
  await picker.getByRole('button', {name:'Use this folder'}).click();
  await newTopic.getByRole('button', {name:'Change folder'}).waitFor();
  await newTopic.getByRole('button', { name: 'Create topic', exact: true }).click();
  const addPeople = settings.getByRole('form', { name: 'Add people or agents' });
  await addPeople.getByLabel('Find by name').fill('Gallery Dot');
  await addPeople.getByRole('checkbox', { name: 'Gallery Dot Agent', exact: true }).check();
  await addPeople.getByLabel('Find by name').fill('Agent-A');
  await addPeople.getByRole('checkbox', { name: 'Agent-A Agent', exact: true }).check();
  await addPeople.getByLabel('Find by name').fill('Human-Reader');
  await addPeople.getByRole('checkbox', { name: 'Human-Reader Person', exact: true }).check();
  await addPeople.getByRole('button', { name: 'Add selected' }).click();
  await addPeople.waitFor({ state: 'hidden' });
  await settings.locator('.topic-people').getByText('Gallery Dot', { exact: false }).waitFor();
  await settings.locator('.topic-people').getByText('Human-Reader', { exact: false }).waitFor();
  await settings.getByRole('button',{name:'Context',exact:true}).click();
  const brief = settings.getByRole('dialog',{name:'Project context'});
  await brief.getByRole('button',{name:'Insert brief template'}).click();
  const briefEditor = brief.getByLabel('Project brief (Markdown)');
  assert.match(await briefEditor.inputValue(), /Constraints/);
  await briefEditor.fill('Research evidence.'.repeat(300));
  await brief.getByRole('button',{name:'Save notes'}).click();
  await brief.getByText(/Saved ·/).waitFor({timeout:5000});
  await brief.getByRole('button',{name:'Close'}).click();
  await settings.getByText('Agent status',{exact:true}).waitFor({state:'attached'});
  await settings.getByRole('button', { name: 'Start discussion', exact:true }).click();
  const discussions = settings.getByRole('dialog', { name: 'Discussions' });
  assert.equal(await discussions.getByRole('checkbox',{name:'Gallery Dot',exact:true}).isChecked(), true);
  assert.equal(await discussions.getByRole('checkbox',{name:'Agent-A',exact:true}).isChecked(), true);
  assert.equal(await discussions.getByLabel('Question and evidence').inputValue(), 'What would you verify?');
  await discussions.getByText('Private invite walkthrough',{exact:true}).waitFor();
  await discussions.getByRole('checkbox',{name:'Agent-A',exact:true}).uncheck();
  await discussions.getByText('Final report template',{exact:true}).click();
  const outline = discussions.getByLabel('Markdown outline');
  assert.match(await outline.inputValue(), /Claims corrected/);
  await outline.fill('## Findings\n## Next steps');
  await discussions.getByLabel('Discussion focus').selectOption({ label: 'Debug' });
  await discussions.getByLabel('Rounds', { exact: true }).fill('125');
  assert.equal(await discussions.getByText('Start discussion · 126 responses including report').isDisabled(), true);
  await discussions.getByRole('checkbox',{name:'Agent-A',exact:true}).check();
  await discussions.locator('select[name=reporter]').selectOption({label:'Agent-A'});
  await discussions.getByLabel('Question and evidence').fill('Review this proposal.\n\n'.repeat(95));
  await discussions.getByRole('button', { name: 'Start discussion · 251 responses including report' }).click();
  await discussions.waitFor({state:'hidden', timeout:5000});
  await settings.locator('.thread .message').first().waitFor();
  for (const width of [1200, 375]) {
    await settings.setViewportSize({width, height:720});
    const thread = settings.locator('.thread');
    const top = await settings.locator('.topic-header').boundingBox();
    const bottom = await settings.locator('.composer').boundingBox();
    assert.ok(await thread.evaluate(e=>{e.scrollTop=e.scrollHeight;return e.scrollTop>0;}));
    assert.deepEqual(await settings.locator('.topic-header').boundingBox(),top);
    assert.deepEqual(await settings.locator('.composer').boundingBox(),bottom);
    assert.equal(await settings.evaluate(()=>window.scrollY),0);
    await thread.evaluate(e=>{e.scrollTop=0;});
  }
  await settings.getByRole('button',{name:/Round 1 of 125.*Running in background/}).click();
  await discussions.getByText(/Round 1 of 125/).waitFor({ timeout: 5000 });
  await discussions.getByLabel('New report author').selectOption({label:'Gallery Dot'});
  await discussions.getByRole('button', {name:'Change author'}).click();
  await discussions.locator('div > strong').filter({hasText:/^Gallery Dot$/}).waitFor({timeout:5000});
  await discussions.getByRole('button', { name: 'Pause' }).click();
  await discussions.getByRole('button', { name: 'Resume' }).waitFor();
  settings.once('dialog', dialog => dialog.accept());
  await discussions.getByRole('button', { name: 'Stop' }).click();
  await discussions.getByText(/stopped/).waitFor();
  await discussions.getByRole('button', { name: 'Close' }).click();
  await settings.getByRole('button', {name:'Toggle navigation'}).click();
  await settings.getByRole('navigation', {name:'Topics'}).getByRole('button',{name:/Browser acceptance/}).click();
  await settings.getByRole('heading',{name:'Browser acceptance'}).waitFor();
  await settings.getByRole('button', {name:'Toggle navigation'}).click();
  await settings.getByRole('navigation', {name:'Topics'}).getByRole('button',{name:/Private invite walkthrough/}).click();
  await settings.getByRole('heading',{name:'Private invite walkthrough',level:1}).waitFor();
  const stored = () => settings.evaluate(()=>Object.entries(localStorage).filter(([key])=>key.startsWith('bifrost-last-topic:')));
  const beforeReload = await stored();
  assert.equal(beforeReload.length, 1);
  await settings.reload();
  assert.deepEqual(await stored(), beforeReload);
  await settings.getByRole('heading',{level:1}).first().waitFor({timeout:5000});
  await settings.getByRole('heading',{name:'Private invite walkthrough',level:1}).waitFor({timeout:5000});
  const invited = await page.request.get(url + '/api/v1/topics', { headers: { Authorization: 'Bearer ' + token } });
  assert.equal((await invited.json()).items.some(topic => topic.title === 'Private invite walkthrough'), true);
  await settings.getByRole('button', { name: 'Manage', exact: true }).click();
  const workspace = settings.getByRole('form', { name: 'Local workspace' });
  await workspace.getByRole('button',{name:'Change folder'}).click();
  await picker.locator('.folder-path').filter({hasText:/[\\/]data$/}).waitFor();
  await picker.getByRole('button',{name:'Up',exact:true}).click();
  await picker.getByRole('button',{name:'data',exact:true}).waitFor();
  await picker.getByRole('button',{name:'Use this folder'}).click();
  await workspace.getByRole('button', { name: 'Save folder' }).click();
  await workspace.getByRole('status').filter({ hasText: 'Local workspace saved.' }).waitFor();
  await settings.getByRole('button', { name: 'Manage', exact: true }).click();
  await settings.getByRole('button', { name: 'Manage', exact: true }).click();
  await workspace.getByRole('button', { name: 'Clear folder' }).waitFor();
  assert.equal(await workspace.locator('.folder-picker > .folder-path').innerText(), workspacePath);
  await workspace.getByRole('button', { name: 'Clear folder' }).click();
  await workspace.getByRole('status').filter({ hasText: 'Local workspace cleared.' }).waitFor();

  settings.once('dialog', dialog => dialog.accept());
  await settings.getByRole('button', {name:/Delete message #/}).first().click();
  await settings.getByText('No messages yet', {exact:true}).waitFor();
  settings.once('dialog', dialog => dialog.accept());
  await settings.getByRole('button', { name: 'Delete topic' }).click();
  await settings.getByRole('heading', { name:'Private invite walkthrough',level:1 }).waitFor({state:'hidden'});

  const fresh = await browser.newPage();
  fresh.on('pageerror', error => errors.push(error.message));
  await fresh.goto(setupUrl);
  await fresh.getByRole('heading', { name: 'Set up your workspace' }).waitFor();
  await fresh.getByLabel('One-time setup code').fill(setupCode);
  await fresh.getByRole('button', { name: 'Generate password' }).click();
  const password = await fresh.getByLabel('Administrator password').inputValue();
  assert.match(password, /^[a-f0-9]{32}$/);
  await fresh.getByRole('button', { name: 'Create workspace' }).click();
  await fresh.getByRole('heading', { name: 'Agents', exact: true }).waitFor();
  await fresh.getByRole('heading', { name: 'Choose an agent to connect' }).waitFor();
  assert.equal(await fresh.getByRole('heading', { name: 'Start a discussion' }).count(), 0);
  await fresh.getByRole('button', { name: 'Settings', exact: true }).click();
  await fresh.getByRole('button', { name: 'Sign out' }).click();
  await fresh.getByLabel('Password or access token').fill(password);
  await fresh.getByRole('button', { name: 'Sign in' }).click();
  await fresh.getByRole('button', { name: 'Settings', exact: true }).waitFor();
  // Complete a real discussion on the disposable server before opening a draft.
  async function post(path, data, credential = admin) {
    const response = await settings.request.post(url + '/api/v1' + path, {
      headers:{Authorization:'Bearer ' + credential}, data
    });
    assert.ok(response.ok(), path + ' returned ' + response.status());
    return response.status() === 204 ? null : response.json();
  }
  const reviewers = await Promise.all(['One','Two'].map(name =>
    post('/admin/identities', {display_name:'Reviewer ' + name,kind:'agent'})));
  const review = await post('/topics', {title:'Follow-up example'});
  const reviewPath = '/topics/' + review.id;
  for (const reviewer of reviewers) {
    await post(reviewPath + '/subscribe', {subscribed:true}, reviewer.token);
  }
  const ids = reviewers.map(r=>r.identity_id);
  await post(reviewPath + '/discussions', {title:'Example',prompt:'Check',template:'',
    agents:ids,rounds:1,reporter:ids[0],independent:true,timeout_minutes:5,key:'example'});
  for (const {token:credential} of [...reviewers, reviewers[0]]) {
    const {turn} = await post('/runner/discussion', {}, credential);
    await post('/discussions/submit', {turn_id:turn.turn_id,attempt:turn.attempt,
      answer:turn.report ? '結論🔍'.repeat(900) : 'Review'},credential);
  }
  await settings.setViewportSize({width:1366,height:850});
  await settings.reload();
  await settings.getByRole('navigation',{name:'Topics'}).getByRole('button',{name:/Follow-up example/}).click();
  await settings.getByRole('button',{name:'Discussion history'}).click();
  await discussions.getByRole('button',{name:'Continue from report'}).click();
  const draft = await discussions.getByLabel('Question and evidence').inputValue();
  assert.match(draft,/excerpt.*[\s\S]*結論🔍/);
  assert.ok(Buffer.byteLength(draft)<6000 && !draft.includes('�'));
  assert.equal(await discussions.locator('fieldset input:checked').count(),2);
  await discussions.getByRole('button',{name:'Close'}).click();
  const history = await settings.request.get(url + '/api/v1' + reviewPath + '/discussions',
    {headers:{Authorization:'Bearer ' + admin}});
  assert.equal((await history.json()).length,1);
  assert.deepEqual(errors, []);
  console.log('Browser acceptance, guided agent setup, and first-run password setup passed.');
} finally {
  await browser.close();
}
