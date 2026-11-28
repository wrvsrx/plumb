// Task list folding.
//
// A task query returns a flat, server-ordered record list whose parent and
// subtask records stay contiguous: focused document groups come first, and
// within one document every parent is followed by its complete subtree. The
// Web app renders that list as document headings plus indented task rows, so
// folding is a pure projection over the records rather than a re-query.
//
// A collapsed document hides every task in that file. A collapsed task hides
// its whole descendant subtree and reports how many rows it hides, so the
// collapsed row can still show what it stands for.

// Count direct subtasks per parent among the records the current query
// returned. Parents filtered out of the result set are not parents here: the
// records the server returned are the only rows the list can fold.
export function taskChildCounts(tasks) {
  const rendered = new Set(tasks.map((task) => task.key));
  const counts = new Map();
  for (const task of tasks) {
    if (!task.parentKey || !rendered.has(task.parentKey)) continue;
    counts.set(task.parentKey, (counts.get(task.parentKey) || 0) + 1);
  }
  return counts;
}

// Build a presentation forest from the complete filtered, ordered results.
// The server supplies real owner
// identities and labels: context rows never invent tasks or matching results.
function taskForest(tasks) {
  const documents = new Map();
  const nodes = new Map(tasks.map((task) => [task.key, {
    task, children: [], total: 1, focusedCount: task.focused ? 1 : 0,
  }]));
  const parents = new Map();
  const owners = new Map(tasks.filter((task) => task.sourceStart !== undefined && task.locator?.kind !== 'document')
    .map((task) => [JSON.stringify([task.path, task.sourceStart]), nodes.get(task.key)]));
  const contexts = new Map();
  const tasksByDocument = new Map(tasks.filter((task) => task.locator?.kind === 'document').map((task) => [task.path, nodes.get(task.key)]));
  const attach = (parent, node) => {
    if (parents.has(node)) return;
    parents.set(node, parent);
    parent.children.push(node);
  };
  for (const task of tasks) {
    if (!documents.has(task.path)) documents.set(task.path, {
      path: task.path, children: [], total: 0, focusedCount: 0,
      segments: [{ title: task.ancestry?.[0] || task.path, documentId: task.documentId, revision: task.revision, start: null }],
    });
    const document = documents.get(task.path);
    const node = nodes.get(task.key);
    if (task.context) {
      let parent = document;
      const documentTask = tasksByDocument.get(task.path);
      if (documentTask && documentTask !== node) {
        attach(document, documentTask);
        parent = documentTask;
      }
      const ancestry = [...task.context];
      // Empty heads are omitted from context labels, but a retained task still
      // owns its descendants and must remain an independent actionable row.
      const taskParent = nodes.get(task.parentKey)?.task;
      if (taskParent && taskParent.locator?.kind !== 'document'
        && !ancestry.some((ancestor) => ancestor.start === taskParent.sourceStart)) {
        ancestry.push({ start: taskParent.sourceStart });
        ancestry.sort((a, b) => a.start - b.start);
      }
      for (const ancestor of ancestry) {
        let owner = owners.get(JSON.stringify([task.path, ancestor.start]));
        if (!owner) {
          const key = JSON.stringify([task.path, task.revision, ancestor.start]);
          owner = contexts.get(key);
          if (!owner) {
            owner = { kind: 'context', key, path: task.path, facet: ancestor.facet,
              segments: [{ ...ancestor, documentId: task.documentId, revision: task.revision }],
              children: [], total: 0, focusedCount: 0 };
            contexts.set(key, owner);
          }
        }
        attach(parent, owner);
        parent = owner;
      }
      attach(parent, node);
    } else {
      const parent = nodes.get(task.parentKey);
      attach(parent && parent.task.path === task.path ? parent : document, node);
    }
  }
  // Postorder without recursion; context depth is independent of task depth.
  const ordered = [], pending = [...documents.values()];
  while (pending.length) {
    const node = pending.pop();
    ordered.push(node);
    pending.push(...node.children);
  }
  for (const node of ordered.reverse()) {
    const parent = parents.get(node);
    if (parent) {
      parent.total += node.total;
      parent.focusedCount += node.focusedCount;
      // Structural context is transparent to the task's direct-child count.
      parent.taskChildCount = (parent.taskChildCount || 0) + (node.task ? 1 : node.taskChildCount || 0);
    }
  }
  return [...documents.values()];
}

function groupKey(parent) {
  if (parent.groupOwner) return JSON.stringify(['context', parent.groupOwner]);
  return JSON.stringify(parent.task ? ['task', parent.task.key] : parent.kind === 'context' ? ['context', parent.key] : ['document', parent.path]);
}
const FILES_GROUP = JSON.stringify(['files']);
// Query result arrays are immutable snapshots; obsolete trees can be collected.
const displayTrees = new WeakMap();

