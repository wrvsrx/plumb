import assert from 'node:assert/strict';
import test from 'node:test';

import { revealTask, revealTasks, setTaskRowExpanded, taskAncestorKeys, taskChildCounts, taskListItems } from './task-tree.js';

function task(path, key, depth, parentKey = null) {
  return { path, key, depth, parentKey };
}

// notes/one.plumb
//   A
//     B
//       C
//     D
// notes/two.plumb
//   E
//     F
const tasks = [
  task('notes/one.plumb', 'a', 0),
  task('notes/one.plumb', 'b', 1, 'a'),
  task('notes/one.plumb', 'c', 2, 'b'),
  task('notes/one.plumb', 'd', 1, 'a'),
  task('notes/two.plumb', 'e', 0),
  task('notes/two.plumb', 'f', 1, 'e'),
];

const filesKey = JSON.stringify(['files']);
const focusedTasks = tasks.map((task) => ({ ...task, focused: task.key === 'c' }));
const visibleKeys = (items) => items.filter((item) => item.kind === 'task').map((item) => item.task.key);
const openedFiles = (records, folds = {}) => {
  const expanded = {};
  revealTasks(expanded, records, records);
  return taskListItems(records, { ...expanded, ...folds }).slice(1);
};

function shape(items) {
  return items.map((item) => (item.kind === 'document'
    ? `doc:${item.path}:${item.hidden}/${item.total}:${item.collapsed}`
    : `${item.task.key}:${item.collapsed}:${item.hiddenCount}`));
}

test('child counts only describe subtasks in the rendered record list', () => {
  assert.deepEqual(Array.from(taskChildCounts(tasks)), [['a', 2], ['b', 1], ['e', 1]]);
  // Dropping the root leaves stale parent pointers behind; they must not turn
  // an unrendered record into a foldable row.
  const partial = tasks.filter((candidate) => candidate.key !== 'a');
  assert.deepEqual(Array.from(taskChildCounts(partial)), [['b', 1], ['e', 1]]);
});

test('an unfolded list keeps every document and task in source order', () => {
  assert.deepEqual(shape(openedFiles(tasks)), [
    'doc:notes/one.plumb:0/4:false',
    'a:false:0', 'b:false:0', 'c:false:0', 'd:false:0',
    'doc:notes/two.plumb:0/2:false',
    'e:false:0', 'f:false:0',
  ]);
});

test('collapsing a document hides its tasks and reports the hidden count', () => {
  const items = openedFiles(tasks, { documents: new Set(['notes/one.plumb']) });
  assert.deepEqual(shape(items), [
    'doc:notes/one.plumb:4/4:true',
    'doc:notes/two.plumb:0/2:false',
    'e:false:0', 'f:false:0',
  ]);
});

test('collapsing a task hides its whole subtree and counts hidden descendants', () => {
  assert.deepEqual(
    shape(openedFiles(tasks, { tasks: new Set(['a']) })),
    [
      'doc:notes/one.plumb:3/4:false',
      'a:true:3',
      'doc:notes/two.plumb:0/2:false',
      'e:false:0', 'f:false:0',
    ],
  );
  assert.deepEqual(
    shape(openedFiles(tasks, { tasks: new Set(['b']) })),
    ['doc:notes/one.plumb:1/4:false', 'a:false:0', 'b:true:1', 'd:false:0', 'doc:notes/two.plumb:0/2:false', 'e:false:0', 'f:false:0'],
  );
});

test('outer collapse wins while nested collapse state is retained', () => {
  const collapsed = { tasks: new Set(['a', 'b']) };
  assert.deepEqual(shape(openedFiles(tasks, collapsed)), [
    'doc:notes/one.plumb:3/4:false',
    'a:true:3',
    'doc:notes/two.plumb:0/2:false',
    'e:false:0', 'f:false:0',
  ]);
  collapsed.tasks.delete('a');
  assert.deepEqual(shape(openedFiles(tasks, collapsed)).slice(0, 5), [
    'doc:notes/one.plumb:1/4:false', 'a:false:0', 'b:true:1', 'd:false:0', 'doc:notes/two.plumb:0/2:false',
  ]);
});

test('a collapsed task without rendered subtasks folds nothing', () => {
  const items = openedFiles(tasks, { tasks: new Set(['c', 'f']) });
  assert.deepEqual(shape(items), [
    'doc:notes/one.plumb:0/4:false', 'a:false:0', 'b:false:0', 'c:false:0', 'd:false:0',
    'doc:notes/two.plumb:0/2:false', 'e:false:0', 'f:false:0',
  ]);
});

