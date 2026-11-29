// Self-contained browser regression. Run under an explicit hard memory limit.
// Requires a built target/debug/plumb and chromium (or PLUMB_E2E_CHROMIUM).
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdtemp, mkdir, readFile, writeFile, rm } from 'node:fs/promises';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const port = Number(process.env.PLUMB_E2E_PORT || 38949);
const cdpPort = Number(process.env.PLUMB_CDP_PORT || 9249);
const base = `http://127.0.0.1:${port}`;
const delay = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
async function available(port) {
  const server = createServer();
  await new Promise((resolve, reject) => server.once('error', reject).listen(port, '127.0.0.1', resolve));
  await new Promise((resolve) => server.close(resolve));
}
await available(port);
await available(cdpPort);
const temp = await mkdtemp(join(tmpdir(), 'plumb-node-detail-e2e-'));
const root = join(temp, 'notes');
await mkdir(root);
const children = [];
let socket;
let logs = '';
let inspect = async () => '';

function start(binary, args, env = process.env) {
  const child = spawn(binary, args, { env, stdio: ['ignore', 'pipe', 'pipe'] });
  child.on('error', (error) => { logs += String(error); });
  for (const stream of [child.stdout, child.stderr]) stream.on('data', (data) => { logs = (logs + data).slice(-8000); });
  children.push(child);
  return child;
}
async function until(check, message) {
  for (let n = 0; n < 160; n += 1) {
    if (await check()) return;
    if (children.some((child) => child.exitCode !== null)) throw new Error(`test process exited: ${logs}`);
    await delay(50);
  }
  throw new Error(`${message}\n${logs}\n${await inspect()}`);
}
try {
  await writeFile(join(root, 'project.plumb'), '`+ task\n`= title Project\n`= date 2026-11-13\n`= timezone +08:00\n\nDocument body.\n\n`- Rich `!{task}\n `+ task\n `@ target\n `= priority 3\n\n Own `*{body} with `->{other other.plumb} and `->{image image.svg `+{embed}}.\n `- Child\n  `+ task\n  `@ child\n\n  Child body.\n\n`- Sibling\n `+ task\n `@ sibling\n\n Sibling body.\n\n`- 10:00--11:00 `!{Meeting}\n `+ event\n `@ meeting\n\n Event `*{details}.\n');
  await writeFile(join(root, 'hierarchy.plumb'), '`= title Notebook\n\n`# Earlier\n\n`- Top `!{section}\n `()\n  `- Nested\n   `- Nested task\n    `+ task\n    `@ nested\n\n    Nested body.\n');
  await writeFile(join(root, 'jobs.plumb'), '`= title 找工作\n\n`- 国内\n `- 字节\n  `- 约面试情况确认\n   `+ task\n   `@ interview\n  `- 准备面试\n   `+ task\n   `@ prepare\n `- 腾讯\n  `- 跟进招聘\n   `+ task\n   `@ followup\n`- Empty branch\n');
  await writeFile(join(root, 'event-parent.plumb'), '`= title Event context\n\n`- 2026-11-13T12:00:00Z Context event\n `+ event\n `@ context-event\n `- Follow up meeting\n  `+ task\n  `@ event-child\n');
  await writeFile(join(root, 'other.plumb'), '`= title Ordinary\n\nOther `!{document}.\n');
  const itemPath = join(root, 'item-editor.plumb');
  const itemFixture = '`= title Item editor\n\n`# Heading\n   `- Original\n     continuation\n    `@ original\n    `- Kept child\n   `- Kept neighbor\n\n`- Source task\n `= custom before\n `+ task\n `= review later\n `- Task child\n\n`# Agenda section\n `- 2026-11-13T12:00:00Z Source event\n  `+ event\n  `- Event child\n';
  await writeFile(itemPath, itemFixture);
  await writeFile(join(root, 'image.svg'), '<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20"><rect width="20" height="20"/></svg>');
  start(process.env.PLUMB_E2E_BINARY || fileURLToPath(new URL('../../../target/debug/plumb', import.meta.url)),
    ['site', 'serve', '--root', root, '--port', String(port)], { ...process.env, PLUMB_CACHE_DIR: join(temp, 'cache') });
  await until(async () => { try { return (await fetch(base)).ok; } catch { return false; } }, 'server not ready');
  start(process.env.PLUMB_E2E_CHROMIUM || 'chromium', [
    '--headless', '--disable-gpu', '--no-sandbox', '--disable-dev-shm-usage', '--disable-features=BackForwardCache',
    `--user-data-dir=${join(temp, 'chromium')}`, `--remote-debugging-port=${cdpPort}`, 'about:blank',
  ]);
  let pages;
  await until(async () => {
    try { pages = await fetch(`http://127.0.0.1:${cdpPort}/json`).then((r) => r.json()); return pages.some((p) => p.type === 'page'); } catch { return false; }
  }, 'Chromium not ready');
  socket = new WebSocket(pages.find((p) => p.type === 'page').webSocketDebuggerUrl);
  await new Promise((resolve, reject) => { socket.addEventListener('open', resolve, { once: true }); socket.addEventListener('error', reject, { once: true }); });
  let id = 0;
  const pending = new Map();
  socket.addEventListener('message', ({ data }) => {
    const message = JSON.parse(data);
    if (message.method === 'Runtime.exceptionThrown') logs += JSON.stringify(message.params.exceptionDetails);
    if (pending.has(message.id)) { pending.get(message.id)(message); pending.delete(message.id); }
  });
  const command = (method, params = {}) => new Promise((resolve) => {
    const current = ++id;
    pending.set(current, resolve);
    socket.send(JSON.stringify({ id: current, method, params }));
  });
  async function evaluate(expression) {
    const result = await command('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
    assert.equal(result.result?.exceptionDetails, undefined, JSON.stringify(result));
    return result.result.result.value;
  }
  await command('Runtime.enable');
  inspect = () => evaluate(`JSON.stringify({url: location.href, text: document.querySelector('#note-panel')?.innerText, notification: document.querySelector('#notification')?.innerText, resources: performance.getEntriesByType('resource').map(r => r.name)})`);
  async function navigate(url) {
    await command('Page.navigate', { url });
    const target = new URL(url);
    await until(() => evaluate(`location.pathname === ${JSON.stringify(target.pathname)} && ${target.searchParams.has('current') ? `new URLSearchParams(location.search).get('current') === ${JSON.stringify(target.searchParams.get('current'))} &&` : ''} document.readyState === 'complete'`), 'navigation did not complete');
  }
  const row = `(title) => [...document.querySelectorAll('.task-list-item')].find(r => r.querySelector('strong')?.textContent === title)`;
  const graph = await fetch(`${base}/api/graph`).then(r => r.json());
  const project = graph.nodes.find(node => node.title === 'Project').id;
  const ordinary = graph.nodes.find(node => node.title === 'Ordinary').id;
  const loaded = (host) => evaluate(`Boolean(document.querySelector('${host} .note-content:not([aria-busy])'))`);
  const select = async (title) => {
    await until(() => evaluate(`Boolean((${row})(${JSON.stringify(title)}))`), `missing task ${title}`);
    await evaluate(`(${row})(${JSON.stringify(title)}).querySelector('.task-row').click()`);
  };
  async function openTasks(url = `${base}/tasks`) {
    await navigate(url);
    await until(() => evaluate(`Boolean(document.querySelector('.task-unfocused-files'))`), 'task group missing');
    // This suite exercises details and scroll geometry on an open fixture.
    await evaluate(`(() => {
      let toggle;
      while ((toggle = document.querySelector('#task-list [aria-expanded="false"]'))) toggle.click();
    })()`);
  }
  for (const width of [1280, 390]) {
    await command('Emulation.setDeviceMetricsOverride', { width, height: 900, deviceScaleFactor: 1, mobile: width < 600 });
    await openTasks(`${base}/tasks?q=${encodeURIComponent('面试')}`);
    await until(() => evaluate(`document.querySelectorAll('.task-list-item').length === 2`), 'filtered interview tasks missing');
    assert.deepEqual(await evaluate(`[...document.querySelectorAll('.task-context-segment')].map(b => b.textContent)`), ['找工作', '国内', '字节']);
    await evaluate(`document.querySelector('.task-document-group .task-disclosure').click()`);
    assert.equal(await evaluate(`document.querySelectorAll('.task-list-item').length`), 0);
    await evaluate(`document.querySelector('.task-document-group .task-disclosure').click()`);
    assert.equal(await evaluate(`document.querySelectorAll('.task-list-item').length`), 2);
    await evaluate(`[...document.querySelectorAll('.task-context-segment')].find(b => b.textContent === '字节').click()`);
    await until(() => evaluate(`document.querySelector('#task-panel h1')?.textContent === '字节' && !document.querySelector('#task-panel [aria-busy]')`), 'company detail missing');
    const contextUrl = await evaluate('location.href');
    await navigate(contextUrl);
    await until(() => evaluate(`document.querySelector('#task-panel h1')?.textContent === '字节' && !document.querySelector('#task-panel [aria-busy]')`), 'context URL did not restore');
    await openTasks();
    await until(() => evaluate(`Boolean([...document.querySelectorAll('.task-context-segment')].find(b => b.textContent === '腾讯'))`), 'branching context missing');
    const jobsShape = await evaluate(`[...document.querySelectorAll('.task-document-path')].filter(p => ['找工作', '字节', '腾讯'].some(t => p.textContent.includes(t))).map(p => p.textContent)`);
    assert.deepEqual(jobsShape, ['找工作 / 国内', '字节', '腾讯']);
    const eventContext = await evaluate(`[...document.querySelectorAll('.task-context-segment')].find(b => b.textContent.includes('Context event'))?.textContent`);
    assert.ok(eventContext);
    await evaluate(`[...document.querySelectorAll('.task-context-segment')].find(b => b.textContent.includes('Context event')).click()`);
    await until(() => evaluate(`document.querySelector('#task-panel h1')?.textContent === 'Context event' && Boolean(document.querySelector('#task-panel .edit-event'))`), 'event ancestor detail missing');
    await evaluate(`document.querySelector('#task-panel .edit-event').click()`);
    await until(() => evaluate(`location.pathname === '/agenda' && Boolean(document.querySelector('#event-panel .event-form'))`), 'event ancestor edit did not enter agenda');
    await navigate(`${base}/graph?current=${ordinary}`);
    await until(() => loaded('#note-panel'), 'ordinary document missing');
    assert.equal(await evaluate(`document.querySelector('#note-panel .node-detail').dataset.facet`), '');
    assert.equal(await evaluate(`document.querySelector('#note-panel .note-content strong').textContent`), 'document');
    await navigate(`${base}/graph?current=${project}`);
    await until(() => evaluate(`Boolean(document.querySelector('#note-panel .task-detail .complete-task'))`), 'graph task facet missing');
    const graphBody = await evaluate(`document.querySelector('#note-panel .note-content').innerHTML`);
    const graphFields = await evaluate(`document.querySelector('#note-panel .task-fields').textContent`);
    await openTasks();
    await until(() => evaluate(`Boolean([...document.querySelectorAll('.task-context-segment')].find(b => b.textContent === 'Nested'))`), 'compact context missing');
    await evaluate(`[...document.querySelectorAll('.task-context-segment')].find(b => b.textContent === 'Nested').click()`);
    await until(() => evaluate(`document.querySelector('#task-panel h1')?.textContent === 'Nested' && !document.querySelector('#task-panel [aria-busy]')`), 'context node detail missing');
    assert.equal(await evaluate(`new URLSearchParams(location.search).has('contextStart')`), true);
    await evaluate(`window.originalFetch = window.fetch; window.fetch = (...args) => String(args[0]).includes('/api/node/') ? new Promise(resolve => { window.releaseNodeDetail = () => resolve(window.originalFetch(...args)); }) : window.originalFetch(...args)`);
    await select('Nested task');
    assert.equal(await evaluate(`document.querySelector('#task-panel .note-content').getAttribute('aria-busy')`), 'true');
    assert.deepEqual(await evaluate(`[...document.querySelectorAll('#task-panel .node-breadcrumbs button')].map(b => b.textContent)`), ['Notebook', 'Top section', 'Nested']);
    assert.equal(await evaluate(`document.querySelector('#task-panel .node-breadcrumbs').textContent.includes('#nested')`), false);
    await evaluate(`window.fetch = window.originalFetch; window.releaseNodeDetail()`);
    await until(() => loaded('#task-panel'), 'nested content missing');
    assert.deepEqual(await evaluate(`[...document.querySelectorAll('#task-panel .node-breadcrumbs button')].map(b => b.textContent)`), ['Notebook', 'Top section', 'Nested']);
    assert.equal(await evaluate(`(${row})('Nested task').querySelector('.task-ancestry') === null`), true);
    assert.deepEqual(await evaluate(`[...document.querySelectorAll('.task-document-group')].find(r => r.textContent.includes('Notebook')).querySelector('.task-document-path').textContent.split(' / ')`), ['Notebook', 'Top section', 'Nested']);
    assert.equal(await evaluate(`document.querySelector('#task-panel .task-fields').textContent.includes('nested')`), true);
    await evaluate(`Object.defineProperty(navigator, 'clipboard', {configurable: true, value: {writeText: async text => { window.copiedId = text; }}}); [...document.querySelectorAll('#task-panel button')].find(b => b.textContent === 'Copy ID').click()`);
    await until(() => evaluate(`window.copiedId === 'nested'`), 'copy ID missing');
    await evaluate(`document.querySelectorAll('#task-panel .node-breadcrumbs button')[2].click()`);
    await until(() => evaluate(`document.querySelector('#task-panel h1')?.textContent === 'Nested' && !document.querySelector('#task-panel [aria-busy]')`), 'idless section breadcrumb missing');
    assert.equal(await evaluate(`document.querySelector('#task-panel .note-content').textContent.includes('Nested body')`), true);
    await select('Project');
    await until(() => loaded('#task-panel'), 'document task content missing');
    assert.equal(await evaluate(`document.querySelector('#task-panel .note-content').innerHTML`), graphBody);
    assert.equal(await evaluate(`document.querySelector('#task-panel .task-fields').textContent`), graphFields);
    await select('Rich task');
    await until(() => loaded('#task-panel'), 'task content missing');
    assert.equal(await evaluate(`document.querySelector('#task-panel h1 strong').textContent`), 'task');
    assert.equal(await evaluate(`document.querySelector('#task-panel .note-content em').textContent`), 'body');
    assert.equal(await evaluate(`document.querySelector('#task-panel .note-content img').getAttribute('src').startsWith('/resource/')`), true);
    assert.equal(await evaluate(`document.querySelector('#task-panel .note-content').textContent.includes('Sibling')`), false);
    assert.equal(await evaluate(`document.querySelector('#task-panel .note-content').textContent.includes('Document body')`), false);
    await evaluate(`document.querySelector('#task-panel .task-children button').click()`);
    await until(() => evaluate(`document.querySelector('#task-panel .note-content')?.textContent.includes('Child body')`), 'child navigation lost');
    assert.deepEqual(await evaluate(`[...document.querySelectorAll('#task-panel .node-breadcrumbs button')].map(b => b.textContent)`), ['Project', 'Rich task']);
    await evaluate(`document.querySelectorAll('#task-panel .node-breadcrumbs button')[1].click()`);
    await until(() => evaluate(`document.querySelector('#task-panel h1')?.textContent === 'Rich task' && !document.querySelector('#task-panel [aria-busy]')`), 'parent breadcrumb missing');
    await evaluate(`document.querySelector('#task-panel .node-breadcrumbs button').click()`);
    await until(() => evaluate(`document.querySelector('#task-panel .note-content')?.textContent.includes('Document body')`), 'document breadcrumb missing');
    await select('Rich task');
    await until(() => loaded('#task-panel'), 'task content missing again');
    await evaluate(`document.querySelector('#task-panel .note-content a[data-plumb-document]').click()`);
    await until(() => evaluate(`document.querySelector('#note-panel .note-content strong')?.textContent === 'document'`), 'body link did not navigate');
    await navigate(`${base}/agenda`);
    await until(() => evaluate(`Boolean(document.querySelector('.event-row'))`), 'agenda event missing');
    await evaluate(`document.querySelector('.event-row').click()`);
    await until(() => loaded('#event-panel'), 'event content missing');
    assert.equal(await evaluate(`document.querySelector('#event-panel h1').textContent`), 'Meeting');
    assert.equal(await evaluate(`document.querySelector('#event-panel h1 strong').textContent`), 'Meeting');
    assert.equal(await evaluate(`document.querySelector('#event-panel .note-content em').textContent`), 'details');
    assert.equal(await evaluate(`document.querySelector('#event-panel .note-content').textContent.includes('Own')`), false);
    assert.equal(await evaluate('document.documentElement.scrollWidth > document.documentElement.clientWidth'), false);
  }
  // Hold a real response, switch selection, then release it out of order.
  await openTasks();
  await select('Sibling');
  await until(() => loaded('#task-panel'), 'sibling content missing');
  const holdNext = `(() => {
    const original = window.fetch;
    window.fetch = async (...args) => {
      const response = await original(...args);
      if (String(args[0]).includes('/api/node/') && String(args[0]).includes('taskId=target')) {
        window.fetch = original;
        await new Promise(resolve => { window.releaseDetail = resolve; });
      }
      return response;
    };
  })()`;
  await evaluate(holdNext);
  await select('Rich task');
  await until(() => evaluate(`typeof window.releaseDetail === 'function'`), 'request was not held');
  await select('Sibling');
  await until(() => loaded('#task-panel'), 'new selection did not load');
  await evaluate(`window.releaseDetail()`);
  await delay(200);
  assert.equal(await evaluate(`document.querySelector('#task-panel h1').textContent`), 'Sibling');
  assert.equal(await evaluate(`document.querySelector('#task-panel .note-content').textContent.includes('Own')`), false);
  // A late result cannot replace a form the user has started filling.
  await evaluate(`delete window.releaseDetail`);
  await evaluate(holdNext);
  await select('Rich task');
  await until(() => evaluate(`typeof window.releaseDetail === 'function'`), 'second request was not held');
  await evaluate(`document.querySelector('#task-panel .edit-task').click()`);
  await until(() => evaluate(`Boolean(document.querySelector('#task-panel form input[name="title"]'))`), 'task editor missing');
  await evaluate(`document.querySelector('#task-panel input[name="title"]').value = 'Unsaved edit'; window.releaseDetail()`);
  await delay(200);
  assert.equal(await evaluate(`document.querySelector('#task-panel input[name="title"]').value`), 'Unsaved edit');
  // Content failures stay visible; never substitute the containing document.
  await evaluate(`(() => { const original = window.fetch; window.fetch = (...args) => {
    if (String(args[0]).includes('/api/node/')) { window.fetch = original; return Promise.resolve(new Response('stale revision', {status: 409})); }
    return original(...args);
  }; })()`);
  await select('Sibling');
  await until(() => evaluate(`document.querySelector('#task-panel .node-content-error')?.textContent.includes('stale revision')`), 'content error was hidden');
  // A task opened from Graph uses that identity when entering its editor.
  await navigate(`${base}/graph?current=${project}`);
  await until(() => evaluate(`Boolean(document.querySelector('#note-panel .edit-task'))`), 'graph edit action missing');
  await evaluate(`document.querySelector('#note-panel .edit-task').click()`);
  await until(() => evaluate(`document.querySelector('#task-panel input[name="title"]')?.value === 'Project'`), 'graph task action targeted another task');
  const itemDocument = graph.nodes.find(node => node.title === 'Item editor').id;
  await navigate(`${base}/graph?current=${itemDocument}`);
  await until(() => evaluate(`Boolean(document.querySelector('#note-panel li .edit-item-head'))`), 'editable list item missing');
  await evaluate(`document.querySelector('#note-panel li .edit-item-head').click()`);
  const editor = `document.querySelector('.item-head-editor')`;
  const input = `${editor}.querySelector('textarea')`;
  const editorReady = () => evaluate(`Boolean(document.querySelector('.item-head-editor textarea:not([disabled])'))`);
  const submit = `${editor}.querySelector('form').requestSubmit()`;
  await until(editorReady, 'item source missing');
  assert.equal(await evaluate(`${input}.value`), '`- Original\n  continuation');
  await evaluate(`${input}.value = ${JSON.stringify('`- Invalid {')}; ${submit}`);
  await until(() => evaluate(`${editor}?.querySelector('.item-head-message').textContent.includes('syntax.')`), 'strict syntax error missing');
  assert.equal(await evaluate(`${input}.value`), '`- Invalid {');
  assert.equal(await readFile(itemPath, 'utf8'), itemFixture);
  await evaluate(`${input}.value = ${JSON.stringify('`- Updated\n   continuation')}; ${submit}`);
  await until(() => evaluate(`!${editor} && document.querySelector('#note-panel .note-content')?.textContent.includes('Updated') && !document.querySelector('#note-panel [aria-busy]')`), 'saved Graph preview did not refresh');
  const updated = itemFixture.replace('Original\n     continuation', 'Updated\n      continuation');
  assert.equal(await readFile(itemPath, 'utf8'), updated);
  assert.equal(await evaluate(`document.querySelector('#note-panel h1').textContent`), 'Item editor');
  assert.ok(await evaluate(`document.querySelector('#note-panel .note-content').textContent.includes('Kept neighbor')`));

  await evaluate(`document.querySelector('#note-panel li .edit-item-head').click()`);
  await until(editorReady, 'saved item could not be reopened');
  await evaluate(`${input}.value = ${JSON.stringify('`- Draft from browser')}`);
  const external = updated.replace('Updated', 'External title');
  await writeFile(itemPath, external);
  await until(() => evaluate(`document.querySelector('#note-panel .note-content')?.textContent.includes('External title')`), 'external revision was not published');
  await evaluate(submit);
  await until(() => evaluate(`${editor}?.querySelector('.item-head-message').textContent.includes('the document changed')`), 'stale item conflict missing');
  assert.equal(await evaluate(`${input}.value`), '`- Draft from browser');
  assert.equal(await readFile(itemPath, 'utf8'), external);
  await evaluate(`${editor}.querySelector('.cancel-item-head').click()`);
  await until(() => evaluate(`!${editor}`), 'old editor did not close');
  const editItem = async (control, oldSource, newSource) => {
    await until(() => evaluate(`Boolean(document.querySelector('${control}'))`), `${control} missing`);
    await evaluate(`window.itemEditControl = document.querySelector('${control}'); window.itemEditControl.click()`);
    await until(editorReady, `${control} source missing`);
    const source = await evaluate(`${input}.value`);
    assert.equal(control.endsWith('properties') ? source.replace(/\n+/g, '\n').trimEnd() : source, oldSource);
    await evaluate(`${input}.value = ${JSON.stringify(newSource)}; ${submit}`);
    await until(() => evaluate(`!${editor} && !window.itemEditControl.isConnected && Boolean(document.querySelector('${control}'))`), `${control} did not reload`);
  };

  const graphProperties = '#note-panel li .edit-item-properties';
  const propertySource = '`= custom\n `= nested value';
  await evaluate(`window.graphPropertyButton = document.querySelector('${graphProperties}'); window.graphPropertyButton.click()`);
  await until(editorReady, 'Graph property source missing');
  assert.equal(await evaluate(`${editor}.querySelector('h2').textContent`), 'Edit properties');
  assert.equal(await evaluate(`${input}.value`), '');
  for (const protectedSource of ['`@ changed', '`+ task', '`- Would replace child']) {
    await evaluate(`${input}.value = ${JSON.stringify(protectedSource)}; ${submit}`);
    await until(() => evaluate(`${editor}?.open && !${editor}.querySelector('[type="submit"]').disabled && Boolean(${editor}.querySelector('.item-head-message').textContent)`), 'protected source was not rejected');
    assert.equal(await evaluate(`${input}.value`), protectedSource);
    assert.equal(await readFile(itemPath, 'utf8'), external);
  }
  await evaluate(`${input}.value = ${JSON.stringify(propertySource)}; ${submit}`);
  await until(() => evaluate(`!${editor} && !window.graphPropertyButton.isConnected && Boolean(document.querySelector('${graphProperties}'))`), 'Graph property save did not refresh its preview');
  const withGraphProperties = await readFile(itemPath, 'utf8');
  assert.match(withGraphProperties, /^    `= custom\n(?:\n)*     `= nested value$/m);
  assert.match(withGraphProperties, /^    `@ original$/m);
  assert.match(withGraphProperties, /^    `- Kept child\n   `- Kept neighbor$/m);
  await evaluate(`document.querySelector('${graphProperties}').click()`);
  await until(editorReady, 'saved nested value could not be reopened');
  assert.equal((await evaluate(`${input}.value`)).replace(/\n+/g, '\n').trimEnd(), propertySource);
  await evaluate(`${editor}.querySelector('.cancel-item-head').click()`);

  await openTasks(`${base}/tasks?q=${encodeURIComponent('Source task')}`);
  await select('Source task');
  assert.ok(await evaluate(`Boolean(document.querySelector('#task-panel .edit-task'))`));
  // The longer UTF-8 head moves the anonymous task's declaration offset, and
  // the new title no longer matches the filter. Its selected detail must stay.
  await editItem('#task-panel .note-actions .edit-item-head', '`- Source task', '`- 改过的更长任务');
  await until(() => evaluate(`document.querySelector('#task-panel h1')?.textContent === '改过的更长任务'`), 'anonymous task selection lost');
  assert.equal(await evaluate(`location.pathname`), '/tasks');
  assert.equal(await evaluate(`new URLSearchParams(location.search).get('q')`), 'Source task');
  await editItem('#task-panel .note-content .edit-item-head', '`- Task child', '`- Updated task child');
  await until(() => evaluate(`document.querySelector('#task-panel .note-content')?.textContent.includes('Updated task child')`), 'nested task detail did not refresh');
  assert.equal(await evaluate(`document.querySelector('#task-panel h1').textContent`), '改过的更长任务');
  // The first property changes the anonymous task's facet offset; the second
  // follows that facet and must not be counted in its remapping.
  await editItem('#task-panel .note-actions .edit-item-properties', '`= custom before\n`= review later', '`= custom substantially longer\n`= review done');
  assert.equal(await evaluate(`document.querySelector('#task-panel h1').textContent`), '改过的更长任务');
  assert.ok(await evaluate(`document.querySelector('#task-panel .note-content').textContent.includes('Updated task child')`));
  const withTaskProperties = await readFile(itemPath, 'utf8');
  assert.match(withTaskProperties, /^ `= custom substantially longer\n\n* `\+ task\n\n* `= review done\n\n* `- Updated task child$/m);

  await navigate(`${base}/agenda`);
  const sourceEvent = `[...document.querySelectorAll('.event-row')].find(row => row.querySelector('strong')?.textContent === 'Source event')`;
  await until(() => evaluate(`Boolean(${sourceEvent})`), 'agenda item missing');
  await evaluate(`${sourceEvent}.click()`);
  assert.ok(await evaluate(`Boolean(document.querySelector('#event-panel .edit-event'))`));
  await editItem('#event-panel .note-actions .edit-item-head', '`- 2026-11-13T12:00:00Z Source event', '`- 2026-11-13T13:00:00Z Updated event');
  await until(() => evaluate(`document.querySelector('#event-panel h1')?.textContent === 'Updated event' && document.querySelector('.event-row.selected strong')?.textContent === 'Updated event'`), 'updated agenda row and detail did not stay selected');
  assert.equal(await evaluate(`location.pathname`), '/agenda');
  const eventBefore = (await fetch(`${base}/api/events`).then(response => response.json())).events.find(event => event.title === 'Updated event');
  await evaluate(`[...document.querySelectorAll('#event-panel .node-breadcrumbs button')].find(b => b.textContent === 'Agenda section').click()`);
  await editItem('#event-panel .note-actions .edit-item-head', '`# Agenda section', '`# Renamed agenda section');
  await until(() => evaluate(`document.querySelector('#event-panel h1')?.textContent === 'Renamed agenda section' && document.querySelector('.event-row.selected strong')?.textContent === 'Updated event'`), 'editing an ancestor lost the current detail or shifted event selection');
  const stale = new URLSearchParams({ selected: eventBefore.key, selected_revision: eventBefore.revision });
  assert.equal((await fetch(`${base}/api/events?${stale}`)).status, 409);
  assert.equal(await readFile(itemPath, 'utf8'), withTaskProperties
    .replace('12:00:00Z Source event', '13:00:00Z Updated event')
    .replace('Agenda section', 'Renamed agenda section'));
  await editItem('#event-panel .note-actions .edit-item-properties', '', '`= custom agenda');
  assert.equal(await evaluate(`document.querySelector('#event-panel h1').textContent`), 'Renamed agenda section');
  assert.equal(await evaluate(`document.querySelector('.event-row.selected strong')?.textContent`), 'Updated event');
  assert.match(await readFile(itemPath, 'utf8'), /^ `= custom agenda\n\n* `- 2026-11-13T13:00:00Z Updated event\n  `\+ event\n  `- Event child$/m);
  console.log('Unified node detail, item source, and item property checks passed for Graph, Tasks and Agenda.');

} finally {
  socket?.close();
  for (const child of children.reverse()) {
    if (child.exitCode !== null) continue;
    child.kill('SIGTERM');
    for (let n = 0; n < 40 && child.exitCode === null && child.signalCode === null; n += 1) await delay(50);
    if (child.exitCode === null && child.signalCode === null) {
      child.kill('SIGKILL');
      await new Promise((resolve) => child.once('exit', resolve));
    }
  }
  await rm(temp, { recursive: true, force: true, maxRetries: 3, retryDelay: 100 });
}
