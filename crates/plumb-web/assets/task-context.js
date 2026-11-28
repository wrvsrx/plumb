import { revealTask, revealTasks, taskAncestorKeys, taskListItems } from './task-tree.js';

// Interaction identity is separate from the business-level focused flag.
// Offset locators have no cross-revision identity; never guess by title/offset.
function identity(task) {
  return task.locator?.kind === 'offset'
    ? JSON.stringify([task.key, task.revision]) : JSON.stringify([task.key]);
}

export function captureTaskContext(tasks, selected, collapsed, selectedTask = null) {
  return {
    tasks,
    selected,
    selectedTask,
    visible: taskListItems(tasks, collapsed).filter((item) => item.kind === 'task').map((item) => item.task),
    collapsed: {
      documents: new Set(collapsed.documents),
      contexts: new Set(collapsed.contexts),
      tasks: new Set(collapsed.tasks),
      expandedGroups: new Set(collapsed.expandedGroups),
      expandedNodes: new Set(collapsed.expandedNodes),
    },
  };
}

// A source selection is valid only in its observed document revision. Mutation
// handoffs additionally bind the old revision, so later edits cannot reuse them.
function acceptsHandoff(selected, old, handoff) {
  return handoff && selected === handoff.from
    && (!handoff.fromRevision || old?.revision === handoff.fromRevision);
}

export function taskSelectionRequest(selected, task, handoff = null) {
  if (acceptsHandoff(selected, task, handoff)) {
    return { selectedTask: handoff.to, selectedTaskRevision: handoff.revision || null };
  }
  if (task?.locator?.kind === 'offset') {
    return { selectedTask: selected, selectedTaskRevision: task.revision };
  }
  return { selectedTask: selected, selectedTaskRevision: null };
}

export function reconcileTaskContext(context, tasks, handoff = null, selectedTask = null) {
  const current = new Map(tasks.map((task) => [identity(task), task]));
  const previous = new Map(context.tasks.map((task) => [task.key, task]));
  const surviving = (task) => task && current.get(identity(task));
  const collapsed = {
    documents: new Set(context.collapsed.documents),
    contexts: new Set(context.collapsed.contexts),
    tasks: new Set(context.collapsed.tasks),
    expandedGroups: new Set(context.collapsed.expandedGroups),
    expandedNodes: new Set(context.collapsed.expandedNodes),
  };
  const revisions = new Map(tasks.map((task) => [task.path, task.revision]));
  for (const key of collapsed.contexts) {
    const [path, revision] = JSON.parse(key);
    if (revisions.has(path) && revisions.get(path) !== revision) collapsed.contexts.delete(key);
  }
  // Do not transfer offset-based folding to a different node in a new revision.
  for (const key of collapsed.tasks) {
    const old = previous.get(key);
    if (old?.locator?.kind === 'offset' && !surviving(old)) collapsed.tasks.delete(key);
  }
  for (const keys of [collapsed.expandedGroups, collapsed.expandedNodes]) {
    for (const key of keys) {
      const [kind, owner] = JSON.parse(key);
      const old = previous.get(owner);
      if (kind === 'context') {
        const [path, revision] = JSON.parse(owner);
        if (revisions.has(path) && revisions.get(path) !== revision) keys.delete(key);
      }
      if (kind === 'task' && old?.locator?.kind === 'offset' && !surviving(old)) keys.delete(key);
    }
  }
  // Preserve the visible frontier when focus grouping inserts new ancestors.
  revealTasks(collapsed, tasks, context.visible.map(surviving).filter(Boolean));
  const previouslyFocused = new Set(context.tasks.filter((task) => task.focused).map(identity));
  revealTasks(collapsed, tasks, tasks.filter((task) => task.focused && !previouslyFocused.has(identity(task))));
  const old = previous.get(context.selected) || context.selectedTask;
  let selected = surviving(old);
  if (!selected && selectedTask?.key === context.selected
    && (!old || identity(old) === identity(selectedTask))) selected = selectedTask;
  if (!old && !selected) selected = tasks.find((task) => task.key === context.selected && task.locator?.kind !== 'offset');
  if (old && !selected) {
    const ancestors = taskAncestorKeys(context.tasks, old);
    const index = context.visible.findIndex((task) => task.key === old.key);
    const neighbors = index < 0 ? [] : [
      ...context.visible.slice(index + 1),
      ...context.visible.slice(0, index).reverse(),
    ].filter((task) => !ancestors.includes(task.key));
    selected = [...neighbors, ...ancestors.map((key) => previous.get(key))]
      .map(surviving).find(Boolean);
  }
  const successor = acceptsHandoff(context.selected, old, handoff)
    && (tasks.find((task) => task.key === handoff.to)
      || (selectedTask?.key === handoff.to ? selectedTask : null));
  if (successor && (!handoff.revision || successor.revision === handoff.revision)) selected = successor;
  if (selected && (!old || selected.key !== old.key) && tasks.includes(selected)) revealTask(collapsed, tasks, selected);
  return { selected: selected?.key || null, collapsed };
}

// Sort belongs to the ongoing tree view, not the membership/search session.
export function taskQueryScope(request) {
  return JSON.stringify([request.query, request.presets, request.filters]);
}

// Viewport observations are ephemeral; selection is deliberately not the
// reading anchor when a neighboring task can carry the browsing context.
export function reconcileTaskViewport(previous, tasks, observations, selected, operation) {
  const old = new Map(previous.map((task) => [task.key, task]));
  const current = new Map(tasks.map((task) => [task.key, task]));
  const active = old.get(operation || selected);
  const candidates = observations.filter(({ key }) => {
    const before = old.get(key), after = current.get(key);
    return before && after && identity(before) === identity(after)
      && before.parentKey === after.parentKey && Boolean(before.focused) === Boolean(after.focused);
  });
  return candidates.find(({ key }) => key !== selected && old.get(key).path !== active?.path)
    || candidates.find(({ key }) => key !== selected && key !== operation)
    || candidates[0] || null;
}