test('a collapsed subtree never leaks into the next document', () => {
  const items = openedFiles(tasks, { tasks: new Set(['d']) });
  const two = items.filter((item) => item.kind === 'task' && item.task.path === 'notes/two.plumb');
  assert.deepEqual(two.map((item) => item.task.key), ['e', 'f']);
});

test('ancestors resolve through the rendered records and reveal clears them', () => {
  const collapsed = { documents: new Set(['notes/one.plumb']), tasks: new Set(['a', 'b']) };
  const deepest = tasks.find((candidate) => candidate.key === 'c');
  assert.deepEqual(taskAncestorKeys(tasks, deepest), ['b', 'a']);
  assert.equal(revealTask(collapsed, tasks, deepest), true);
  assert.equal(collapsed.documents.has('notes/one.plumb'), false);
  assert.deepEqual(Array.from(collapsed.tasks), []);
  assert.equal(revealTask(collapsed, tasks, deepest), false);
});

test('unfocused files and task subtrees initially disclose one level at a time', () => {
  const folds = {};
  const items = () => taskListItems(tasks, folds);
  const [group, ...rows] = items();
  assert.deepEqual(rows, []);
  assert.deepEqual([group.key, group.depth, group.documents, group.total, group.collapsed],
    [filesKey, 0, 2, 6, true]);
  assert.deepEqual(taskListItems([]), []);
  setTaskRowExpanded(folds, group, true);
  const [, firstFile, secondFile] = items();
  assert.deepEqual(items().map((row) => row.kind), ['group', 'document', 'document']);
  assert.ok(firstFile.collapsed && secondFile.collapsed);
  setTaskRowExpanded(folds, firstFile, true);
  assert.deepEqual(visibleKeys(items()), ['a']);
  const open = (key) => setTaskRowExpanded(folds, items().find((row) => row.task?.key === key), true);
  open('a');
  assert.deepEqual(visibleKeys(items()), ['a', 'b', 'd']);
  open('b');
  assert.deepEqual(visibleKeys(items()), ['a', 'b', 'c', 'd']);
  setTaskRowExpanded(folds, firstFile, false);
  assert.deepEqual(visibleKeys(items()), []);
  setTaskRowExpanded(folds, firstFile, true);
  assert.deepEqual(visibleKeys(items()), ['a', 'b', 'c', 'd'], 'nested manual expansion survives');
  const jumpFolds = {};
  assert.equal(revealTask(jumpFolds, tasks, tasks[2]), true);
  assert.deepEqual(visibleKeys(taskListItems(tasks, jumpFolds)), ['a', 'b', 'c', 'd']);
});

test('local folds reuse the snapshot tree and do not revisit hidden task records', () => {
  let reads = 0;
  const makeRecords = (size) => Array.from({ length: size }, (_, i) => ({
    ...task(`note-${i}.plumb`, `task-${i}`, 0),
    get focused() { reads += 1; return false; },
  }));
  for (const size of [4, 400]) {
    const records = makeRecords(size);
    const before = reads;
    assert.equal(taskListItems(records)[0].total, size);
    assert.equal(reads - before, size);
    assert.equal(taskListItems(records, { expandedGroups: new Set([filesKey]) }).length, size * 2 + 1);
    assert.equal(taskListItems(records).length, 1);
    assert.equal(reads - before, size);
  }
});

test('focus retains its ancestor path and groups entire unfocused sibling trees and files', () => {
  const items = taskListItems(focusedTasks);
  assert.deepEqual(visibleKeys(items), ['a', 'b', 'c']);
  const groups = items.filter((item) => item.kind === 'group');
  assert.deepEqual(groups.map((item) => [item.total, item.documents, item.collapsed]), [[1, 0, true], [2, 1, true]]);
  assert.equal(items[0].focusedCount, 1);
  assert.equal(items[0].hidden, 1);
  assert.equal(items.find((item) => item.task?.key === 'a').focusedCount, 1);
  assert.equal(focusedTasks[0].focused, false, 'ancestor aggregation does not focus the ancestor');
});

