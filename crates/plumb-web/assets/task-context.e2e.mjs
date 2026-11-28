// Self-contained integration test. Build target/debug/plumb first.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdtemp, mkdir, writeFile, readFile, unlink, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { resolve, join } from 'node:path';
import net from 'node:net';

const port = Number(process.env.PLUMB_CONTEXT_TEST_PORT || 38947);
const cdpPort = Number(process.env.PLUMB_CONTEXT_CDP_PORT || 9237);
const origin = `http://127.0.0.1:${port}`;
const temporary = await mkdtemp(join(tmpdir(), 'plumb-task-context-'));
const children = [];
let socket;
const delay = (ms) => new Promise((done) => setTimeout(done, ms));
async function waitFor(test) {
  for (let i = 0; i < 200; i += 1) {
    const result = await test();
    if (result) return result;
    await delay(50);
  }
  throw new Error('Timed out');
}
async function checkPort(value) {
  const server = net.createServer();
  server.listen(value, '127.0.0.1');
  await once(server, 'listening');
  await new Promise((done) => server.close(done));
}
function start(command, args, env = process.env) {
  const child = spawn(command, args, { env, stdio: ['ignore', 'ignore', 'pipe'] });
  let stderr = '';
  child.stderr.on('data', (chunk) => { stderr += chunk; });
  child.on('error', (error) => { stderr += error.message; });
  child.testError = () => stderr;
  children.push(child);
  return child;
}
try {
  await checkPort(port); await checkPort(cdpPort);
  const root = join(temporary, 'workspace'); await mkdir(root);
  for (let i = 0; i < 260; i += 1) {
    const source = i === 120
      ? '`- Parent\n `+ task\n `@ parent\n `= priority 1\n `- Routine\n  `+ task\n  `@ recur\n  `= due 2026-09-24T09:00:00+08:00\n  `= recur P1D\n `- Anonymous routine\n  `+ task\n  `= due 2026-01-01T09:00:00+08:00\n  `= wait 2026-01-01T09:00:00+08:00\n  `= recur P1Y\n `- Neighbor\n  `+ task\n  `@ neighbor\n'
      : `\`- Task ${i}\n \`+ task\n \`@ task-${i}\n \`= priority 1\n`;
    await writeFile(join(root, `${String(i).padStart(3, '0')}.plumb`), source);
  }
  await writeFile(join(root, 'document.plumb'), '`+ task\n`= title Document without id\n\nBody stays.\n');
  const server = start(resolve('target/debug/plumb'), ['site', 'serve', '--root', root, '--port', String(port)], {
    ...process.env, PLUMB_CACHE_DIR: join(temporary, 'cache'),
  });
  await waitFor(async () => {
    if (server.exitCode !== null) throw new Error(server.testError());
    return fetch(`${origin}/tasks`).then((r) => r.ok).catch(() => false);
  });
  const browser = start(process.env.CHROMIUM || 'chromium', [
    '--headless', '--no-sandbox', '--disable-gpu', '--disable-dev-shm-usage',
    `--remote-debugging-port=${cdpPort}`, `--user-data-dir=${join(temporary, 'browser')}`, 'about:blank',
  ]);
  const pages = await waitFor(async () => {
    if (browser.exitCode !== null) throw new Error(browser.testError());
    return fetch(`http://127.0.0.1:${cdpPort}/json`).then((r) => r.json()).catch(() => null);
  });
  socket = new WebSocket(pages.find((page) => page.type === 'page').webSocketDebuggerUrl);
  await once(socket, 'open');
  let sequence = 0; const pending = new Map();
  socket.addEventListener('message', ({ data }) => {
    const message = JSON.parse(data);
    if (pending.has(message.id)) { pending.get(message.id)(message); pending.delete(message.id); }
  });
  function command(method, params = {}) {
    const id = ++sequence;
    socket.send(JSON.stringify({ id, method, params }));
    return new Promise((done) => pending.set(id, done));
  }
  async function evaluate(expression) {
    const response = await command('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
    assert.equal(response.error, undefined, JSON.stringify(response.error));
    assert.equal(response.result.exceptionDetails, undefined, JSON.stringify(response.result.exceptionDetails));
    return response.result.result.value;
  }
  await command('Emulation.setDeviceMetricsOverride', { width: 1200, height: 800, deviceScaleFactor: 1, mobile: false });
  await command('Page.navigate', { url: `${origin}/tasks` });
  await waitFor(() => evaluate('Boolean(document.querySelector(".task-unfocused-files[aria-expanded=false]"))'));
  const result = await evaluate(`(async () => {
    const wait = async (test) => {
      for (let i = 0; i < 200; i++) { if (test()) return; await new Promise(r => setTimeout(r, 50)); }
      throw new Error('browser state timed out');
    };
    const rows = () => [...document.querySelectorAll('.task-list-item')];
    const row = (id) => rows().find(r => r.dataset.taskKey.endsWith(':' + id));
    const select = (id) => row(id).querySelector('.task-row').click();
    const file = (path) => [...document.querySelectorAll('.task-document-toggle')]
      .find((item) => item.querySelector('.task-document-path')?.title === path);
    const openFile = (path) => file(path)?.querySelector('.task-disclosure[aria-expanded=false]')?.click();
    window.contextTest = { wait, rows, row, select, openFile };
    const files = document.querySelector('.task-unfocused-files');
    if (rows().length || document.querySelector('.load-more-tasks')) throw new Error('unfocused tasks should not render initially');
    if (!files.textContent.includes('261')) throw new Error('file count is not based on the full result');
    const originalFetch = window.fetch;
    const requests = [];
    window.fetch = (...args) => { requests.push(args[0]); return originalFetch(...args); };
    files.click();
    if (rows().length !== 1 || !file('259.plumb') || row('task-259')) throw new Error('root expansion must only reveal file rows (including the document task)');
    openFile('120.plumb');
    if (!row('parent') || row('recur') || row('neighbor')) throw new Error('file expansion must leave task descendants folded');
    row('parent').querySelector('.task-disclosure[aria-expanded=false]').click();
    if (!row('recur') || !row('neighbor') || row('task-259')) throw new Error('parent expansion must only reveal its own children');
    openFile('259.plumb');
    if (!row('task-259') || requests.length) throw new Error('one-level disclosures must use the complete local results');
    // The remaining interaction scenarios intentionally use a fully open fixture.
    let disclosure;
    while ((disclosure = document.querySelector('#task-list .task-disclosure[aria-expanded=false]'))) disclosure.click();
    window.fetch = originalFetch;
    const listPane = document.querySelector('.task-list-pane');
    const loaded = rows().length;
    row('recur').scrollIntoView({ block: 'center' });
    select('recur');
    document.querySelector('.complete-task').click();
    await wait(() => !row('recur') && document.querySelector('.task-detail h1')?.textContent === 'Routine');
    const first = new URL(location.href).searchParams.get('selected');
    if (!first || first.endsWith(':recur')) throw new Error('completion did not select generated task');
    await wait(() => !document.querySelector('.cancel-task').disabled);
    document.querySelector('.cancel-task').click();
    await wait(() => new URL(location.href).searchParams.get('selected') !== first && !document.querySelector('.cancel-task').disabled);
    if (document.querySelector('.task-detail h1').textContent !== 'Routine') throw new Error('cancel did not select next instance');
    select('neighbor');
    const after = rows().length;
    if (after < loaded) throw new Error('refresh lost matching rows');
    if (!new URL(location.href).searchParams.get('selected').endsWith(':neighbor')) throw new Error('URL selection disagrees');
    if (!row('neighbor').classList.contains('selected')) throw new Error('row selection disagrees');
    const fileToggle = [...document.querySelectorAll('.task-document-toggle')].find(row => row.querySelector('.task-document-path')?.title === '120.plumb').querySelector('.task-disclosure');
    fileToggle.click();
    if (row('neighbor')) throw new Error('collapse did not hide selected row');
    listPane.scrollTop = 0;
    document.querySelector('.jump-task').click();
    const bounds = row('neighbor').getBoundingClientRect();
    const pane = document.querySelector('.task-list-pane').getBoundingClientRect();
    if (bounds.top < pane.top - 1 || bounds.bottom > pane.bottom + 1) throw new Error('mapped focus not visible ' + JSON.stringify({ row: bounds.toJSON(), pane: pane.toJSON(), scroll: document.querySelector('.task-list-pane').scrollTop }));
    // Keep an unchanged neighboring document on screen as the selected tree moves.
    row('task-121').scrollIntoView({ block: 'start' });
    const neighborTop = () => row('task-121').getBoundingClientRect().top;
    const readingTop = neighborTop();
    document.querySelector('.focus-task').click();
    await wait(() => row('neighbor').classList.contains('focused'));
    if (rows().length < after) throw new Error('focus groups swallowed the old frontier');
    if (Math.abs(neighborTop() - readingTop) > 1) throw new Error('Focus moved the reading context ' + readingTop + ' -> ' + neighborTop());
    select('parent');
    const jump = [...document.querySelectorAll('.task-children button')].find(button => button.textContent.includes('Neighbor'));
    if (!jump) throw new Error('missing child navigation');
    jump.click();
    await wait(() => row('neighbor')?.classList.contains('selected'));
    const targetBounds = row('neighbor').getBoundingClientRect();
    const targetPane = listPane.getBoundingClientRect();
    if (targetBounds.top < targetPane.top - 1 || targetBounds.bottom > targetPane.bottom + 1) throw new Error('explicit navigation did not reveal target');
    row('task-121').scrollIntoView({ block: 'start' });
    document.querySelector('.focus-task').click();
    await wait(() => !row('neighbor').classList.contains('focused'));
    if (Math.abs(neighborTop() - readingTop) > 1) throw new Error('Unfocus moved the reading context');
    // Reorder a document without losing it or the viewport anchor.
    row('task-151').scrollIntoView({ block: 'start' });
    const priorityTop = row('task-151').getBoundingClientRect().top;
    select('task-150');
    document.querySelector('.task-property-value[data-property="priority"]').click();
    const form = document.querySelector('.task-property-editor');
    form.elements.value.value = '-100'; form.requestSubmit();
    await wait(() => document.querySelector('.task-property-value[data-property="priority"]')?.textContent === '-100');
    if (!row('task-150') || rows().length < 260) throw new Error('reordered selection disappeared ' + JSON.stringify({ count: rows().length, present: !!row('task-150'), summary: document.querySelector('#task-summary').textContent, selected: document.querySelector('.task-detail h1')?.textContent, notice: document.querySelector('#notification').textContent }));
    if (Math.abs(row('task-151').getBoundingClientRect().top - priorityTop) > 1) throw new Error('Priority edit moved the reading context');
    return { loaded, after, selected: document.querySelector('.task-detail h1').textContent };
  })()`);
  assert.equal(result.selected, 'Task 150');
  console.log('Full results, recur completion, selection, grouping and reorder:', result);
  // An external deletion goes through the same coordinator as local mutations.
  await unlink(join(root, '150.plumb'));
  await waitFor(() => evaluate('!contextTest.row("task-150")'));
  assert.equal(await evaluate('document.querySelector(".task-detail h1")?.textContent === "Task 150"'), false);
  // User selection while a mutation is awaiting its response wins over the old handler.
  await evaluate(`(() => {
    const original = window.fetch;
    window.fetch = async (...args) => {
      const response = await original(...args);
      if (String(args[0]).endsWith('/focus')) {
        window.focusResponsePending = true;
        await new Promise(r => setTimeout(r, 700));
      }
      return response;
    };
    contextTest.select('task-259');
    document.querySelector('.focus-task').click();
  })()`);
  await waitFor(() => evaluate('Boolean(window.focusResponsePending)'));
  await evaluate("contextTest.select('task-220')");
  await waitFor(() => evaluate("contextTest.row('task-259')?.classList.contains('focused')"));
  assert.equal(await evaluate('document.querySelector(".task-detail h1").textContent'), 'Task 220');
  const selection = await evaluate('new URL(location.href).searchParams.get("selected")');
  for (const width of [390, 1200]) {
    await command('Emulation.setDeviceMetricsOverride', { width, height: 800, deviceScaleFactor: 1, mobile: width === 390 });
    await evaluate('new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))');
    assert.equal(await evaluate('new URL(location.href).searchParams.get("selected")'), selection);
    assert.equal(await evaluate('document.querySelector(".task-detail h1").textContent'), 'Task 220');
  }
  console.log('In-flight selection and viewport resize passed');
  await evaluate(`(async () => {
    const { wait, rows } = contextTest;
    const anonymous = rows().find(row => row.textContent.includes('Anonymous routine'));
    if (!anonymous) throw new Error('missing anonymous recurrence fixture');
    anonymous.querySelector('.task-row').click();
    const oldSelection = new URL(location.href).searchParams.get('selected');
    const pane = document.querySelector('.task-list-pane');
    contextTest.row('task-121').scrollIntoView({ block: 'start' });
    const readingTop = contextTest.row('task-121').getBoundingClientRect().top;
    document.querySelector('.complete-task').click();
    await wait(() => new URL(location.href).searchParams.get('selected') !== oldSelection
      && document.querySelector('.task-detail h1')?.textContent === 'Anonymous routine'
      && !document.querySelector('.cancel-task').disabled);
    const selected = new URL(location.href).searchParams.get('selected');
    if (!selected || selected === oldSelection) throw new Error('filtered successor not selected');
    const jump = document.querySelector('.jump-task');
    if (jump.getAttribute('aria-disabled') !== 'true' || !jump.title) throw new Error('filtered successor jump not disabled with reason');
    if (Math.abs(contextTest.row('task-121').getBoundingClientRect().top - readingTop) > 1) throw new Error('recurrence moved reading position');
    const scroll = pane.scrollTop;
    jump.click();
    if (pane.scrollTop !== scroll || new URL(location.href).searchParams.get('selected') !== selected) throw new Error('disabled jump navigated');
    if (rows().some(row => row.textContent.includes('Anonymous routine'))) throw new Error('filtered successor was injected into tree');
    document.querySelector('.cancel-task').click();
    await wait(() => new URL(location.href).searchParams.get('selected') !== selected
      && !document.querySelector('.cancel-task').disabled);
    if (document.querySelector('.task-detail h1').textContent !== 'Anonymous routine'
      || document.querySelector('.jump-task').getAttribute('aria-disabled') !== 'true') throw new Error('off-list cancel lost successor detail');
    if (Math.abs(contextTest.row('task-121').getBoundingClientRect().top - readingTop) > 1) throw new Error('off-list cancel moved reading position');
    contextTest.select('neighbor');
    document.querySelector('.jump-task').click();
  })()`);
  await command('Emulation.setDeviceMetricsOverride', { width: 390, height: 800, deviceScaleFactor: 1, mobile: true });
  await evaluate('new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))');
  const jumpSelection = await evaluate('new URL(location.href).searchParams.get("selected")');
  await evaluate("document.querySelector('.jump-task').click()");
  assert.equal(await evaluate('document.body.classList.contains("detail-open")'), false);
  assert.equal(await evaluate('new URL(location.href).searchParams.get("selected")'), jumpSelection);
  assert.equal(await evaluate('(() => { const rect = document.querySelector(".task-list-item.selected").getBoundingClientRect(); return rect.top >= 0 && rect.bottom <= innerHeight; })()'), true);
  await evaluate("document.querySelector('.task-list-item.selected .task-row').click()");
  assert.equal(await evaluate('document.body.classList.contains("detail-open")'), true);
  await command('Emulation.setDeviceMetricsOverride', { width: 1200, height: 800, deviceScaleFactor: 1, mobile: false });
  // Change selection while recurrence response is delayed: never steal it back.
  await evaluate(`(() => {
    const original = window.fetch;
    window.fetch = async (...args) => {
      const response = await original(...args);
      if (String(args[0]).endsWith('/cancel')) {
        window.closeResponsePending = true;
        await new Promise(r => setTimeout(r, 700));
      }
      return response;
    };
    const routine = contextTest.rows().find(row => row.querySelector('strong')?.textContent === 'Routine');
    if (!routine) throw new Error('missing recurring task for response race');
    routine.querySelector('.task-row').click();
    document.querySelector('.cancel-task').click();
  })()`);
  await waitFor(() => evaluate('Boolean(window.closeResponsePending)'));
  await evaluate("contextTest.select('task-220')");
  await waitFor(() => evaluate('!document.querySelector(".cancel-task").disabled'));
  await delay(900);
  assert.equal(await evaluate('document.querySelector(".task-detail h1").textContent'), 'Task 220');
  console.log('Filtered successor selection and disabled jump, mobile jump, and recurrence response race passed');
  // Delayed old responses cannot replace a newer search result.
  await evaluate(`(() => {
    const original = window.fetch;
    window.fetch = async (...args) => {
      const response = await original(...args);
      if (String(args[0]).includes('/api/query') && JSON.parse(args[1]?.body || '{}').query === 'Task 1') {
        await new Promise(r => setTimeout(r, 900));
      }
      return response;
    };
    const search = document.querySelector('#task-search');
    search.value = 'Task 1'; search.dispatchEvent(new Event('input'));
  })()`);
  await delay(350);
  await evaluate(`(() => { const input = document.querySelector('#task-search'); input.value = 'Task 259'; input.dispatchEvent(new Event('input')); })()`);
  await waitFor(() => evaluate('Boolean(contextTest.row("task-259")) && contextTest.rows().length === 1'));
  await delay(1000);
  assert.equal(await evaluate('contextTest.rows().length'), 1);
  assert.equal(await evaluate('Boolean(contextTest.row("task-259"))'), true);
  console.log('External deletion and stale response exclusion passed');
  await evaluate(`(async () => {
    const { wait } = contextTest;
    const selected = new URL(location.href).searchParams.get('selected');
    document.querySelector('#new-task').click();
    await wait(() => document.querySelector('.task-form [name="title"]') === document.activeElement);
    const form = document.querySelector('.task-form');
    form.elements.title.value = 'Task 259';
    form.requestSubmit();
    await wait(() => !document.querySelector('.task-form') && /Task created/.test(document.querySelector('#notification').textContent));
    if (new URL(location.href).searchParams.get('selected') !== selected) throw new Error('same-title insertion stole selection');
  })()`);
  console.log('Same-title insertion preserves selection');
  // Cold URL selection opens the group containing the matching task.
  const retainedUrl = new URL(`${origin}/tasks`);
  retainedUrl.searchParams.set('cel', 'priority != null && priority >= 0');
  retainedUrl.searchParams.set('selected', selection);
  await command('Page.navigate', { url: retainedUrl.href });
  await waitFor(() => evaluate(`(() => { const error = document.querySelector('.task-filters .query-error'); if (error && !error.hidden && error.textContent) throw new Error(error.textContent); return document.querySelector('.task-detail h1')?.textContent === 'Task 220'; })()`));
  assert.equal(await evaluate('Boolean(document.querySelector(".task-list-item.selected"))'), true);
  assert.equal(await evaluate('document.querySelector(".jump-task").getAttribute("aria-disabled")'), 'false');
  await evaluate('document.querySelector(".jump-task").click()');
  await waitFor(() => evaluate('Boolean(document.querySelector(".task-list-item.selected"))'));
  const excluded = await evaluate(`(async () => {
    const wait = async test => {
      for (let i = 0; i < 200; i++) { if (test()) return; await new Promise(r => setTimeout(r, 50)); }
      throw new Error('selection retention timed out');
    };
    const row = id => [...document.querySelectorAll('.task-list-item')].find(r => r.dataset.taskKey.endsWith(':' + id));
    const pane = document.querySelector('.task-list-pane');
    [...document.querySelectorAll('.task-document-toggle')]
      .find((item) => item.querySelector('.task-document-path')?.title === '221.plumb')
      ?.querySelector('.task-disclosure[aria-expanded=false]')?.click();
    row('task-221').scrollIntoView({ block: 'start' });
    const before = row('task-221').getBoundingClientRect().top;
    const selected = new URL(location.href).searchParams.get('selected');
    document.querySelector('.task-property-value[data-property="priority"]').click();
    const form = document.querySelector('.task-property-editor');
    form.elements.value.value = '-100'; form.requestSubmit();
    await wait(() => document.querySelector('.jump-task')?.getAttribute('aria-disabled') === 'true');
    if (row('task-220')) throw new Error('excluded task was injected into the tree');
    if (document.querySelector('.task-detail h1').textContent !== 'Task 220') throw new Error('filtered selection lost');
    if (new URL(location.href).searchParams.get('selected') !== selected) throw new Error('filtered URL selection lost');
    if (Math.abs(row('task-221').getBoundingClientRect().top - before) > 1) throw new Error('filter exit moved reading position');
    const jump = document.querySelector('.jump-task');
    if (!jump.title || !document.getElementById(jump.getAttribute('aria-describedby'))?.textContent) throw new Error('missing disabled explanation');
    const scroll = pane.scrollTop;
    jump.click();
    if (pane.scrollTop !== scroll) throw new Error('disabled jump navigated');
    // The retained detail must remain editable and carry the latest revision.
    document.querySelector('.focus-task').click();
    await wait(() => document.querySelector('.focus-task')?.textContent === 'Unfocus' && !document.querySelector('.focus-task').disabled);
    if (document.querySelector('.task-detail h1').textContent !== 'Task 220' || row('task-220')) throw new Error('off-list focus lost selection');
    document.querySelector('.task-property-value[data-property="priority"]').click();
    const restore = document.querySelector('.task-property-editor');
    restore.elements.value.value = '1'; restore.requestSubmit();
    await wait(() => document.querySelector('.jump-task')?.getAttribute('aria-disabled') === 'false');
    if (!row('task-220')?.classList.contains('selected')) throw new Error('restored row is not selected');
    if (Math.abs(row('task-221').getBoundingClientRect().top - before) > 1) throw new Error('restoring membership moved reading position');
    return selected;
  })()`);
  assert.equal(excluded, selection);
  console.log('Manual jump, filtered selection, disabled explanation and continued editing passed');
  await command('Page.navigate', { url: `${origin}/tasks?q=Document%20without%20id` });
  await waitFor(() => evaluate('Boolean(document.querySelector(".task-unfocused-files"))'));
  await evaluate('document.querySelector(".task-unfocused-files").click()');
  await waitFor(() => evaluate('Boolean(document.querySelector(".task-list-item .task-row"))'));
  await evaluate(`(async () => {
    const wait = async test => {
      for (let i = 0; i < 200; i++) { if (test()) return; await new Promise(r => setTimeout(r, 50)); }
      throw new Error('document task editing timed out: ' + document.querySelector('#notification').textContent);
    };
    document.querySelector('.task-list-item .task-row').click();
    const selected = new URL(location.href).searchParams.get('selected');
    if (!selected.endsWith('/document-task')) throw new Error('not a document locator');
    document.querySelector('.add-task-property').click();
    const picker = document.querySelector('.task-property-picker');
    picker.value = 'priority'; picker.dispatchEvent(new Event('change'));
    let form = document.querySelector('.task-property-editor');
    form.elements.value.value = '7'; form.requestSubmit();
    await wait(() => document.querySelector('.task-property-value[data-property="priority"]')?.textContent === '7');
    document.querySelector('.task-property-value[data-property="priority"]').click();
    form = document.querySelector('.task-property-editor');
    form.elements.value.value = '9'; form.requestSubmit();
    await wait(() => document.querySelector('.task-property-value[data-property="priority"]')?.textContent === '9');
    document.querySelector('.edit-task').click();
    await wait(() => document.querySelector('.task-form [name="title"]')?.value === 'Document without id');
    form = document.querySelector('.task-form');
    form.elements.due.value = '2099-01-02T10:00';
    form.requestSubmit();
    await wait(() => document.querySelector('.task-property-value[data-property="due"]'));
    document.querySelector('.focus-task').click();
    await wait(() => document.querySelector('.focus-task')?.textContent === 'Unfocus' && !document.querySelector('.focus-task').disabled);
    if (new URL(location.href).searchParams.get('selected') !== selected) throw new Error('document identity changed after editing');
  })()`);
  const documentSource = await readFile(join(root, 'document.plumb'), 'utf8');
  assert.ok(documentSource.includes('`= priority 9'));
  assert.match(documentSource, /^`= due +2099-01-02T/m);
  assert.ok(documentSource.endsWith('Body stays.\n'));
  assert.equal(documentSource.includes('`@'), false);
  console.log('Document task without id supports add/edit property, form save and focus');


} finally {
  socket?.close();
  for (const child of children.reverse()) {
    if (child.exitCode === null && child.signalCode === null) {
      const exited = once(child, 'exit'); child.kill('SIGTERM');
      await Promise.race([exited, delay(3000)]);
      if (child.exitCode === null && child.signalCode === null) { child.kill('SIGKILL'); await exited; }
    }
  }
  await rm(temporary, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
}