// Transform the presentation tree before flattening. Groups are real display
// parents; source task parentKey/depth never changes.
function taskProjection(tasks) {
  if (displayTrees.has(tasks)) return displayTrees.get(tasks);
  // A document task owns the file's tree; it replaces the virtual file row.
  const documents = taskForest(tasks).map((document) => (
    document.children.find((node) => node.task?.locator?.kind === 'document') || document
  ));
  // Compact only the retained structural tree, before focus groups hide branches.
  const pending = [...documents];
  while (pending.length) {
    const node = pending.pop();
    if (!node.task && !node.facet) {
      while (node.children.length === 1 && node.children[0].kind === 'context' && !node.children[0].facet) {
        const child = node.children[0];
        node.segments.push(...child.segments);
        (node.contextKeys ||= []).push(child.key, ...(child.contextKeys || []));
        node.children = child.children;
        node.groupOwner = child.key;
      }
    }
    pending.push(...node.children);
  }
  // The virtual root follows the same grouping rule even with zero focused tasks.
  const root = { children: documents };
  const work = [root];
  while (work.length) {
    const parent = work.pop();
    const focused = parent.children.filter((node) => node.focusedCount > 0);
    const plain = parent.children.filter((node) => node.focusedCount === 0);
    parent.children = [...focused];
    if (plain.length) parent.children.push({
      kind: 'group', key: parent === root ? FILES_GROUP : groupKey(parent),
      children: plain, total: plain.reduce((sum, node) => sum + node.total, 0),
      documents: parent === root ? plain.length : 0, focusedCount: 0,
    });
    work.push(...focused);
  }
  const parents = new Map(), byTask = new Map();
  work.push(root);
  while (work.length) {
    const parent = work.pop();
    for (const child of parent.children) {
      if (parent !== root) parents.set(child, parent);
      if (child.task) byTask.set(child.task.key, child);
      // Only a file with one task opens its structural path by default.
      if (!child.kind && !child.task && child.total === 1 ||
          child.kind === 'context' && parent.singleTaskPath) child.singleTaskPath = true;
      work.push(child);
    }
  }
  const projection = { roots: root.children, parents, byTask };
  displayTrees.set(tasks, projection);
  return projection;
}

// Fold keys share the same stable task/file/context identities as group owners.
function rowFoldKey(row) {
  if (row.kind === 'context') return ['context', row.key];
  if (row.task) return ['task', row.task.key];
  return ['document', row.path];
}

function rowFolded(state, row) {
  if (row.kind === 'group') return !state.expandedGroups?.has(row.key);
  if (!row.children.length) return false;
  const [kind, key] = rowFoldKey(row);
  const manual = kind === 'task' ? state.tasks : kind === 'document' ? state.documents : state.contexts;
  return manual?.has(key) || row.contextKeys?.some((alias) => state.contexts?.has(alias))
    || (row.focusedCount === 0 && !row.singleTaskPath && !state.expandedNodes?.has(JSON.stringify([kind, key])));
}

export function setTaskRowExpanded(state, row, expanded) {
  if (row.kind === 'group') {
    const groups = state.expandedGroups ||= new Set();
    if (expanded) groups.add(row.key);
    else groups.delete(row.key);
    return;
  }
  const [kind, key] = rowFoldKey(row);
  const manual = kind === 'task' ? (state.tasks ||= new Set())
    : kind === 'document' ? (state.documents ||= new Set()) : (state.contexts ||= new Set());
  const encoded = JSON.stringify([kind, key]);
  const nodes = state.expandedNodes ||= new Set();
  if (expanded) {
    manual.delete(key);
    for (const alias of row.contextKeys || []) state.contexts?.delete(alias);
    nodes.add(encoded);
  } else {
    manual.add(key);
    nodes.delete(encoded);
  }
}

export function taskListItems(tasks, collapsed = {}) {
  const items = [];
  const work = taskProjection(tasks).roots.map((node) => ({ node, depth: 0 })).reverse();
  while (work.length) {
    const { node, depth, documentRow: ownerDocument } = work.pop();
    let documentRow = ownerDocument;
    const folded = Boolean(rowFolded(collapsed, node));
    if (node.kind === 'group') {
      items.push({ ...node, depth, collapsed: folded });
      if (folded && documentRow) documentRow.hidden += node.total;
    } else if (node.kind === 'context') {
      items.push({ ...node, depth, collapsed: folded, hidden: folded ? node.total : 0 });
      if (folded && documentRow) documentRow.hidden += node.total;
    } else if (!node.task) {
      documentRow = {
        kind: 'document', path: node.path, total: node.total, depth,
        segments: node.segments, contextKeys: node.contextKeys,
        hidden: folded ? node.total : 0, collapsed: folded, focusedCount: node.focusedCount,
      };
      items.push(documentRow);
    } else {
      const childCount = node.taskChildCount || 0;
      const hiddenCount = folded ? node.total - 1 : 0;
      if (documentRow) documentRow.hidden += hiddenCount;
      items.push({ kind: 'task', task: node.task, depth, childCount,
        collapsed: folded, hiddenCount, focusedCount: node.focusedCount });
    }
    if (!folded) for (let index = node.children.length - 1; index >= 0; index -= 1) {
      work.push({ node: node.children[index], depth: depth + 1, documentRow });
    }
  }
  return items;
}

// Ancestor keys of a task, nearest parent first, resolved against the rendered
// record list.
export function taskAncestorKeys(tasks, task) {
  const byKey = new Map(tasks.map((candidate) => [candidate.key, candidate]));
  const ancestors = [];
  let current = task;
  while (current && current.parentKey && byKey.has(current.parentKey)) {
    ancestors.push(current.parentKey);
    current = byKey.get(current.parentKey);
  }
  return ancestors;
}

// Drop the fold state that hides a task, so selection can always reveal the
// row it selected. Returns true when anything actually changed.
export function revealTask(collapsed, tasks, task) {
  return revealTasks(collapsed, tasks, task ? [task] : []);
}

// Reveal only ancestors of the target rows, using the same compacted and
// grouped display tree as rendering. Shared ancestors are visited once.
export function revealTasks(collapsed, tasks, targets) {
  if (!targets.length) return false;
  const { parents, byTask } = taskProjection(tasks);
  const visited = new Set();
  let changed = false;
  for (const { key } of targets) {
    for (let row = parents.get(byTask.get(key)); row && !visited.has(row); row = parents.get(row)) {
      visited.add(row);
      if (!rowFolded(collapsed, row)) continue;
      setTaskRowExpanded(collapsed, row, true);
      changed = true;
    }
  }
  return changed;
}