test('one unfocused group includes multiple siblings and all their descendants', () => {
  const input = [...focusedTasks.slice(0, 4), task('notes/one.plumb', 'x', 1, 'a'), task('notes/one.plumb', 'y', 2, 'x')];
  const group = taskListItems(input).find((item) => item.kind === 'group');
  assert.equal(group.total, 3);
  const folds = { expandedGroups: new Set([group.key]) };
  const rows = taskListItems(input, folds);
  assert.deepEqual(visibleKeys(rows), ['a', 'b', 'c', 'd', 'x']);
  setTaskRowExpanded(folds, rows.find((row) => row.task?.key === 'x'), true);
  assert.deepEqual(visibleKeys(taskListItems(input, folds)), ['a', 'b', 'c', 'd', 'x', 'y']);
  // Re-query with fresh objects keeps the manual choice and source order.
  assert.deepEqual(visibleKeys(taskListItems(structuredClone(input), folds)), ['a', 'b', 'c', 'd', 'x', 'y']);
});

test('manually expanded unfocused files do not create recursive automatic groups', () => {
  const items = taskListItems(focusedTasks);
  const files = items.find((item) => item.kind === 'group' && item.documents);
  const folds = { expandedGroups: new Set([files.key]) };
  const expanded = taskListItems(focusedTasks, folds);
  assert.deepEqual(visibleKeys(expanded), ['a', 'b', 'c']);
  assert.equal(expanded.find((row) => row.path === 'notes/two.plumb').collapsed, true);
  assert.equal(expanded.filter((item) => item.kind === 'group').length, 2);
});

test('file focus counts survive manual collapse and omit filtered-out tasks', () => {
  const folds = { documents: new Set(['notes/one.plumb']) };
  assert.equal(taskListItems(focusedTasks, folds)[0].focusedCount, 1);
  const filtered = focusedTasks.filter((task) => task.key !== 'c');
  assert.equal(taskListItems(filtered)[0].focusedCount, 0);
  assert.deepEqual(taskListItems(filtered).map((item) => [item.kind, item.total]), [['group', 5]]);
});

test('selection reveals an unfocused task through its group and manual ancestor folds', () => {
  const folds = { documents: new Set(['notes/one.plumb']), tasks: new Set(['a']) };
  assert.equal(revealTask(folds, focusedTasks, focusedTasks[3]), true);
  assert.deepEqual(visibleKeys(taskListItems(focusedTasks, folds)), ['a', 'b', 'c', 'd']);
  assert.equal(revealTask(folds, focusedTasks, focusedTasks[3]), false);
  revealTask(folds, focusedTasks, focusedTasks[5]);
  assert.deepEqual(visibleKeys(taskListItems(focusedTasks, folds)), ['a', 'b', 'c', 'd', 'e', 'f']);
});

test('focus transitions reveal the new branch, retain manual folds on refresh, and fall back to the folded root', () => {
  const folds = { tasks: new Set(['b']) };
  assert.deepEqual(visibleKeys(taskListItems(focusedTasks, folds)), ['a', 'b']);
  revealTask(folds, focusedTasks, focusedTasks[2]);
  assert.deepEqual(visibleKeys(taskListItems(focusedTasks, folds)), ['a', 'b', 'c']);
  folds.tasks.add('b');
  assert.deepEqual(visibleKeys(taskListItems(structuredClone(focusedTasks), folds)), ['a', 'b']);
  folds.tasks.clear();
  assert.deepEqual(visibleKeys(taskListItems(tasks, folds)), []);
});

test('refreshing with another unfocused file keeps one outer group and its manual expansion', () => {
  const folds = {};
  const first = taskListItems(focusedTasks, folds);
  const files = first.find((item) => item.kind === 'group' && item.documents);
  folds.expandedGroups = new Set([files.key]);
  const appended = [...focusedTasks, task('notes/three.plumb', 'g', 0)];
  const items = taskListItems(appended, folds);
  assert.equal(items.filter((item) => item.kind === 'group' && item.documents).length, 1);
  assert.equal(items.find((item) => item.kind === 'group' && item.documents).documents, 2);
  assert.deepEqual(visibleKeys(items), ['a', 'b', 'c', 'g']);
  assert.equal(items.find((row) => row.path === 'notes/three.plumb').collapsed, false);
});

test('display depth comes from tree edges and groups add one parent level', () => {
  const initial = taskListItems(focusedTasks);
  const parent = initial.find((item) => item.task?.key === 'a');
  const branch = initial.find((item) => item.task?.key === 'b');
  const group = initial.find((item) => item.kind === 'group' && !item.documents);
  assert.equal(parent.depth, 1);
  assert.equal(branch.depth, 2);
  assert.equal(group.depth, branch.depth);
  const folds = { expandedGroups: new Set([group.key]) };
  const expanded = taskListItems(focusedTasks, folds);
  assert.equal(expanded.find((item) => item.task?.key === 'd').depth, group.depth + 1);
  const filtered = taskListItems([focusedTasks[2]]);
  assert.equal(filtered.find((item) => item.kind === 'task').depth, 1);
  assert.equal(focusedTasks[2].depth, 2, 'source depth is unchanged');
});

test('document task replaces the virtual file row and retains foldable children', () => {
  const records = [
    { ...task('project.plumb', 'document', 1), locator: { kind: 'document' } },
    task('project.plumb', 'child', 1, 'document'),
    task('other.plumb', 'other', 0),
  ];
  const rows = openedFiles(records);
  assert.deepEqual(rows.map((row) => [row.kind, row.task?.key || row.path, row.depth]), [
    ['task', 'document', 1], ['task', 'child', 2],
    ['document', 'other.plumb', 1], ['task', 'other', 2],
  ]);
  const collapsed = { tasks: new Set(['document']) };
  assert.equal(openedFiles(records, collapsed)[0].hiddenCount, 1);
  assert.equal(revealTask(collapsed, records, records[1]), true);
  assert.equal(collapsed.tasks.size, 0);
});

test('focused document task groups unfocused children at their sibling depth', () => {
  const records = [
    { ...task('project.plumb', 'document', 0), locator: { kind: 'document' }, focused: true },
    task('project.plumb', 'child', 1, 'document'),
  ];
  const rows = taskListItems(records);
  assert.equal(rows.length, 2);
  assert.equal(rows[0].task.key, 'document');
  assert.equal(rows[0].depth, 0);
  assert.equal(rows[1].kind, 'group');
  assert.equal(rows[1].depth, 1);
  const collapsed = {};
  revealTask(collapsed, records, records[1]);
  assert.equal(taskListItems(records, collapsed).at(-1).task.key, 'child');
});

function contextual(key, start, context = [], extra = {}) {
  return { ...task('jobs.plumb', key, 0), sourceStart: start, context,
    ancestry: ['找工作', ...context.map(node => node.title)], documentId: 'jobs', revision: '1',
    locator: { kind: 'id', id: key }, ...extra };
}
const owner = (start, title, facet = false) => ({ start, title, facet });
const labels = (items) => items.filter(item => item.segments).map(item => item.segments.map(s => s.title).join(' / '));

test('filtered context tree compacts single-child chains and shares branching owners', () => {
  const company = [owner(10, '国内'), owner(20, '字节')];
  const a = contextual('a', 30, company), b = contextual('b', 40, company);
  const c = contextual('c', 60, [owner(10, '国内'), owner(50, '腾讯')]);
  assert.deepEqual(labels(openedFiles([a, b])), ['找工作 / 国内 / 字节']);
  const full = openedFiles([a, b, c]);
  assert.deepEqual(labels(full), ['找工作 / 国内', '字节', '腾讯']);
  assert.deepEqual(full.filter(i => i.kind === 'task').map(i => [i.task.key, i.depth]), [['a', 3], ['b', 3], ['c', 3]]);
  assert.equal(full[0].total, 3);
  assert.deepEqual(labels(openedFiles([])), []);
});

test('same-label owners remain distinct and task/event boundaries never compact', () => {
  const a = contextual('a', 30, [owner(10, 'Same')]);
  const b = contextual('b', 50, [owner(40, 'Same')]);
  assert.deepEqual(labels(openedFiles([a, b])), ['找工作', 'Same', 'Same']);
  const parent = contextual('parent', 20, [owner(10, 'Company')]);
  const child = contextual('child', 40, [owner(10, 'Company'), owner(20, 'Parent', true), owner(30, 'Context')], { parentKey: 'parent' });
  const items = openedFiles([parent, child]);
  assert.deepEqual(labels(items), ['找工作 / Company', 'Context']);
  assert.deepEqual(items.filter(i => i.kind === 'task').map(i => i.task.key), ['parent', 'child']);
  const event = contextual('a', 40, [owner(10, 'Company'), owner(20, 'Meeting', true), owner(30, 'Context')]);
  assert.deepEqual(labels(openedFiles([event])), ['找工作 / Company', 'Meeting', 'Context']);
});

test('a single-task file opens its structural path, but a second task restores the default fold', () => {
  const meeting = owner(10, 'Meeting', true);
  const only = contextual('only', 20, [meeting]);
  const child = contextual('child', 30, [meeting, owner(20, 'Only', true)], { parentKey: 'only' });
  const folds = {};
  const single = [only];
  assert.equal(taskListItems(single, folds).length, 1);
  setTaskRowExpanded(folds, taskListItems(single, folds)[0], true);
  const rows = taskListItems(single, folds);
  assert.deepEqual(rows.map(row => row.kind), ['group', 'document', 'context', 'task']);
  assert.equal(taskListItems([only, child], folds)[1].collapsed, true);
  setTaskRowExpanded(folds, rows[1], false);
  assert.deepEqual(visibleKeys(taskListItems(structuredClone(single), folds)), []);
});

test('document tasks and structural contexts also fold to the deepest level', () => {
  const root = contextual('root', 0, [], { locator: { kind: 'document' } });
  const event = owner(10, 'Meeting', true);
  const child = contextual('child', 20, [event], { parentKey: 'root' });
  const leaf = contextual('leaf', 30, [event, owner(20, 'Child', true)], { parentKey: 'child' });
  const sibling = contextual('sibling', 50, [owner(40, 'Other meeting', true)], { parentKey: 'root' });
  const records = [root, child, leaf, sibling];
  const folds = {};
  const items = () => taskListItems(records, folds);
  const reveal = (item) => setTaskRowExpanded(folds, item, true);
  reveal(items()[0]);
  assert.deepEqual(visibleKeys(items()), ['root']);
  assert.equal(items()[1].collapsed, true);
  reveal(items()[1]);
  assert.deepEqual(labels(items()), ['Meeting', 'Other meeting']);
  assert.ok(items().filter((row) => row.kind === 'context').every((row) => row.collapsed));
  reveal(items()[2]);
  assert.deepEqual(visibleKeys(items()), ['root', 'child']);
  assert.equal(items().find((row) => row.task?.key === 'child').collapsed, true);
  assert.equal(revealTask(folds, records, leaf), true);
  assert.deepEqual(visibleKeys(items()), ['root', 'child', 'leaf']);
  assert.equal(items().at(-1).collapsed, true, 'jump does not unfold sibling context');
});

test('context folding and reveal work through compact chains and focused groups', () => {
  const a = contextual('a', 30, [owner(10, 'Company'), owner(20, 'Team')], { focused: true });
  const b = contextual('b', 40, a.context);
  const contextKey = JSON.stringify(['jobs.plumb', '1', 20]);
  const collapsed = { contexts: new Set([contextKey]), documents: new Set(), tasks: new Set(), expandedGroups: new Set() };
  assert.equal(taskListItems([a, b], collapsed).filter(i => i.kind === 'task').length, 0);
  assert.equal(revealTask(collapsed, [a, b], b), true);
  assert.deepEqual(taskListItems([a, b], collapsed).filter(i => i.kind === 'task').map(i => i.task.key), ['a', 'b']);
});

test('adding an unrelated file does not recompact existing context rows', () => {
  const first = [contextual('a', 30, [owner(10, 'Company')]), contextual('b', 40, [owner(10, 'Company')])];
  const next = contextual('c', 30, [owner(10, 'Elsewhere')], { path: 'other.plumb', documentId: 'other', ancestry: ['Other'] });
  assert.deepEqual(openedFiles([...first, next]).slice(0, 3), openedFiles(first));
});

test('document tasks replace the root while keeping ordinary context children', () => {
  const root = contextual('root', 0, [], { locator: { kind: 'document' } });
  const child = contextual('a', 30, [owner(10, 'Company')], { parentKey: 'root' });
  const items = openedFiles([root, child]);
  assert.equal(items[0].kind, 'task');
  assert.equal(items[0].task.key, 'root');
  assert.deepEqual(labels(items), ['Company']);
});

test('untitled task ancestors remain independent even when context labels skip them', () => {
  const parent = contextual('parent', 10, [], { title: '' });
  const child = contextual('child', 30, [owner(20, 'Context')], { parentKey: 'parent' });
  const items = openedFiles([parent, child]);
  assert.deepEqual(items.map(item => item.kind), ['document', 'task', 'context', 'task']);
  assert.equal(items[1].childCount, 1);
  assert.equal(items[3].depth, 4);
});
