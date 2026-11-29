import {
  addPreset,
  addPresetGroup,
  addSortKey,
  initialPresets,
  normalizeSortKeys,
  moveSortKey,
  readQueryParameters,
  taskByKey,
  togglePresetValue,
  viewFromPath,
  writeQueryParameters,
} from './query-state.js';
import {
  currentTimeInsertionIndex,
  localDateKey,
} from './agenda-state.js';
import { EDITABLE_TASK_PROPERTIES, missingTaskProperties, taskTimeSpent } from './task-ui.js';
import { revealTask, setTaskRowExpanded, taskListItems } from './task-tree.js';
import { installTaskStickyContext } from './task-sticky.js';
import { captureTaskContext, reconcileTaskContext, reconcileTaskViewport, taskQueryScope, taskSelectionRequest } from './task-context.js';
import {
  focusAge,
  focusBadge,
  focusHistory,
  focusInstantLabel,
  isFocused,
} from './focus.js';
import {
  beginMutation,
  createRevisionState,
  endMutation,
  finishRefresh,
  observeRevision,
  queueRevision,
  takeQueuedRevision,
} from './revision-state.js';

(function () {
  'use strict';

  // Read computed colors once per scheme change, never once per node/frame.
  function readGraphPalette() {
    const styles = getComputedStyle(document.documentElement);
    return Object.fromEntries(['canvas', 'red', 'teal', 'unresolved', 'edge-depends',
      'edge-prev', 'edge', 'label-bg', 'ink'].map((name) =>
      [name, styles.getPropertyValue(`--${name}`).trim()]));
  }
  let graphPalette = readGraphPalette();
  window.matchMedia('(prefers-color-scheme: dark)').addEventListener('change', () => {
    graphPalette = readGraphPalette();
    if (state.graphView) {
      state.graphView.backgroundColor(graphPalette.canvas);
      refreshStyles();
    }
  });

  const config = JSON.parse(document.body.dataset.plumbConfig);
  const initialView = viewFromPath(location.pathname);
  const state = {
    graph: null,
    graphBasisKey: null,
    graphResultComplete: false,
    visibleNodes: new Set(),
    graphView: null,
    graphConfigured: false,
    graphScope: null,
    graphFitRevision: 0,
    graphLoadRevision: 0,
    graphViewStates: new Map(),
    renderedNodes: [],
    renderedEdges: [],
    labelBounds: [],
    current: null,
    hovered: null,
    local: false,
    searchTimer: null,
    view: initialView,
    tasks: null,
    selectedTask: null,
    taskContext: null,
    taskDetailHidden: false,
    taskLoadRevision: 0,
    taskNavigation: null,
    taskScope: null,
    collapsed: { contexts: new Set(), documents: new Set(), tasks: new Set(), expandedGroups: new Set() },
    presets: { graph: [], tasks: ['ready', 'blocked'], agenda: [] },
    presetsSpecified: { graph: false, tasks: false, agenda: false },
    query: { graph: '', tasks: '', agenda: '' },
    filters: { graph: [], tasks: [], agenda: [] },
    sort: { graph: ['source'], tasks: ['priority'], agenda: ['source'] },
    sortsSpecified: { graph: false, tasks: false, agenda: false },
    presetRegistry: { graph: [], tasks: [] },
    selectedGraph: null,
    pendingTask: null,
    events: null,
    selectedEvent: null,
    pendingEvent: false,
    agendaPositioned: false,
    agendaRange: null,
    workspaceRevision: createRevisionState(),
    detailForms: { tasks: false, agenda: false },
  };

  const graphElement = document.getElementById('graph');
  const panel = document.getElementById('note-panel');
  const summary = document.getElementById('summary');
  const empty = document.getElementById('graph-empty');
  const search = document.getElementById('search');
  const depth = document.getElementById('depth');
  const direction = document.getElementById('direction');
  const allLabels = document.getElementById('all-labels');
  const globalMode = document.getElementById('global-mode');
  const localMode = document.getElementById('local-mode');
  const graphWorkspace = document.querySelector('.workspace');
  const taskWorkspace = document.querySelector('.task-workspace');
  const graphViewButton = document.getElementById('graph-view');
  const tasksViewButton = document.getElementById('tasks-view');
  const agendaViewButton = document.getElementById('agenda-view');
  const taskSearch = document.getElementById('task-search');
  const taskSummary = document.getElementById('task-summary');
  const taskList = document.getElementById('task-list');
  const taskSticky = installTaskStickyContext(taskList, document.getElementById('task-sticky-context'));
  const taskEmpty = document.getElementById('task-empty');
  const taskPanel = document.getElementById('task-panel');
  const newTaskButton = document.getElementById('new-task');
  const notification = document.getElementById('notification');
  const agendaWorkspace = document.querySelector('.agenda-workspace');
  const eventList = document.getElementById('event-list');
  const eventListPane = document.querySelector('.event-list-pane');
  const agendaNowButton = document.getElementById('agenda-now');
  const eventEmpty = document.getElementById('event-empty');
  const eventPanel = document.getElementById('event-panel');
  const shellMore = document.getElementById('shell-more');
  const shellMenu = document.getElementById('shell-menu');
  const sheet = document.getElementById('sheet');
  const sheetBody = document.getElementById('sheet-body');
  const sheetClose = document.getElementById('sheet-close');
  const scrim = document.getElementById('scrim');
  const detailBack = document.getElementById('detail-back');
  const detailBackLabel = document.getElementById('detail-back-label');
  const newEventFab = document.getElementById('new-event-fab');
  const graphFilters = document.querySelector('.graph-filters');
  const taskFilters = document.querySelector('.task-filters');
  const graphSortLabel = graphFilters.querySelector('.query-sort-label');
  const graphSortSelect = graphFilters.querySelector('.query-sort');
  const celClauses = {
    graph: graphFilters.querySelector('.cel-clauses'),
    tasks: taskFilters.querySelector('.cel-clauses'),
  };
  const taskSort = taskFilters.querySelector('.task-sort');
  const edgeOptions = graphFilters.querySelector('.edge-options');
  const labelsLabel = graphFilters.querySelector('.labels-label');
  const modeGroup = globalMode.closest('.mode');
  const directionLabel = direction.closest('label');
  const depthLabel = depth.closest('label');
  const fitButton = document.getElementById('fit');
  const viewHeads = Array.from(document.querySelectorAll('.view-head'));
  const graphOnlyShell = [];
  const taskOnlyShell = [];
  const narrowQuery = window.matchMedia('(max-width: 899px)');
  let notificationTimer;
  state.narrow = narrowQuery.matches;

  // Narrow shell: controls move between the wide toolbar / filters rows and the
  // overflow menu / filter sheet, while staying the same DOM nodes.
  const shellMoves = [];
  const shellHomes = new Map();

  function registerShellMove(element, host) {
    const home = element.parentNode;
    if (!shellHomes.has(home)) shellHomes.set(home, Array.from(home.children));
    shellMoves.push({ element, host, home });
  }

  graphOnlyShell.push(graphSortLabel, edgeOptions, labelsLabel, celClauses.graph);
  taskOnlyShell.push(taskSort, celClauses.tasks);
  registerShellMove(graphSortLabel, sheetBody);
  registerShellMove(edgeOptions, sheetBody);
  registerShellMove(labelsLabel, sheetBody);
  registerShellMove(taskSort, sheetBody);
  registerShellMove(modeGroup, shellMenu);
  registerShellMove(directionLabel, shellMenu);
  registerShellMove(depthLabel, shellMenu);
  registerShellMove(fitButton, shellMenu);
  registerShellMove(agendaNowButton, shellMenu);
  registerShellMove(summary, shellMenu);
  registerShellMove(taskSummary, document.querySelector('.task-list-pane .view-head-extra'));
  for (const clauses of Object.values(celClauses)) registerShellMove(clauses, sheetBody);

  function shellMenuHasItems() {
    return Array.from(shellMenu.children).some((element) => !element.hidden);
  }

  function syncShell() {
    state.narrow = narrowQuery.matches;
    if (state.narrow) {
      for (const move of shellMoves) move.host.append(move.element);
      summary.hidden = state.view !== 'graph';
      newEventFab.disabled = !config.eventMutations || !state.events?.documents.length;
    } else {
      for (const [home, order] of shellHomes) {
        for (const child of order) home.append(child);
      }
      summary.hidden = false;
      taskSummary.hidden = false;
      agendaNowButton.hidden = false;
      for (const element of graphOnlyShell) element.hidden = false;
      for (const element of taskOnlyShell) element.hidden = false;
    }
    shellMore.hidden = !state.narrow || !shellMenuHasItems();
    newEventFab.hidden = !state.narrow;
    for (const head of viewHeads) head.hidden = !state.narrow;
    document.querySelectorAll('.search-toggle, .filters-toggle').forEach((button) => {
      button.hidden = !state.narrow;
    });
    closeShellMenu();
    closeSheet();
    syncDetail();
  }

  function openShellMenu() {
    if (!state.narrow) return;
    closeSheet();
    shellMenu.hidden = false;
    shellMore.setAttribute('aria-expanded', 'true');
    syncScrim();
  }

  function closeShellMenu() {
    shellMenu.hidden = true;
    shellMore.setAttribute('aria-expanded', 'false');
    syncScrim();
  }

  function openSheet() {
    if (!state.narrow) return;
    closeShellMenu();
    sheet.hidden = false;
    syncScrim();
  }

  function closeSheet() {
    sheet.hidden = true;
    syncScrim();
  }

  function syncScrim() {
    if (!state.narrow) {
      scrim.hidden = true;
      return;
    }
    scrim.hidden = sheet.hidden && shellMenu.hidden;
  }

  function detailOpenFor(view) {
    if (view === 'tasks') return (Boolean(state.selectedTask || state.taskContext) && !state.taskDetailHidden) || state.detailForms.tasks;
    if (view === 'agenda') return Boolean(state.selectedEvent) || state.detailForms.agenda;
    return Boolean(state.selectedGraph || state.current);
  }

  // Narrow screens present the detail as a pushed page (or sheet for events);
  /// wide screens keep it inline in the split layout.
  function syncDetail() {
    const open = state.narrow && detailOpenFor(state.view);
    document.body.classList.toggle('detail-open', open);
    detailBack.hidden = !open;
    if (open) {
      detailBackLabel.textContent = state.view === 'tasks' ? 'Tasks' : (state.view === 'agenda' ? 'Agenda' : 'Graph');
    }
    syncScrim();
  }

  function closeDetail() {
    if (state.view === 'tasks') {
      state.taskContext = null;
      state.selectedTask = null;
      renderTasks();
    } else if (state.view === 'agenda') {
      state.selectedEvent = null;
      renderEvents();
    } else {
      state.current = null;
      state.selectedGraph = null;
      panel.innerHTML = '<div class="note-empty"><h1>Workspace graph</h1><p>Select a note to inspect its content and backlinks.</p></div>';
    }
    updateUrl();
    syncDetail();
  }

  function readUrlState() {
    state.taskDetailHidden = false;
    state.view = viewFromPath(location.pathname);
    const query = readQueryParameters(location.search, state.view);
    state.presets[state.view] = initialPresets(state.view, query);
    state.presetsSpecified[state.view] = query.presetsSpecified;
    state.query[state.view] = query.query;
    state.filters[state.view] = query.filters;
    state.sort[state.view] = query.sort;
    state.sortsSpecified[state.view] = query.sortsSpecified;
    state.current = query.current || config.current || null;
    state.local = Boolean(query.current);
    if (state.view === 'tasks') {
      state.selectedTask = query.selected;
      const params = new URLSearchParams(location.search);
      state.taskContext = params.has('contextDocument') && params.has('contextRevision') ? {
        documentId: params.get('contextDocument'), revision: params.get('contextRevision'),
        start: params.has('contextStart') ? Number(params.get('contextStart')) : null,
      } : null;
      state.taskNavigation = query.selected;
    }
    if (state.view === 'agenda') state.selectedEvent = query.selected;
    state.selectedGraph = state.view === 'graph' ? query.selected : state.selectedGraph;
    if (state.view === 'graph') {
      depth.value = query.depth;
      direction.value = query.direction;
      if (query.kinds.length) {
        edgeOptions.querySelectorAll('input[value]').forEach((input) => {
          input.checked = query.kinds.includes(input.value);
        });
      }
    }
  }

  function routeFor(view) {
    const route = view === 'graph' ? config.graphRoute : (view === 'tasks' ? config.tasksRoute : config.agendaRoute);
    return new URL(route, location.href);
  }

  function updateUrl(mode = 'replace') {
    const url = routeFor(state.view);
    url.search = writeQueryParameters({
      presets: state.presets[state.view],
      presetsSpecified: state.presetsSpecified[state.view],
      query: state.query[state.view],
      filters: state.filters[state.view],
      sort: state.sort[state.view],
      sortsSpecified: state.sortsSpecified[state.view],
      selected: state.view === 'graph' ? state.selectedGraph : (state.view === 'tasks' ? state.selectedTask : state.selectedEvent),
      current: state.view === 'graph' && state.local ? state.current : null,
      depth: depth.value,
      direction: direction.value,
      kinds: state.view === 'graph' ? selectedKinds() : [],
    });
    if (state.view === 'tasks' && state.taskContext) {
      url.searchParams.set('contextDocument', state.taskContext.documentId);
      url.searchParams.set('contextRevision', state.taskContext.revision);
      if (state.taskContext.start != null) url.searchParams.set('contextStart', state.taskContext.start);
    }
    const payload = mode === 'push' ? { plumb: true, detail: detailOpenFor(state.view) } : null;
    history[mode === 'push' ? 'pushState' : 'replaceState'](payload, '', url);
  }

  function notify(message, error = false) {
    clearTimeout(notificationTimer);
    notification.textContent = message;
    notification.classList.toggle('error', error);
    notification.hidden = false;
    notificationTimer = setTimeout(() => { notification.hidden = true; }, error ? 8000 : 4000);
  }

  function setQueryError(view, error) {
    const element = document.querySelector(`.${view === 'graph' ? 'graph' : 'task'}-filters .query-error`);
    element.textContent = error ? `${error.source || 'query'}: ${error.message || error}` : '';
    element.title = element.textContent;
  }

  async function loadPresetRegistry() {
    const response = await fetch(config.presetsUrl, { cache: 'no-store' });
    if (!response.ok) throw new Error(await response.text());
    state.presetRegistry = await response.json();
    renderPresetControls('graph');
    renderPresetControls('tasks');
  }

  function groupLabel(group) {
    return `${group.charAt(0).toUpperCase()}${group.slice(1)}`;
  }

  function renderPresetControls(view, { openGroup = null } = {}) {
    const container = document.querySelector(`.${view === 'graph' ? 'graph' : 'task'}-filters`);
    const menu = container.querySelector('.preset-menu');
    const chips = container.querySelector('.preset-chips');
    const registry = state.presetRegistry[view] || [];
    menu.replaceChildren();
    const registeredGroups = Array.from(new Set(registry.map((preset) => preset.group).filter(Boolean)));
    registeredGroups
      .filter((group) => !registry.some((preset) => preset.group === group && state.presets[view].includes(preset.id)))
      .forEach((group) => {
        const button = document.createElement('button');
        button.type = 'button';
        button.role = 'menuitem';
        button.textContent = groupLabel(group);
        button.addEventListener('click', () => {
          state.presetsSpecified[view] = true;
          state.presets[view] = addPresetGroup(state.presets[view], group, registry);
          menu.hidden = true;
          renderPresetControls(view);
          updateUrl();
          runViewQuery(view);
        });
        menu.append(button);
      });
    registry.filter((preset) => !preset.group && !state.presets[view].includes(preset.id)).forEach((preset) => {
      const button = document.createElement('button');
      button.type = 'button';
      button.role = 'menuitem';
      button.textContent = preset.label;
      button.title = preset.expression;
      button.addEventListener('click', () => {
        state.presetsSpecified[view] = true;
        state.presets[view] = addPreset(state.presets[view], preset);
        menu.hidden = true;
        renderPresetControls(view);
        updateUrl();
        runViewQuery(view);
      });
      menu.append(button);
    });
    const addCel = document.createElement('button');
    addCel.type = 'button';
    addCel.role = 'menuitem';
    addCel.textContent = 'Custom CEL';
    addCel.title = 'Add a CEL condition';
    addCel.addEventListener('click', () => {
      state.filters[view].push('');
      menu.hidden = true;
      renderCelClauses(view, { focusLast: true });
    });
    menu.append(addCel);
    chips.replaceChildren();
    const selectedPresets = state.presets[view]
      .map((id) => registry.find((item) => item.id === id))
      .filter(Boolean);
    const groups = new Map();
    selectedPresets.forEach((preset) => {
      const key = preset.group || `preset:${preset.id}`;
      if (!groups.has(key)) groups.set(key, []);
      groups.get(key).push(preset);
    });
    groups.forEach((presets, key) => {
      const chip = document.createElement('div');
      chip.className = 'preset-chip';
      const grouped = presets[0].group;
      const label = grouped ? `${groupLabel(grouped)}: ${presets.map((preset) => preset.label).join(', ')}` : presets[0].label;
      if (grouped) {
        chip.dataset.group = grouped;
        const configure = document.createElement('button');
        configure.type = 'button';
        configure.className = 'preset-chip-label';
        configure.textContent = label;
        configure.setAttribute('aria-expanded', String(openGroup === grouped));
        configure.addEventListener('click', () => {
          const values = chip.querySelector('.preset-values');
          values.hidden = !values.hidden;
          configure.setAttribute('aria-expanded', String(!values.hidden));
        });
        const values = document.createElement('div');
        values.className = 'preset-values';
        values.setAttribute('role', 'menu');
        values.hidden = openGroup !== grouped;
        registry.filter((preset) => preset.group === grouped).forEach((preset) => {
          const option = document.createElement('button');
          const selected = state.presets[view].includes(preset.id);
          const onlySelected = selected && presets.length === 1;
          option.type = 'button';
          option.role = 'menuitemcheckbox';
          option.setAttribute('aria-checked', String(selected));
          option.textContent = `${selected ? '✓ ' : ''}${preset.label}`;
          option.disabled = onlySelected;
          option.addEventListener('click', () => {
            state.presetsSpecified[view] = true;
            state.presets[view] = togglePresetValue(state.presets[view], preset, registry);
            renderPresetControls(view, { openGroup: grouped });
            updateUrl();
            runViewQuery(view);
          });
          values.append(option);
        });
        chip.append(configure, values);
      } else {
        const text = document.createElement('span');
        text.textContent = label;
        chip.append(text);
      }
      const remove = document.createElement('button');
      remove.type = 'button';
      remove.className = 'remove-filter';
      remove.textContent = '×';
      remove.title = `Remove ${label}`;
      remove.setAttribute('aria-label', `Remove ${label}`);
      remove.addEventListener('click', () => {
        state.presetsSpecified[view] = true;
        const ids = new Set(presets.map((preset) => preset.id));
        state.presets[view] = state.presets[view].filter((id) => !ids.has(id));
        renderPresetControls(view);
        updateUrl();
        runViewQuery(view);
      });
      chip.append(remove);
      chips.append(chip);
    });
  }

  function syncQueryControls(view) {
    search.value = state.query.graph;
    taskSearch.value = state.query.tasks;
    renderCelClauses(view);
    if (view === 'graph') graphSortSelect.value = state.sort[view][0] || 'source';
    if (view === 'tasks') renderTaskSortKeys();
    renderPresetControls(view);
  }

  function changeTaskSort(keys) {
    state.sort.tasks = normalizeSortKeys(keys);
    state.sortsSpecified.tasks = true;
    renderTaskSortKeys();
    updateUrl();
    loadTasks();
  }

  function renderTaskSortKeys() {
    const container = document.querySelector('.task-sort-keys');
    if (!container) return;
    container.replaceChildren();
    const labels = { priority: 'Priority ↓', due: 'Due ↑', relevance: 'Relevance ↓' };
    state.sort.tasks.forEach((key, index) => {
      if (key === 'source') return;
      const row = document.createElement('div');
      row.className = 'task-sort-key';
      row.draggable = true;
      row.dataset.key = key;
      const grip = document.createElement('button');
      grip.type = 'button'; grip.className = 'sort-grip'; grip.textContent = '↕';
      grip.title = `Drag ${labels[key]}`; grip.setAttribute('aria-label', grip.title);
      const label = document.createElement('span'); label.textContent = labels[key];
      const up = document.createElement('button'); up.type = 'button'; up.textContent = '↑'; up.title = 'Move up'; up.disabled = index === 0;
      const down = document.createElement('button'); down.type = 'button'; down.textContent = '↓'; down.title = 'Move down'; down.disabled = index === state.sort.tasks.length - 1;
      const remove = document.createElement('button'); remove.type = 'button'; remove.textContent = '×'; remove.title = `Remove ${labels[key]}`;
      up.addEventListener('click', () => { const keys = [...state.sort.tasks]; [keys[index - 1], keys[index]] = [keys[index], keys[index - 1]]; changeTaskSort(keys); });
      down.addEventListener('click', () => { const keys = [...state.sort.tasks]; [keys[index], keys[index + 1]] = [keys[index + 1], keys[index]]; changeTaskSort(keys); });
      remove.addEventListener('click', () => changeTaskSort(state.sort.tasks.filter((item) => item !== key)));
      row.addEventListener('keydown', (event) => {
        if (event.altKey && event.key === 'ArrowUp' && index > 0) { event.preventDefault(); up.click(); }
        if (event.altKey && event.key === 'ArrowDown' && index + 1 < state.sort.tasks.length) { event.preventDefault(); down.click(); }
      });
      row.addEventListener('dragstart', (event) => { row.classList.add('dragging'); event.dataTransfer.setData('text/plain', key); });
      row.addEventListener('dragend', () => row.classList.remove('dragging'));
      row.addEventListener('dragover', (event) => event.preventDefault());
      row.addEventListener('drop', (event) => {
        event.preventDefault();
        const moved = event.dataTransfer.getData('text/plain');
        if (!moved || moved === key) return;
        changeTaskSort(moveSortKey(state.sort.tasks, moved, key));
      });
      row.append(grip, label, up, down, remove);
      container.append(row);
    });
    const add = document.querySelector('.task-sort-add');
    Array.from(add.options).forEach((option) => { option.disabled = state.sort.tasks.includes(option.value); });
  }

  function renderCelClauses(view, { focusLast = false } = {}) {
    const container = celClauses[view];
    container.replaceChildren();
    state.filters[view].forEach((value, index) => {
      const clause = document.createElement('label');
      clause.className = 'query-clause cel-clause';
      const kind = document.createElement('span');
      kind.textContent = 'CEL';
      const input = document.createElement('input');
      input.type = 'text';
      input.autocomplete = 'off';
      input.placeholder = 'Boolean expression';
      input.value = value;
      input.setAttribute('aria-label', `CEL condition ${index + 1}`);
      input.addEventListener('input', () => {
        state.filters[view][index] = input.value;
        updateUrl();
        clearTimeout(state.searchTimer);
        state.searchTimer = setTimeout(() => runViewQuery(view), 250);
      });
      const remove = document.createElement('button');
      remove.type = 'button';
      remove.className = 'remove-clause';
      remove.textContent = '×';
      remove.title = 'Remove CEL condition';
      remove.setAttribute('aria-label', `Remove CEL condition ${index + 1}`);
      remove.addEventListener('click', () => {
        state.filters[view].splice(index, 1);
        renderCelClauses(view);
        updateUrl();
        runViewQuery(view);
      });
      clause.append(kind, input, remove);
      container.append(clause);
    });
    if (focusLast) container.querySelector('.cel-clause:last-child input')?.focus();
  }

  function runViewQuery(view, { taskHandoff = null, eventRevision = null, keepDetail = null } = {}) {
    if (view === 'graph') return loadGraph();
    if (view === 'tasks') return loadTasks(taskHandoff, { keepDetail });
    return loadEvents(null, null, { eventRevision, keepDetail });
  }

  function selectedKinds() {
    return Array.from(edgeOptions.querySelectorAll('input[value]:checked')).map((input) => input.value);
  }

  function queryRequest(view) {
    const request = {
      view,
      query: state.query[view],
      presets: state.presets[view],
      filters: state.filters[view],
      sort: state.sort[view],
      traversal: view === 'graph' ? {
        current: state.local ? state.current : null,
        depth: state.local ? Number(depth.value) : null,
        direction: direction.value,
        kinds: selectedKinds(),
        limit: null,
      } : {},
    };
    if (view === 'graph' && state.graphBasisKey === graphBasisKey(request)) {
      request.graphRevision = state.graph?.revision;
    }
    return request;
  }

  function graphBasisKey(request) {
    return JSON.stringify({
      presets: request.presets,
      filters: request.filters,
      traversal: request.traversal,
    });
  }

  async function executeQuery(request) {
    const response = await fetch(config.queryUrl, {
      method: 'POST',
      cache: 'no-store',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(request),
    });
    if (!response.ok) {
      let failure;
      try { failure = await response.json(); } catch (_) { failure = { source: 'request', message: await response.text() }; }
      const error = new Error(failure.message || `HTTP ${response.status}`);
      error.source = failure.source || 'request';
      throw error;
    }
    return response.json();
  }


  async function loadGraph() {
    const loadRevision = ++state.graphLoadRevision;
    const graphScope = currentGraphScope();
    const request = queryRequest('graph');
    const basisKey = graphBasisKey(request);
    try {
      const result = await executeQuery(request);
      if (loadRevision !== state.graphLoadRevision) return;
      observeRevision(state.workspaceRevision, result.revision);
      state.visibleNodes = new Set(result.visibleNodes);
      state.graphResultComplete = result.complete;
      setQueryError('graph', null);
      if (result.graph) {
        state.graph = result.graph;
        state.graphBasisKey = basisKey;
        renderGraph(graphScope);
      } else {
        updateGraphPresentation();
      }
    } catch (error) {
      if (loadRevision !== state.graphLoadRevision) return;
      setQueryError('graph', error);
      if (!state.graph) summary.textContent = 'Graph unavailable';
    }
  }

  function renderGraph(graphScope) {
    const scopeChanged = graphScope !== state.graphScope;
    const savedViewState = scopeChanged ? state.graphViewStates.get(graphScope) : null;
    const { nodes, edges, topologyChanged } = reconcileGraph(state.graph.nodes, state.graph.edges);
    if (savedViewState) {
      nodes.forEach((node) => {
        const position = savedViewState.nodes.get(node.id);
        if (position) Object.assign(node, position, { vx: 0, vy: 0 });
      });
    }
    const byId = new Map(nodes.map((node) => [node.id, node]));
    edges.forEach((edge) => {
      byId.get(endpointId(edge.source)).degree += 1;
      byId.get(endpointId(edge.target)).degree += 1;
    });
    nodes.sort((left, right) => right.degree - left.degree || left.title.localeCompare(right.title));
    state.renderedNodes = nodes;
    state.renderedEdges = edges;
    state.graphScope = graphScope;
    ensureGraphView();
    if (!state.graphConfigured || topologyChanged || scopeChanged) {
      configureGraphView(nodes, edges, !state.graphConfigured, scopeChanged, savedViewState?.camera);
    } else {
      refreshStyles();
    }
    updateGraphPresentation();
  }

  function isNodeVisible(node) {
    return state.visibleNodes.has(node.id);
  }

  function isLinkVisible(link) {
    return state.visibleNodes.has(endpointId(link.source)) && state.visibleNodes.has(endpointId(link.target));
  }

  function updateGraphPresentation() {
    if (state.hovered && !state.visibleNodes.has(state.hovered)) state.hovered = null;
    const nodes = state.renderedNodes.filter(isNodeVisible);
    const edges = state.renderedEdges.filter(isLinkVisible);
    empty.hidden = nodes.length > 0;
    summary.textContent = `${nodes.length} notes, ${edges.length} connections${state.graphResultComplete ? '' : ' (truncated)'}`;
    refreshStyles();
    renderOverview(nodes.slice(0, 5), nodes.length, edges.length);
  }

  function fitVisibleGraph() {
    state.graphView?.zoomToFit(0, 48, isNodeVisible);
  }

  function edgeTopologyKey(edge) {
    return [endpointId(edge.source), endpointId(edge.target), edge.kind, edge.targetFragment || ''].join('\u0000');
  }

  function reconcileGraph(nextNodes, nextEdges) {
    const previousNodes = new Map(state.renderedNodes.map((node) => [node.id, node]));
    let topologyChanged = nextNodes.length !== state.renderedNodes.length;
    const nodes = nextNodes.map((next) => {
      const current = previousNodes.get(next.id);
      if (!current) {
        topologyChanged = true;
        return { ...next, degree: 0 };
      }
      previousNodes.delete(next.id);
      Object.assign(current, next, { degree: 0 });
      return current;
    });
    if (previousNodes.size > 0) topologyChanged = true;

    const previousEdges = new Map();
    state.renderedEdges.forEach((edge) => {
      const key = edgeTopologyKey(edge);
      if (!previousEdges.has(key)) previousEdges.set(key, []);
      previousEdges.get(key).push(edge);
    });
    const edges = nextEdges.map((next) => {
      const matches = previousEdges.get(edgeTopologyKey(next));
      const current = matches?.shift();
      if (!current) {
        topologyChanged = true;
        return { ...next };
      }
      const source = current.source;
      const target = current.target;
      Object.assign(current, next, { source, target });
      return current;
    });
    if (Array.from(previousEdges.values()).some((matches) => matches.length > 0)) topologyChanged = true;
    const directions = new Set(edges.map((edge) => `${endpointId(edge.source)}\u0000${endpointId(edge.target)}`));
    edges.forEach((edge) => {
      const reverse = `${endpointId(edge.target)}\u0000${endpointId(edge.source)}`;
      edge.curvature = directions.has(reverse) ? 0.12 : 0;
    });
    return { nodes, edges, topologyChanged };
  }

  function ensureGraphView() {
    if (state.graphView) return;
    state.graphView = ForceGraph()(graphElement)
      .backgroundColor(graphPalette['canvas'])
      .nodeId('id')
      .linkSource('source')
      .linkTarget('target')
      .minZoom(0.1)
      .maxZoom(8)
      .onNodeClick((node) => { if (isNodeVisible(node)) selectNode(node, { history: state.narrow ? 'push' : 'replace' }); })
      .onNodeHover(handleNodeHover)
      .onBackgroundClick(() => handleNodeHover(null));
    window.plumbGraph = state.graphView;
    new ResizeObserver(() => {
      state.graphView.width(graphElement.clientWidth).height(graphElement.clientHeight);
    }).observe(graphElement);
  }

  function configureGraphView(nodes, edges, initial, fitScope, savedCamera) {
    const warmup = initial ? (nodes.length > 500 ? 100 : 260) : 0;
    const fitRevision = ++state.graphFitRevision;
    let shouldFitScope = fitScope;
    let cameraToPreserve = !fitScope ? {
      ...state.graphView.centerAt(),
      zoom: state.graphView.zoom(),
    } : null;
    const preserveCamera = () => {
      if (!cameraToPreserve) return;
      // ForceGraph may autoscale asynchronously when installing new graph data.
      const camera = cameraToPreserve;
      cameraToPreserve = null;
      state.graphView.centerAt(camera.x, camera.y, 0);
      state.graphView.zoom(camera.zoom, 0);
    };
    state.graphView
      .width(graphElement.clientWidth)
      .height(graphElement.clientHeight)
      .warmupTicks(warmup)
      .cooldownTicks(1)
      .d3VelocityDecay(0.48)
      .nodeVal((node) => 2 + Math.sqrt(node.degree) * 2.2)
      .nodeColor(nodeColor)
      .nodeLabel(() => '')
      .nodeCanvasObjectMode(() => 'after')
      .nodeCanvasObject(drawNodeLabel)
      .onRenderFramePre(() => { state.labelBounds = []; })
      .linkColor(linkColor)
      .linkWidth(linkWidth)
      .linkCurvature('curvature')
      .linkDirectionalArrowLength((link) => link.kind === 'task-depends' ? 4 : 3)
      .linkDirectionalArrowRelPos(0.68)
      .linkDirectionalArrowColor(linkColor)
      .onEngineTick(preserveCamera)
      .onEngineStop(() => {
        preserveCamera();
        if (!shouldFitScope || fitRevision !== state.graphFitRevision) return;
        shouldFitScope = false;
        if (savedCamera) {
          state.graphView.centerAt(savedCamera.x, savedCamera.y, 0);
          state.graphView.zoom(savedCamera.zoom, 0);
        } else {
          fitVisibleGraph();
        }
      })
      .graphData({ nodes, links: edges });
    state.graphConfigured = true;
    state.graphView.d3Force('charge').strength(nodes.length > 250 ? -45 : -85);
    state.graphView.d3Force('link').distance(nodes.length > 250 ? 32 : 48);
  }

  function endpointId(endpoint) {
    return typeof endpoint === 'object' ? endpoint.id : endpoint;
  }

  function currentGraphScope() {
    return state.local ? `local\u0000${state.current}` : 'workspace';
  }

  function saveGraphViewState() {
    if (!state.graphView || !state.graphScope) return;
    const center = state.graphView.centerAt();
    const nodes = new Map(state.renderedNodes.map((node) => [node.id, {
      x: node.x,
      y: node.y,
      fx: node.fx,
      fy: node.fy,
    }]));
    state.graphViewStates.set(state.graphScope, {
      camera: { ...center, zoom: state.graphView.zoom() },
      nodes,
    });
  }

  function isHighlightedLink(link) {
    return state.hovered && (endpointId(link.source) === state.hovered || endpointId(link.target) === state.hovered);
  }

  function nodeColor(node) {
    if (node.id === state.current) return graphPalette['red'];
    if (node.id === state.hovered) return graphPalette['red'];
    if (node.unresolved) return graphPalette['unresolved'];
    return graphPalette['teal'];
  }

  function linkColor(link) {
    if (isHighlightedLink(link)) return link.kind === 'task-depends' ? graphPalette['red'] : graphPalette['teal'];
    if (link.kind === 'task-depends') return graphPalette['edge-depends'];
    if (link.kind === 'task-prev') return graphPalette['edge-prev'];
    return graphPalette['edge'];
  }

  function linkWidth(link) {
    return isHighlightedLink(link) ? 2.2 : 1;
  }

  function drawNodeLabel(node, context, globalScale) {
    if (!isNodeVisible(node)) return;
    if (!(allLabels.checked || state.query.graph || node.id === state.current || node.id === state.hovered)) return;
    const fontSize = 13 / globalScale;
    const padding = 4 / globalScale;
    context.font = `600 ${fontSize}px Inter, system-ui, sans-serif`;
    const width = context.measureText(node.title).width;
    const x = node.x - width / 2 - padding;
    const y = node.y + 7 / globalScale;
    const bounds = {
      left: x - padding,
      right: x + width + padding * 3,
      top: y - padding,
      bottom: y + fontSize + padding * 3,
    };
    const required = node.id === state.current || node.id === state.hovered || state.query.graph;
    if (!required && state.labelBounds.some((other) =>
      bounds.left < other.right && bounds.right > other.left &&
      bounds.top < other.bottom && bounds.bottom > other.top
    )) return;
    state.labelBounds.push(bounds);
    context.fillStyle = graphPalette['label-bg'];
    context.fillRect(x, y, width + padding * 2, fontSize + padding * 2);
    context.fillStyle = graphPalette['ink'];
    context.textAlign = 'center';
    context.textBaseline = 'top';
    context.fillText(node.title, node.x, y + padding);
  }

  function refreshStyles() {
    if (!state.graphView) return;
    state.graphView
      .nodeVisibility(isNodeVisible)
      .linkVisibility(isLinkVisible)
      .nodeColor(nodeColor)
      .nodeCanvasObject(drawNodeLabel)
      .linkColor(linkColor)
      .linkWidth(linkWidth)
      .linkDirectionalArrowColor(linkColor);
  }

  function handleNodeHover(node) {
    state.hovered = node && isNodeVisible(node) ? node.id : null;
    refreshStyles();
  }

  function renderOverview(hubs, nodeCount, edgeCount) {
    if (state.current) {
      syncDetail();
      return;
    }
    panel.innerHTML = '<div class="note-empty"><h1>Workspace graph</h1><p></p><h2>Most connected</h2><ol class="hub-list"></ol></div>';
    panel.querySelector('p').textContent = `${nodeCount} notes and ${edgeCount} connections`;
    const list = panel.querySelector('.hub-list');
    hubs.forEach((node) => {
      const item = document.createElement('li');
      const button = document.createElement('button');
      const count = document.createElement('span');
      button.type = 'button';
      button.textContent = node.title;
      count.textContent = `${node.degree} connections`;
      button.addEventListener('click', () => {
        state.graphView.centerAt(node.x, node.y, 0);
        state.graphView.zoom(Math.max(1.4, state.graphView.zoom()), 0);
        selectNode(node, { history: state.narrow ? 'push' : 'replace' });
      });
      item.append(button, count);
      list.append(item);
    });
  }

  function scrollPreviewToFragment(fragment) {
    if (!fragment) return;
    let id;
    try {
      id = decodeURIComponent(fragment.replace(/^#/, ''));
    } catch (_) {
      id = fragment.replace(/^#/, '');
    }
    const target = panel.querySelector('.note-content')?.querySelector(`#${CSS.escape(id)}`);
    if (target) requestAnimationFrame(() => target.scrollIntoView({ block: 'start' }));
  }

  async function selectNode(node, { fragment = '', history = 'replace' } = {}) {
    state.current = node.id;
    state.selectedGraph = node.id;
    updateUrl(history);
    syncDetail();
    refreshStyles();
    if (node.unresolved) {
      panel.innerHTML = '<div class="note-empty"><h1></h1><p>Unresolved target</p></div>';
      panel.querySelector('h1').textContent = node.title;
      return;
    }
    renderNodeDetail(panel, { documentId: node.id, title: node.title }, { fragment });
  }

  function shortAncestorLabel(title) {
    const characters = Array.from(title);
    return characters.length > 48 ? `${characters.slice(0, 47).join('')}…` : title;
  }

  // All edit ranges are in the old revision. Accumulate deltas without
  // comparing a moved offset against another old range.
  function itemEditOffset(offset, changes, retainedHeadStart) {
    if (offset == null) return offset;
    let delta = 0;
    for (const { start, end, byteDelta } of changes) {
      if (offset < start) break;
      if (offset >= end) delta += byteDelta; // includes insertion at offset
      else if (offset !== start || offset !== retainedHeadStart) return undefined;
    }
    return offset + delta;
  }

  function refreshAfterItemEdit(result, detail, view, keepDetail, remap) {
    const sameRevision = (node) => node?.documentId === detail.id && node.revision === detail.revision;
    let taskHandoff = null;
    let eventRevision = null;
    if (view === 'tasks') {
      const task = taskByKey(state.tasks, state.selectedTask);
      if (sameRevision(task) && task.locator.kind === 'offset') {
        const offset = remap(task.locator.offset);
        if (offset !== undefined) taskHandoff = {
          from: task.key, fromRevision: task.revision,
          to: `${task.documentId}:${offset}`, revision: result.revision,
        };
      }
      if (sameRevision(state.taskContext)) {
        const start = remap(state.taskContext.start);
        state.taskContext = start === undefined ? null : {
          ...state.taskContext, start, revision: result.revision,
        };
      }
    } else if (view === 'agenda') {
      const event = state.events?.events.find((entry) => entry.key === state.selectedEvent);
      if (sameRevision(event)) {
        eventRevision = result.revision;
        const offset = remap(event.locator.start);
        if (offset !== event.locator.start) {
          state.selectedEvent = offset === undefined ? null : `${event.documentId}:${offset}`;
          updateUrl();
        }
      }
    }
    return runViewQuery(view, { taskHandoff, eventRevision, keepDetail });
  }

  function openItemEditor(button, detail, start, properties, onSave) {
    if (document.querySelector('.item-head-editor')) return;
    const endpoint = `${config.itemHeadApiBase}${encodeURIComponent(detail.id)}`;
    const locator = { revision: detail.revision, start, ...(properties ? { properties: true } : {}) };
    const dialog = document.createElement('dialog');
    dialog.className = 'item-head-editor';
    dialog.setAttribute('aria-labelledby', 'item-head-editor-title');
    dialog.innerHTML = `
      <form>
        <h2 id="item-head-editor-title">${properties ? 'Edit properties' : 'Edit item source'}</h2>
        <label for="item-head-source">${properties ? 'Plumb property source' : 'Plumb source'}</label>
        <p id="item-head-description">${properties
          ? 'Edit the direct property blocks (=) and their values. Leave empty to remove the properties. The item text, ID (@), facets (+), and other children stay unchanged.'
          : 'Only this item’s head is editable. Its children and properties are kept.'}</p>
        <textarea id="item-head-source" aria-describedby="item-head-description" spellcheck="false" autocapitalize="off" autocomplete="off" disabled></textarea>
        <p class="item-head-message" role="status" aria-live="polite">Loading source…</p>
        <div class="item-head-actions"><button type="button" class="cancel-item-head">Cancel</button><button type="submit" disabled>Save</button></div>
      </form>`;
    const form = dialog.querySelector('form');
    const input = dialog.querySelector('textarea');
    const error = dialog.querySelector('.item-head-message');
    const cancel = dialog.querySelector('.cancel-item-head');
    const save = dialog.querySelector('[type="submit"]');
    let saving = false;
    let installed = false;
    dialog.addEventListener('cancel', (event) => { if (saving) event.preventDefault(); });
    dialog.addEventListener('close', () => {
      dialog.remove();
      if (button.isConnected) button.focus();
    }, { once: true });
    cancel.addEventListener('click', () => dialog.close());
    document.body.append(dialog);
    dialog.showModal();
    const query = new URLSearchParams(locator);
    fetch(`${endpoint}?${query}`, { cache: 'no-store' })
      .then(async (response) => {
        if (!response.ok) throw new Error(await response.text());
        const { source } = await response.json();
        if (!dialog.open) return;
        input.value = source;
        input.disabled = false;
        installed = true;
        save.disabled = false;
        error.textContent = '';
        input.focus();
      })
      .catch((failure) => { error.textContent = failure.message || 'Cannot load the item.'; });
    form.addEventListener('submit', async (event) => {
      event.preventDefault();
      if (!installed || saving) return;
      saving = true;
      input.readOnly = true;
      save.disabled = true;
      cancel.disabled = true;
      error.textContent = 'Saving…';
      beginMutation(state.workspaceRevision);
      try {
        const response = await fetch(endpoint, {
          method: 'PUT',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ ...locator, source: input.value }),
        });
        if (!response.ok || response.status === 202) {
          if ([202, 404, 409].includes(response.status)) installed = false;
          throw new Error(await response.text());
        }
        const result = await response.json();
        dialog.close();
        if (result.changes.length) await onSave(result, response, properties ? undefined : start);
      } catch (failure) {
        error.textContent = failure.message || 'Cannot save the item.';
        input.focus();
      } finally {
        saving = false;
        input.readOnly = false;
        save.disabled = !installed;
        cancel.disabled = false;
        endMutation(state.workspaceRevision);
        void flushWorkspaceRevision();
      }
    });
  }

  function installItemEditControls(content, actions, detail, onSave) {
    const controls = (start) => {
      const group = document.createElement('span');
      group.className = 'item-edit-controls';
      for (const properties of [false, true]) {
        const button = document.createElement('button');
        button.type = 'button';
        button.className = properties ? 'edit-item-properties' : 'edit-item-head';
        button.textContent = properties ? 'Edit properties' : 'Edit item';
        button.addEventListener('click', () => openItemEditor(button, detail, start, properties, onSave));
        group.append(button);
      }
      return group;
    };
    if (Number.isSafeInteger(detail.editableItemStart)) actions.append(controls(detail.editableItemStart));
    for (const locator of content.querySelectorAll('span.plumb-item-edit-locator[data-plumb-edit-start]')) {
      const offset = locator.dataset.plumbEditStart;
      const start = Number(offset);
      if (/^[0-9]+$/.test(offset) && Number.isSafeInteger(start)) locator.replaceWith(controls(start));
    }
  }

  // A DOM generation is the request's owner. Replacing the detail or opening a
  // form detaches it, so a late response cannot overwrite the new selection.
  function renderNodeDetail(host, node, { task = null, event = null, fragment = '' } = {}) {
    host.innerHTML = `
      <article class="document node-detail">
        <header class="document-header"><nav class="document-path node-breadcrumbs" aria-label="Node hierarchy"></nav><h1></h1></header>
        <div class="node-facets"></div>
        <div class="note-actions"><a class="command full-note">Open full note</a><button class="local-note" type="button">Show local graph</button></div>
        <div class="note-content" aria-busy="true"><p>Loading content...</p></div>
      </article>`;
    const article = host.querySelector('article');
    const title = host.querySelector('h1');
    const path = host.querySelector('.document-path');
    const content = host.querySelector('.note-content');
    const facets = host.querySelector('.node-facets');
    title.textContent = node.title || '(untitled)';
    const renderBreadcrumbs = (breadcrumbs, documentId, revision, sourcePath) => {
      path.replaceChildren();
      path.title = sourcePath || '';
      for (const [index, crumb] of breadcrumbs.entries()) {
        if (index) {
          const separator = document.createElement('span');
          separator.textContent = '/';
          separator.setAttribute('aria-hidden', 'true');
          path.append(separator);
        }
        const button = document.createElement('button');
        button.type = 'button';
        button.textContent = shortAncestorLabel(crumb.title || '(untitled)');
        button.title = crumb.title || '(untitled)';
        button.addEventListener('click', () => renderNodeDetail(host, {
          documentId, revision, start: crumb.start,
          title: crumb.title, path: sourcePath,
        }));
        path.append(button);
      }
    };
    if (task) {
      renderBreadcrumbs([
        { title: task.ancestry?.[0] || task.path, start: null },
        ...(task.context || []),
      ], task.documentId, task.revision, task.path);
    } else {
      path.textContent = node.id ? `${node.path}#${node.id}` : (node.path || '');
    }
    host.querySelector('.full-note').href = `${config.notePageBase}${encodeURIComponent(node.documentId)}${config.notePageSuffix}${node.id ? `#${encodeURIComponent(node.id)}` : fragment}`;
    host.querySelector('.local-note').addEventListener('click', () => {
      showView('graph', { historyMode: 'push', load: false });
      state.current = node.documentId;
      setLocal(true).then(() => selectDocument(node.documentId, ''));
    });
    const decorate = (task, event) => {
      facets.replaceChildren();
      article.dataset.facet = task ? 'task' : event ? 'event' : '';
      article.classList.toggle('task-detail', Boolean(task));
      article.classList.toggle('event-detail', Boolean(event));
      if (task) renderTaskFacet(task, facets);
      else if (event) renderEventFacet(event, facets);
      facets.hidden = !task && !event;
    };
    decorate(task, event);
    const query = new URLSearchParams();
    if (config.itemHeadApiBase) query.set('itemEditTargets', 'true');
    if (node.revision !== undefined) query.set('revision', node.revision);
    if (task?.locator.kind === 'id') query.set('taskId', task.locator.id);
    else if (task?.locator.kind === 'offset') query.set('start', task.locator.offset);
    else if (event) query.set('start', event.locator.start);
    else if (node.start != null) query.set('start', node.start);
    fetch(`${config.nodeApiBase}${encodeURIComponent(node.documentId)}?${query}`, { cache: 'no-store' })
      .then(async (response) => {
        if (!response.ok) throw new Error(await response.text());
        return response.json();
      })
      .then((detail) => {
        if (!host.contains(content)) return;
        const template = document.createElement('template');
        template.innerHTML = detail.html;
        const richTitle = template.content.querySelector('.node-title');
        title.textContent = detail.title || '(untitled)';
        if (richTitle && (richTitle.textContent.trim() || richTitle.querySelector('*'))) title.innerHTML = richTitle.innerHTML.trim();
        richTitle?.remove();
        const body = template.content.querySelector('.node-body');
        if (body) body.replaceWith(...body.childNodes);
        content.replaceChildren(template.content);
        content.removeAttribute('aria-busy');
        renderBreadcrumbs(detail.breadcrumbs || [], detail.id, detail.revision, detail.path);
        if (!task && !event) decorate(detail.task, detail.event);
        renderChildTaskNavigation(facets, detail.children || []);
        if (config.itemHeadApiBase) {
          const view = state.view;
          installItemEditControls(content, article.querySelector('.note-actions'), detail, async (result, response, retainedHeadStart) => {
            const isCurrent = () => state.view === view && host.contains(article);
            queueRevision(state.workspaceRevision, response.headers.get('x-plumb-revision'));
            if (!isCurrent()) return;
            const remap = (offset) => itemEditOffset(offset, result.changes, retainedHeadStart);
            const start = remap(detail.start);
            // A selected Task/Event has its own detail renderer. A breadcrumb
            // or document opened inside the view keeps its shared node detail.
            await refreshAfterItemEdit(result, detail, view, !task && !event && start !== undefined ? isCurrent : null, remap);
            if (isCurrent() && start !== undefined) renderNodeDetail(host, {
              documentId: detail.id, revision: result.revision, start, title: detail.title,
            }, { fragment });
          });
        }
        if (host === panel) scrollPreviewToFragment(fragment);
      })
      .catch((error) => {
        if (!host.contains(content)) return;
        content.removeAttribute('aria-busy');
        content.replaceChildren();
        const message = document.createElement('p');
        message.className = 'node-content-error';
        message.setAttribute('role', 'alert');
        message.textContent = `Cannot render content: ${error.message || error}`;
        content.append(message);
      });
  }

  async function runTaskAction(task, action) {
    state.taskContext = null;
    if (state.view !== 'tasks' || state.selectedTask !== task.key || !taskByKey(state.tasks, task.key)) {
      state.tasks = { ...state.tasks, tasks: (state.tasks?.tasks || []).filter((candidate) => candidate.key !== task.key), selectedTask: task };
      state.selectedTask = task.key;
      state.taskDetailHidden = false;
      showView('tasks', { historyMode: 'push', load: false });
      await loadTasks();
      const current = taskByKey(state.tasks, task.key);
      if (!current || state.selectedTask !== task.key) {
        notify('Task unavailable. Refresh the view.', true);
        return;
      }
      task = current;
    }
    return action(taskByKey(state.tasks, task.key) || task);
  }

  async function selectDocument(documentId, fragment, history = 'replace') {
    let node = state.renderedNodes.find((candidate) => candidate.id === documentId && isNodeVisible(candidate));
    if (!node && state.query.graph) {
      state.query.graph = '';
      search.value = '';
      await loadGraph();
      node = state.renderedNodes.find((candidate) => candidate.id === documentId);
    }
    if (!node) {
      state.current = documentId;
      await setLocal(true);
      node = state.renderedNodes.find((candidate) => candidate.id === documentId);
    }
    if (!node) return;
    state.graphView.centerAt(node.x, node.y, 300);
    selectNode(node, { fragment, history });
  }

  function setLocal(local) {
    saveGraphViewState();
    state.local = local && Boolean(state.current);
    globalMode.classList.toggle('active', !state.local);
    localMode.classList.toggle('active', state.local);
    localMode.disabled = !state.current;
    updateUrl();
    return loadGraph();
  }

  async function refreshWorkspace() {
    const current = state.current;
    await runViewQuery(state.view);
    if (state.view !== 'graph') return;
    if (!current || state.current !== current) return;
    const node = state.graph?.nodes.find((candidate) => candidate.id === current);
    if (node) {
      selectNode(node);
      return;
    }
    panel.innerHTML = '<div class="note-empty"><h1>Note unavailable</h1><p>This note is no longer in the workspace.</p></div>';
  }

  async function flushWorkspaceRevision() {
    const revision = takeQueuedRevision(state.workspaceRevision);
    if (revision === null) return;
    try {
      await refreshWorkspace();
    } finally {
      finishRefresh(state.workspaceRevision);
      if (state.workspaceRevision.queued > state.workspaceRevision.installed) {
        void flushWorkspaceRevision();
      }
    }
  }

  function workspaceChanged(event) {
    queueRevision(state.workspaceRevision, event.data);
    void flushWorkspaceRevision();
  }

  function observeMutationResponse(response) {
    observeRevision(state.workspaceRevision, response.headers.get('x-plumb-revision'));
  }

  function showView(view, { historyMode = null, load = true } = {}) {
    state.view = view;
    document.body.dataset.view = view;
    const graphActive = view === 'graph';
    const tasksActive = view === 'tasks';
    const agendaActive = view === 'agenda';
    graphWorkspace.hidden = !graphActive;
    taskWorkspace.hidden = !tasksActive;
    agendaWorkspace.hidden = !agendaActive;
    document.querySelectorAll('.graph-control, .graph-filters').forEach((element) => { element.hidden = !graphActive; });
    document.querySelectorAll('.task-control, .task-filters').forEach((element) => { element.hidden = !tasksActive; });
    if (state.narrow) {
      summary.hidden = !graphActive;
      agendaNowButton.hidden = !agendaActive;
      for (const element of graphOnlyShell) element.hidden = !graphActive;
      for (const element of taskOnlyShell) element.hidden = !tasksActive;
      shellMore.hidden = !shellMenuHasItems();
    }
    graphViewButton.classList.toggle('active', graphActive);
    tasksViewButton.classList.toggle('active', tasksActive);
    agendaViewButton.classList.toggle('active', agendaActive);
    graphViewButton.setAttribute('aria-selected', String(graphActive));
    tasksViewButton.setAttribute('aria-selected', String(tasksActive));
    agendaViewButton.setAttribute('aria-selected', String(agendaActive));
    closeShellMenu();
    closeSheet();
    document.querySelectorAll('.filters').forEach((element) => element.classList.remove('searching'));
    if (graphActive) {
      state.graphView?.width(graphElement.clientWidth).height(graphElement.clientHeight);
    }
    if (!agendaActive) syncQueryControls(view);
    if (historyMode) updateUrl(historyMode);
    if (load) {
      if (graphActive) loadGraph();
      else if (tasksActive) runViewQuery('tasks');
      else loadEvents();
    }
    syncDetail();
  }

  async function loadTasks(handoff = null, { keepDetail = null } = {}) {
    const generation = ++state.taskLoadRevision;
    // No limit or cursor: the indexed query returns the full filtered tree.
    const request = queryRequest('tasks');
    const requestedSelection = state.selectedTask;
    Object.assign(request, taskSelectionRequest(requestedSelection,
      taskByKey(state.tasks, requestedSelection), handoff));
    const scope = taskQueryScope(request);
    const snapshot = scope === state.taskScope ? state.tasks : null;
    try {
      const result = await executeQuery(request);
      if (generation !== state.taskLoadRevision) return;
      if (state.selectedTask !== requestedSelection) return loadTasks(handoff);
      // A successor removed before the refresh must not invalidate the original
      // selection merely because this request projected the successor instead.
      if (handoff && requestedSelection === handoff.from
        && !result.tasks.selectedTask && !result.tasks.tasks.some((task) => task.key === handoff.to)) {
        return loadTasks();
      }
      // Capture at installation, so selection/folding changed during the request wins.
      const context = captureTaskContext(state.tasks?.tasks || [], state.selectedTask, state.collapsed, taskByKey(state.tasks, state.selectedTask));
      const pane = taskList.parentElement;
      const paneTop = pane.getBoundingClientRect().top;
      const scrollTop = pane.scrollTop;
      const observations = Array.from(taskList.querySelectorAll('[data-task-key]')).flatMap((row) => {
        const rect = row.getBoundingClientRect();
        return rect.bottom > paneTop && rect.top < paneTop + pane.clientHeight
          ? [{ key: row.dataset.taskKey, offset: rect.top - paneTop }] : [];
      });
      const anchor = snapshot && reconcileTaskViewport(context.tasks, result.tasks.tasks,
        observations, state.selectedTask, state.pendingTask);
      const mapped = reconcileTaskContext(context, result.tasks.tasks, handoff, result.tasks.selectedTask);
      state.tasks = result.tasks;
      state.taskScope = scope;
      state.selectedTask = mapped.selected;
      state.collapsed = mapped.collapsed;
      observeRevision(state.workspaceRevision, result.tasks.revision);
      setQueryError('tasks', null);
      const preserve = keepDetail?.() === true;
      renderTasks({ preserveDetail: preserve });
      if (!preserve && !state.selectedTask && context.selected) clearTaskDetail('No task selected', 'The selected task is no longer in the current results.');
      updateUrl();
      if (snapshot) {
        const row = anchor && Array.from(taskList.querySelectorAll('[data-task-key]'))
          .find((element) => element.dataset.taskKey === anchor.key);
        pane.scrollTop = row
          ? pane.scrollTop + row.getBoundingClientRect().top - pane.getBoundingClientRect().top - anchor.offset
          : scrollTop;
      }
      if (state.taskNavigation) {
        const target = state.taskNavigation === state.selectedTask
          && state.tasks.tasks.find((task) => task.key === state.taskNavigation);
        state.taskNavigation = null;
        if (target) selectTask(target, { navigate: true });
      }

    } catch (error) {
      if (generation !== state.taskLoadRevision) return;
      setQueryError('tasks', error);
      if (!state.tasks) taskSummary.textContent = 'Tasks unavailable';
    }
  }

  async function searchTaskCandidates({ query = '', documentId = null, limit = 50 } = {}) {
    const url = new URL(config.taskCandidatesUrl, window.location.href);
    if (query) url.searchParams.set('query', query);
    if (documentId) url.searchParams.set('documentId', documentId);
    url.searchParams.set('limit', String(limit));
    const response = await fetch(url, { cache: 'no-store' });
    if (!response.ok) throw new Error(`HTTP ${response.status}`);
    const snapshot = await response.json();
    if (snapshot.revision !== state.tasks.revision) return [];
    const known = new Map((state.tasks.allTasks || []).map((task) => [task.key, task]));
    snapshot.tasks.forEach((task) => known.set(task.key, task));
    state.tasks.allTasks = Array.from(known.values());
    return snapshot.tasks;
  }

  async function loadEvents(direction = null, cursor = null, { eventRevision = null, keepDetail = null } = {}) {
    if (!config.eventSnapshotUrl) return;
    const requestedSelection = state.selectedEvent;
    try {
      const url = new URL(config.eventSnapshotUrl, window.location.href);
      if (direction && cursor) {
        url.searchParams.set('direction', direction);
        url.searchParams.set('cursor', cursor);
      } else if (requestedSelection) {
        url.searchParams.set('selected', requestedSelection);
        if (eventRevision) url.searchParams.set('selected_revision', eventRevision);
      }
      const response = await fetch(url, { cache: 'no-store' });
      if (eventRevision && (response.status === 409 || response.status === 400)) {
        if (state.selectedEvent !== requestedSelection) return;
        state.selectedEvent = null;
        if (state.view === 'agenda') updateUrl();
        return loadEvents();
      }
      if (!response.ok) throw new Error(await response.text());
      const snapshot = await response.json();
      if (eventRevision && state.selectedEvent !== requestedSelection) return;
      state.events = snapshot;
      observeRevision(state.workspaceRevision, state.events.revision);
      const positionNow = state.view === 'agenda' && !state.agendaPositioned;
      if (positionNow) state.agendaPositioned = true;
      renderEvents({ positionNow, preserveDetail: keepDetail?.() === true });
    } catch (error) {
      if (!state.events) eventPanel.innerHTML = '<div class="note-empty"><h1>Agenda unavailable</h1></div>';
      notify(String(error), true);
    }
  }

  function renderEvents({ positionNow = false, preserveDetail = false } = {}) {
    if (!state.events) return;
    eventList.replaceChildren();
    eventEmpty.hidden = state.events.events.length > 0;
    const now = new Date();
    const nowIndex = currentTimeInsertionIndex(state.events.events, now);
    const todayKey = localDateKey(now);
    let previousDateKey = null;

    function appendPageControl(direction) {
      const button = document.createElement('button');
      button.type = 'button';
      button.className = 'agenda-page-control';
      button.textContent = direction === 'earlier' ? 'Earlier events' : 'Later events';
      button.addEventListener('click', () => {
        const cursor = direction === 'earlier' ? state.events.earlierCursor : state.events.laterCursor;
        loadEvents(direction, cursor).then(() => { eventListPane.scrollTop = eventList.offsetTop; });
      });
      eventList.append(button);
    }

    function appendDateHeading(date, dateKey) {
      const heading = document.createElement('div');
      heading.className = 'task-document-group agenda-date-heading';
      heading.textContent = date.toLocaleDateString();
      eventList.append(heading);
      previousDateKey = dateKey;
    }

    function appendCurrentTime() {
      if (previousDateKey !== todayKey) appendDateHeading(now, todayKey);
      const marker = document.createElement('div');
      marker.id = 'agenda-current-time';
      marker.className = 'agenda-current-time';
      const label = document.createElement('time');
      label.dateTime = now.toISOString();
      label.textContent = now.toLocaleTimeString([], EVENT_TIME_OPTIONS);
      const rule = document.createElement('span');
      rule.setAttribute('aria-hidden', 'true');
      marker.append(label, rule);
      eventList.append(marker);
    }

    if (state.events.earlierCursor) appendPageControl('earlier');
    state.events.events.forEach((event, index) => {
      if (index === nowIndex) appendCurrentTime();
      const eventTime = event.at || event.start;
      const parsedStart = eventTime ? new Date(eventTime) : null;
      const dateKey = parsedStart ? localDateKey(parsedStart) : null;
      if (dateKey !== previousDateKey) {
        const heading = document.createElement('div');
        heading.className = 'task-document-group agenda-date-heading';
        heading.textContent = dateKey ? parsedStart.toLocaleDateString() : 'Invalid date';
        eventList.append(heading);
        previousDateKey = dateKey;
      }
      const button = document.createElement('button');
      button.type = 'button';
      button.className = 'event-row';
      button.classList.toggle('selected', event.key === state.selectedEvent);
      const time = document.createElement('time');
      time.textContent = eventTimeLabel(event);
      const identity = document.createElement('span');
      identity.className = 'task-identity';
      const title = document.createElement('strong');
      title.textContent = event.title || '(untitled event)';
      const source = document.createElement('small');
      source.textContent = event.path;
      identity.append(title, source);
      button.append(time, identity);
      button.addEventListener('click', () => selectEvent(event, button, { history: state.narrow ? 'push' : 'replace' }));
      eventList.append(button);
    });
    if (nowIndex === state.events.events.length) appendCurrentTime();
    if (state.events.laterCursor) appendPageControl('later');
    if (!preserveDetail) {
      const selected = state.events.events.find((event) => event.key === state.selectedEvent);
      if (selected) renderEventDetail(selected);
      else renderNewEventPrompt();
    }
    syncDetail();
    if (positionNow) requestAnimationFrame(() => scrollAgendaToNow());
  }

  const EVENT_TIME_OPTIONS = { hour: '2-digit', minute: '2-digit', hour12: false };

  function scrollAgendaToNow(behavior = 'auto') {
    document.getElementById('agenda-current-time')?.scrollIntoView({ behavior, block: 'center' });
  }

  function eventTimeLabel(event) {
    const value = event.at || event.start;
    if (!value) return 'Invalid';
    const start = new Date(value);
    const startLabel = start.toLocaleTimeString([], EVENT_TIME_OPTIONS);
    if (event.at) return startLabel;
    if (!event.end) return `${startLabel}--now`;
    const end = new Date(event.end);
    return `${startLabel}-${end.toLocaleTimeString([], EVENT_TIME_OPTIONS)}`;
  }

  function selectEvent(event, button = null, { history = 'replace' } = {}) {
    eventList.querySelector('.event-row.selected')?.classList.remove('selected');
    state.selectedEvent = event.key;
    button?.classList.add('selected');
    updateUrl(history);
    renderEventDetail(event);
    syncDetail();
  }

  function renderNewEventPrompt() {
    state.detailForms.agenda = false;
    eventPanel.innerHTML = '<div class="note-empty"><h1>Workspace agenda</h1><p>Select an event or create a new one.</p><button id="new-event" type="button">New event</button></div>';
    eventPanel.querySelector('#new-event').disabled = !config.eventMutations || (state.events ? !state.events.documents.length : false);
    eventPanel.querySelector('#new-event').addEventListener('click', () => renderEventForm());
    newEventFab.disabled = eventPanel.querySelector('#new-event').disabled;
    syncDetail();
  }

  function localDateTimeValue(value) {
    if (!value) return '';
    const date = new Date(value);
    const local = new Date(date.getTime() - date.getTimezoneOffset() * 60000);
    return local.toISOString().slice(0, 16);
  }

  function renderEventDetail(event) {
    state.detailForms.agenda = false;
    renderNodeDetail(eventPanel, event, { event });
    syncDetail();
  }

  async function runEventAction(event, action) {
    if (state.view !== 'agenda' || !state.events) {
      state.selectedEvent = event.key;
      showView('agenda', { historyMode: 'push', load: false });
      await loadEvents();
    }
    const current = state.events?.events.find((candidate) => candidate.key === event.key);
    if (!current) { notify('Event unavailable. Refresh the view.', true); return; }
    return action(current);
  }

  function renderEventFacet(event, eventPanel) {
    eventPanel.innerHTML = `
        <div class="task-actions"><button class="edit-event" type="button">Edit</button><button class="delete-event" type="button">Delete</button><button class="new-event" type="button">New event</button></div>
        <dl class="task-fields"></dl>
`;
    const fields = eventPanel.querySelector('.task-fields');
    addTaskField(fields, 'At', event.at);
    addTaskField(fields, 'Start', event.start);
    addTaskField(fields, 'End', event.end || (event.start ? 'Running' : null));
    addTaskField(fields, 'Tasks', event.tasks);
    eventPanel.querySelector('.edit-event').disabled = !config.eventMutations || state.pendingEvent;
    eventPanel.querySelector('.delete-event').disabled = !config.eventMutations || state.pendingEvent;
    eventPanel.querySelector('.new-event').disabled = !config.eventMutations || (state.events ? !state.events.documents.length : false);
    eventPanel.querySelector('.edit-event').addEventListener('click', () => runEventAction(event, renderEventForm));
    eventPanel.querySelector('.delete-event').addEventListener('click', () => runEventAction(event, (current) => mutateEvent('delete', current)));
    eventPanel.querySelector('.new-event').addEventListener('click', () => runEventAction(event, () => renderEventForm()));
    syncDetail();
    newEventFab.disabled = eventPanel.querySelector('.new-event').disabled;
  }

  function renderEventForm(event = null) {
    const documents = state.events.documents.map((document) => `<option value="${document.id}"></option>`).join('');
    eventPanel.innerHTML = `
      <form class="event-form">
        <h1>${event ? 'Edit event' : 'New event'}</h1>
        <label>Document<select name="document">${documents}</select></label>
        <label>Title<input name="title" type="text" required></label>
        <label>Time shape<select name="timeShape"><option value="point">Point</option><option value="interval">Interval</option></select></label>
        <label class="event-at">At<input name="at" type="datetime-local"></label>
        <label class="event-start" hidden>Start<input name="start" type="datetime-local"></label>
        <label class="event-end" hidden>End<input name="end" type="datetime-local"></label>
        <label>Task references<textarea name="tasks" rows="4" placeholder="One reference per line"></textarea></label>
        <div class="task-actions"><button type="submit">Save</button><button class="cancel-event" type="button">Cancel</button></div>
      </form>`;
    const form = eventPanel.querySelector('form');
    const select = form.elements.document;
    state.events.documents.forEach((document, index) => {
      select.options[index].textContent = document.path;
    });
    const setTimeShape = (shape) => {
      const point = shape === 'point';
      form.querySelector('.event-at').hidden = !point;
      form.querySelector('.event-start').hidden = point;
      form.querySelector('.event-end').hidden = point;
      form.elements.at.required = point;
      form.elements.start.required = !point;
    };
    form.elements.timeShape.addEventListener('change', () => setTimeShape(form.elements.timeShape.value));
    if (event) {
      select.value = event.documentId;
      select.disabled = true;
      form.elements.title.value = event.title;
      form.elements.timeShape.value = event.at ? 'point' : 'interval';
      form.elements.at.value = localDateTimeValue(event.at);
      form.elements.start.value = localDateTimeValue(event.start);
      form.elements.end.value = localDateTimeValue(event.end);
      form.elements.tasks.value = event.tasks.join('\n');
    }
    setTimeShape(form.elements.timeShape.value);
    form.addEventListener('submit', (submit) => {
      submit.preventDefault();
      mutateEvent(event ? 'update' : 'create', event, form);
    });
    form.querySelector('.cancel-event').addEventListener('click', () => event ? renderEventDetail(event) : renderNewEventPrompt());
    state.detailForms.agenda = true;
    syncDetail();
  }

  async function mutateEvent(action, event = null, form = null) {
    if (state.pendingEvent) return;
    const document = event
      ? state.events.documents.find((item) => item.id === event.documentId)
      : state.events.documents.find((item) => item.id === form.elements.document.value);
    if (!document) return;
    const fields = form ? {
      title: form.elements.title.value,
      at: form.elements.timeShape.value === 'point' ? new Date(form.elements.at.value).toISOString() : null,
      start: form.elements.timeShape.value === 'interval' ? new Date(form.elements.start.value).toISOString() : null,
      end: form.elements.timeShape.value === 'interval' && form.elements.end.value ? new Date(form.elements.end.value).toISOString() : null,
      tasks: form.elements.tasks.value.split('\n').map((value) => value.trim()).filter(Boolean),
    } : null;
    state.pendingEvent = true;
    beginMutation(state.workspaceRevision);
    try {
      const response = await fetch(`${config.eventActionBase}${encodeURIComponent(document.id)}/${action}`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          revision: event ? event.revision : document.revision,
          locator: event?.locator || null,
          event: fields,
        }),
      });
      const body = await response.text();
      if (!response.ok) throw new Error(body || `HTTP ${response.status}`);
      observeMutationResponse(response);
      state.events = JSON.parse(body);
      observeRevision(state.workspaceRevision, state.events.revision);
      if (action === 'delete') state.selectedEvent = null;
      if (action === 'create') {
        const created = state.events.events.find((candidate) => (
          candidate.documentId === document.id
          && candidate.title === fields.title
          && candidate.at === fields.at
          && candidate.start === fields.start
        ));
        state.selectedEvent = created?.key || null;
      }
      if (action !== 'delete') state.agendaRange = null;
      renderEvents();
      updateUrl();
      notify(`Event ${action}d.`);
    } catch (error) {
      await loadEvents();
      notify(String(error), true);
    } finally {
      state.pendingEvent = false;
      endMutation(state.workspaceRevision);
      void flushWorkspaceRevision();
    }
  }

  function taskStateLabel(task) {
    return task.state.charAt(0).toUpperCase() + task.state.slice(1);
  }

  function countLabel(count, noun) {
    return `${count} ${noun}${count === 1 ? '' : 's'}`;
  }

  function disclosureButton({ expanded, label, onClick }) {
    const button = document.createElement('button');
    button.type = 'button';
    button.className = 'task-disclosure';
    button.setAttribute('aria-expanded', String(expanded));
    button.setAttribute('aria-label', label);
    button.title = label;
    button.textContent = expanded ? '▾' : '▸';
    button.addEventListener('click', onClick);
    return button;
  }

  function toggleTaskRow(item) {
    setTaskRowExpanded(state.collapsed, item, item.collapsed);
    renderTaskRows();
  }

  function containsFocusBadge(count) {
    const badge = document.createElement('span');
    badge.className = 'task-focused-count';
    badge.textContent = `${count} focused`;
    badge.title = 'Contains focused tasks in the current results';
    return badge;
  }

  function unfocusedGroupItem(item) {
    const button = document.createElement('button');
    button.type = 'button';
    button.className = 'task-unfocused-group';
    button.dataset.groupKey = item.key;
    button.style.setProperty('--task-depth', item.depth);
    button.setAttribute('aria-expanded', String(!item.collapsed));
    button.classList.toggle('task-unfocused-files', Boolean(item.documents));
    const mark = document.createElement('span');
    mark.className = 'task-disclosure-mark';
    mark.setAttribute('aria-hidden', 'true');
    mark.textContent = item.collapsed ? '▸' : '▾';
    const label = document.createElement('span');
    label.className = 'task-unfocused-label';
    label.textContent = item.documents ? `Unfocused files · ${item.documents}` : `Unfocused tasks · ${item.total}`;
    button.append(mark, label);
    button.title = `${countLabel(item.total, 'task')} in the current results`;
    button.addEventListener('click', () => {
      toggleTaskRow(item);
      taskList.querySelector(`[data-group-key="${CSS.escape(item.key)}"]`)?.focus({ preventScroll: true });
    });
    return button;
  }

  function taskDocumentItem(item) {
    const heading = document.createElement('div');
    heading.className = 'task-document-group task-document-toggle';
    heading.classList.toggle('task-document-root', item.kind === 'document');
    heading.dataset.contextKey = item.key || item.path;
    heading.style.setProperty('--task-depth', item.depth);
    heading.classList.toggle('collapsed', item.collapsed);
    heading.append(disclosureButton({
      expanded: !item.collapsed,
      label: `${item.collapsed ? 'Expand' : 'Collapse'} ${countLabel(item.total, 'task')}`,
      onClick: () => toggleTaskRow(item),
    }));
    const path = document.createElement('span');
    path.className = 'task-document-path';
    path.title = item.path;
    for (const [index, segment] of item.segments.entries()) {
      if (index) {
        const separator = document.createElement('span');
        separator.textContent = ' / ';
        separator.className = 'task-context-separator';
        separator.setAttribute('aria-hidden', 'true');
        path.append(separator);
      }
      const button = document.createElement('button');
      button.type = 'button';
      button.className = 'task-context-segment';
      button.textContent = shortAncestorLabel(segment.title);
      button.title = segment.title;
      if (state.taskContext?.documentId === segment.documentId
        && state.taskContext?.revision === segment.revision && state.taskContext?.start === segment.start) {
        button.setAttribute('aria-current', 'true');
      }
      button.addEventListener('click', () => {
        state.taskContext = segment;
        state.selectedTask = null;
        state.taskNavigation = null;
        state.taskDetailHidden = false;
        state.detailForms.tasks = false;
        updateUrl(state.narrow ? 'push' : 'replace');
        renderTasks();
      });
      path.append(button);
    }
    const count = document.createElement('span');
    count.className = 'task-document-count';
    count.textContent = `${countLabel(item.total, 'task')}${item.collapsed ? ' hidden' : ''}`;
    heading.append(path, count);
    if (item.focusedCount > 0) {
      heading.classList.add('contains-focused');
      count.append(containsFocusBadge(item.focusedCount));
    }
    return heading;
  }

  function taskListItem(item) {
    const task = item.task;
    const row = document.createElement('div');
    row.className = 'task-list-item';
    row.dataset.taskKey = task.key;
    row.classList.toggle('selected', task.key === state.selectedTask);
    if (task.matched === false) row.title = 'Parent task shown for context';
    row.classList.toggle('collapsed', item.collapsed);
    row.classList.toggle('focused', isFocused(task));
    row.style.setProperty('--task-depth', item.depth);
    if (item.childCount > 0) {
      row.append(disclosureButton({
        expanded: !item.collapsed,
        label: item.collapsed
          ? `Expand ${countLabel(item.hiddenCount, 'hidden subtask')}`
          : `Collapse ${countLabel(item.childCount, 'subtask')}`,
        onClick: () => toggleTaskRow(item),
      }));
    } else {
      const spacer = document.createElement('span');
      spacer.className = 'task-disclosure task-disclosure-empty';
      spacer.setAttribute('aria-hidden', 'true');
      row.append(spacer);
    }
    const button = document.createElement('button');
    button.type = 'button';
    button.className = 'task-row';
    const stateLabel = document.createElement('span');
    stateLabel.className = `task-state state-${task.state}${task.blocked ? ' blocked' : ''}`;
    stateLabel.textContent = taskStateLabel(task);
    const identity = document.createElement('span');
    identity.className = 'task-identity';
    const title = document.createElement('strong');
    title.textContent = task.title || '(untitled task)';
    identity.append(title);
    const spent = document.createElement('small');
    spent.className = 'task-time-spent';
    spent.textContent = `Time spent: ${taskTimeSpent(task)}`;
    spent.title = task.timeSpentSeconds === null
      ? 'Event accounting is incomplete; no total is available.'
      : 'Allocated time from finite events; excludes ongoing events and focus history.';
    identity.append(spent);
    if (isFocused(task)) identity.append(focusAgeBadge(task));
    else if (item.focusedCount > 0) identity.append(containsFocusBadge(item.focusedCount));
    if (item.collapsed && item.hiddenCount > 0) {
      const hidden = document.createElement('small');
      hidden.className = 'task-hidden-count';
      hidden.textContent = `${countLabel(item.hiddenCount, 'subtask')} hidden`;
      identity.append(hidden);
    }
    const due = document.createElement('time');
    due.textContent = task.due ? task.due.slice(0, 10) : 'No due date';
    if (task.due) due.dateTime = task.due;
    button.append(stateLabel, identity, due);
    button.addEventListener('click', () => selectTask(task, { history: state.narrow ? 'push' : 'replace' }));
    row.append(button);
    return row;
  }

  // Focus badge: only a task that is *currently* focused is marked, and the
  // label is the age of the span, never "time worked".
  function focusAgeBadge(task) {
    const badge = document.createElement('small');
    badge.className = 'task-focus-age';
    badge.dataset.focusSince = isFocused(task) ? (task.focusedSince || '') : '';
    badge.textContent = focusBadge(task) || 'focused';
    badge.title = 'In this focus span — not time worked';
    return badge;
  }

  function taskMutationBlocked(task, action) {
    if (!config.taskMutations) return true;
    if (state.pendingTask === task.key) return true;
    // Focus rejects a closed task; unfocus stays available in any closure state.
    return action === 'focus' && ['done', 'canceled', 'conflicted'].includes(task.state);
  }

  function focusToggleButton(task, className = 'focus-task') {
    const action = isFocused(task) ? 'unfocus' : 'focus';
    const button = document.createElement('button');
    button.type = 'button';
    button.className = className;
    button.textContent = action === 'focus' ? 'Focus' : 'Unfocus';
    button.title = action === 'focus'
      ? 'Mark this task as in flight'
      : 'End the current focus span';
    button.disabled = taskMutationBlocked(task, action);
    button.addEventListener('click', () => runTaskAction(task, (current) => mutateFocus(current, action)));
    return button;
  }

  function renderTaskRows() {
    if (!state.tasks) return;
    const tasks = state.tasks.tasks;
    taskList.replaceChildren();
    const items = taskListItems(tasks, state.collapsed);
    items.forEach((item) => {
      taskList.append(item.kind === 'group' ? unfocusedGroupItem(item)
        : item.kind === 'document' || item.kind === 'context' ? taskDocumentItem(item) : taskListItem(item));
    });
    taskSticky.reset(items);
  }

  function renderTasks({ preserveDetail = false } = {}) {
    if (!state.tasks) return;
    const tasks = state.tasks.tasks;
    taskEmpty.hidden = tasks.length > 0;
    newTaskButton.disabled = !config.taskMutations || !state.tasks.documents?.length || Boolean(state.pendingTask);
    // Focused-first is the fixed primary order; the ordinary sort keys apply
    // only inside each focused group.
    taskSummary.textContent = `${tasks.filter((task) => task.matched !== false).length} tasks${state.tasks.complete ? '' : ' (truncated)'} · focused first`;
    renderTaskRows();
    if (!preserveDetail) {
      if (state.taskContext) {
        renderNodeDetail(taskPanel, state.taskContext);
      } else if (state.selectedTask) {
        const selected = taskByKey(state.tasks, state.selectedTask);
        if (selected) renderTaskDetail(selected);
        else clearTaskDetail('Task unavailable', 'This task is not in the current results.');
      }
    }
    syncDetail();
  }

  // Expandable interval history. The document stays authoritative: this only
  // projects the intervals the server returned and never rewrites them.
  function renderFocusHistory(task, taskPanel) {
    const rows = focusHistory(task);
    if (rows.length === 0) return;
    const section = taskPanel.querySelector('.task-focus-history');
    const host = section.querySelector('div');
    section.hidden = false;
    const details = document.createElement('details');
    details.className = 'focus-interval-list';
    const summary = document.createElement('summary');
    summary.textContent = `${countLabel(rows.length, 'interval')}`;
    details.append(summary);
    rows.forEach((row) => {
      const item = document.createElement('div');
      item.className = 'focus-interval';
      item.classList.toggle('open', row.open);
      const start = document.createElement('time');
      start.dateTime = row.start || '';
      start.textContent = focusInstantLabel(row.start) || row.start || 'unknown';
      const end = document.createElement('span');
      end.className = 'focus-interval-end';
      end.textContent = row.open ? '→ now' : `→ ${focusInstantLabel(row.end) || row.end || 'unknown'}`;
      const span = document.createElement('span');
      span.className = 'focus-interval-span';
      if (row.open) span.dataset.focusOpenStart = row.start;
      span.textContent = row.future ? 'future start' : (row.label || '—');
      item.append(start, end, span);
      details.append(item);
    });
    host.append(details);
  }

  // Durations tick without writing anything: only the rendered text changes.
  function updateFocusDurations() {
    const now = Date.now();
    taskList.querySelectorAll('[data-focus-since]').forEach((element) => {
      element.textContent = focusBadge(
        { focused: true, focusedSince: element.dataset.focusSince },
        now,
      ) || 'focused';
    });
    document.querySelectorAll('.node-detail [data-focus-since]').forEach((element) => {
      element.textContent = focusBadge(
        { focused: true, focusedSince: element.dataset.focusSince },
        now,
      ) || 'focused';
    });
    document.querySelectorAll('.node-detail [data-focus-open-start]').forEach((element) => {
      const age = focusAge(element.dataset.focusOpenStart, now);
      element.textContent = age === null ? '—' : (age.future ? 'future start' : (age.label || 'just now'));
    });
  }

  async function mutateFocus(task, action) {
    if (state.pendingTask) return;
    state.pendingTask = task.key;
    beginMutation(state.workspaceRevision);
    renderTaskDetail(task);
    try {
      const response = await fetch(`${config.taskActionBase}${encodeURIComponent(task.documentId)}/${action}`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ revision: task.revision, locator: task.locator }),
      });
      const body = await response.text();
      if (!response.ok) throw new Error(body || `HTTP ${response.status}`);
      observeMutationResponse(response);
      const result = body ? JSON.parse(body) : {};
      const retained = result.retainedTask;
      await loadTasks(retained ? {
        from: task.key, fromRevision: task.revision,
        to: retained.key, revision: retained.revision,
      } : null);
      notify(action === 'focus' ? 'Task focused.' : 'Task unfocused.');
    } catch (error) {
      // Never flip focus optimistically: reload the server facts and surface the
      // failure instead of overwriting the file.
      await loadTasks();
      const message = String(error);
      const latest = taskByKey(state.tasks, task.key);
      if (latest && latest.key === state.selectedTask) {
        renderTaskDetail(latest);
        const line = taskPanel.querySelector('.task-mutation-error');
        if (line) {
          line.textContent = message;
          line.hidden = false;
        }
      }
      notify(message, true);
    } finally {
      state.pendingTask = null;
      endMutation(state.workspaceRevision);
      void flushWorkspaceRevision();
      renderTasks();
      const latest = taskByKey(state.tasks, task.key);
      if (latest && latest.key === state.selectedTask) renderTaskDetail(latest);
    }
  }

  function selectTask(task, { history = 'replace', navigate = false, showDetail = true } = {}) {
    state.taskContext = null;
    state.taskDetailHidden = !showDetail;
    state.taskNavigation = null;
    revealTask(state.collapsed, state.tasks.tasks, task);
    state.selectedTask = task.key;
    updateUrl(history);
    renderTasks();
    syncDetail();
    if (navigate) {
      const row = Array.from(taskList.querySelectorAll('[data-task-key]'))
        .find((element) => element.dataset.taskKey === task.key);
      if (row) {
        const rect = row.getBoundingClientRect();
        const pane = taskList.parentElement.getBoundingClientRect();
        const top = Math.max(0, pane.top) + parseFloat(getComputedStyle(taskList.parentElement).scrollPaddingTop);
        const bottom = Math.min(window.innerHeight, pane.bottom);
        if (rect.top < top || rect.bottom > bottom) row.scrollIntoView({ block: 'nearest' });
      }
    }
  }

  function taskJumpAvailable(task) {
    return state.tasks.tasks.some((item) => item.key === task.key)
      || (state.tasks.selectedTask?.key === task.key && state.tasks.selectedInResults);
  }

  function jumpToTask(task) {
    if (!taskJumpAvailable(task)) return;
    const target = state.tasks.tasks.find((item) => item.key === task.key);
    if (target) selectTask(target, { navigate: true, showDetail: !state.narrow });
  }

  function clearTaskDetail(title, message) {
    state.detailForms.tasks = false;
    taskPanel.innerHTML = '<div class="note-empty"><h1></h1><p></p></div>';
    taskPanel.querySelector('h1').textContent = title;
    taskPanel.querySelector('p').textContent = message;
    syncDetail();
  }

  function addTaskField(list, label, value, { editable = false, property = null, task = null } = {}) {
    if (value === null || value === undefined || value === '' || (Array.isArray(value) && value.length === 0)) return;
    const term = document.createElement('dt');
    const detail = document.createElement('dd');
    term.textContent = label;
    if (editable) {
      const button = document.createElement('button');
      button.type = 'button';
      button.className = 'task-property-value';
      button.dataset.property = property;
      button.textContent = Array.isArray(value) ? value.join(', ') : value;
      button.title = `Edit ${label}`;
      button.addEventListener('click', () => runTaskAction(task, (current) => renderTaskPropertyEditor(current, property)));
      detail.append(button);
    } else {
      detail.textContent = Array.isArray(value) ? value.join(', ') : value;
    }
    list.append(term, detail);
  }

  async function mutateDocumentTask(documentId, revision, present) {
    if (state.pendingTask) return;
    state.pendingTask = 'document-facet';
    beginMutation(state.workspaceRevision);
    try {
      const action = present ? 'mark-document' : 'unmark-document';
      const response = await fetch(`${config.taskActionBase}${encodeURIComponent(documentId)}/${action}`, {
        method: 'POST', headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ revision }),
      });
      if (!response.ok) throw new Error(await response.text());
      observeMutationResponse(response);
      state.detailForms.tasks = false;
      await loadTasks();
      const task = state.tasks.tasks.find((candidate) => candidate.documentId === documentId && candidate.locator.kind === 'document');
      if (task) selectTask(task);
      else if (!state.selectedTask) clearTaskDetail('Document task removed', 'The document and its child tasks are preserved.');
      notify(present ? 'Document marked as task.' : 'Document task facet removed.');
    } catch (error) {
      notify(String(error), true);
    } finally {
      state.pendingTask = null;
      endMutation(state.workspaceRevision);
      void flushWorkspaceRevision();
    }
  }

  function renderTaskDetail(task) {
    state.taskContext = null;
    state.detailForms.tasks = false;
    renderNodeDetail(taskPanel, task, { task });
  }

  function renderTaskFacet(task, taskPanel) {
    const pending = state.pendingTask === task.key;
    taskPanel.innerHTML = `
      <span class="task-detail-state"></span>
        <div class="task-actions"><button class="complete-task" type="button">Complete</button><button class="cancel-task" type="button">Cancel</button><button class="focus-task" type="button">Focus</button><button class="edit-task" type="button">Edit</button><button class="jump-task" type="button">Jump to task</button><button class="open-note" type="button">Open note</button></div>
        <p class="task-mutation-error" role="alert" hidden></p>
        <dl class="task-fields"></dl>
        <section class="task-focus-history" hidden><h2>Focus history</h2><div></div></section>
        <div class="task-property-actions"><button class="add-task-property" type="button">Add property</button><select class="task-property-picker" aria-label="Property to add" hidden></select></div>
`;
    if (task.locator.kind === 'document') {
      const remove = document.createElement('button');
      remove.type = 'button';
      remove.textContent = 'Remove task facet';
      remove.disabled = pending;
      remove.addEventListener('click', () => runTaskAction(task, (current) => mutateDocumentTask(current.documentId, current.revision, false)));
      taskPanel.querySelector('.task-actions').append(remove);
    }

    const stateLabel = taskPanel.querySelector('.task-detail-state');
    stateLabel.textContent = taskStateLabel(task);
    stateLabel.className = `task-detail-state state-${task.state}`;
    if (isFocused(task)) stateLabel.after(focusAgeBadge(task));
    const fields = taskPanel.querySelector('.task-fields');
    if (task.id) {
      addTaskField(fields, 'ID', task.id);
      const copy = document.createElement('button');
      copy.type = 'button';
      copy.textContent = 'Copy ID';
      copy.addEventListener('click', async () => {
        try { await navigator.clipboard.writeText(task.id); notify('ID copied'); }
        catch { notify('Cannot copy ID', true); }
      });
      taskPanel.querySelector('.task-actions').append(copy);
    }
    addTaskField(fields, 'Time spent', taskTimeSpent(task));
    addTaskField(fields, 'Created', task.created, { editable: true, property: 'created', task });
    addTaskField(fields, 'Due', task.due, { editable: true, property: 'due', task });
    addTaskField(fields, 'Priority', task.priority, { editable: true, property: 'priority', task });
    addTaskField(fields, 'Wait', task.wait, { editable: true, property: 'wait', task });
    addTaskField(fields, 'Done', task.done);
    addTaskField(fields, 'Canceled', task.canceled);
    addTaskField(
      fields,
      'Focused since',
      isFocused(task) && task.focusedSince ? focusInstantLabel(task.focusedSince) : null,
    );
    if (task.locator.kind !== 'document') addTaskField(fields, 'Recurrence', task.recur, { editable: true, property: 'recur', task });
    addTaskField(fields, 'Previous task', task.prev, { editable: true, property: 'prev', task });
    addTaskField(fields, 'Dependencies', task.depends, { editable: true, property: 'depends', task });
    addTaskField(fields, 'Waiting for', task.waitReasons);
    renderFocusHistory(task, taskPanel);
    const mutable = Boolean(config.taskMutations && task.locator && ['ready', 'waiting'].includes(task.state));
    taskPanel.querySelector('.complete-task').disabled = !mutable || task.blocked || pending;
    taskPanel.querySelector('.cancel-task').disabled = !mutable || pending;
    taskPanel.querySelector('.edit-task').disabled = !config.taskMutations || pending;
    const focusToggle = focusToggleButton(task, 'focus-task');
    taskPanel.querySelector('.focus-task').replaceWith(focusToggle);
    taskPanel.querySelector('.complete-task').addEventListener('click', () => runTaskAction(task, (current) => updateTask(current, 'complete')));
    taskPanel.querySelector('.cancel-task').addEventListener('click', () => runTaskAction(task, (current) => updateTask(current, 'cancel')));
    taskPanel.querySelector('.edit-task').addEventListener('click', () => runTaskAction(task, renderTaskForm));
    const jump = taskPanel.querySelector('.jump-task');
    const canJump = state.view !== 'tasks' || taskJumpAvailable(task);
    jump.setAttribute('aria-disabled', String(!canJump));
    if (!canJump) {
      const reason = document.createElement('p');
      reason.id = 'task-jump-reason';
      reason.className = 'task-jump-reason';
      reason.textContent = 'This task is excluded by the current search or filters.';
      jump.title = reason.textContent;
      jump.setAttribute('aria-describedby', reason.id);
      taskPanel.querySelector('.task-actions').after(reason);
    }
    jump.addEventListener('click', () => { void runTaskAction(task, jumpToTask); });
    taskPanel.querySelector('.open-note').addEventListener('click', () => {
      showView('graph', { historyMode: 'push' });
      selectDocument(task.documentId, '', state.narrow ? 'push' : 'replace');
    });
    const missing = missingTaskProperties(task);
    const addProperty = taskPanel.querySelector('.add-task-property');
    const propertyPicker = taskPanel.querySelector('.task-property-picker');
    addProperty.disabled = !config.taskMutations || pending || missing.length === 0;
    missing.forEach(({ key, label }) => propertyPicker.add(new Option(label, key)));
    addProperty.addEventListener('click', () => {
      propertyPicker.hidden = false;
      addProperty.hidden = true;
      propertyPicker.focus();
    });
    propertyPicker.addEventListener('change', () => runTaskAction(task, (current) => renderTaskPropertyEditor(current, propertyPicker.value)));
    propertyPicker.addEventListener('blur', () => {
      if (!propertyPicker.value) {
        propertyPicker.hidden = true;
        addProperty.hidden = false;
      }
    });
    renderChildTaskNavigation(taskPanel, (state.tasks?.tasks || []).filter((child) => child.parentKey === task.key));
  }

  function renderChildTaskNavigation(host, children) {
    host.querySelector('.task-children')?.remove();
    if (!children.length) return;
    const section = document.createElement('section');
    section.className = 'task-children';
    const title = document.createElement('h2');
    title.textContent = 'Child tasks';
    const list = document.createElement('div');
    children.forEach((child) => {
      const button = document.createElement('button');
      button.type = 'button';
      button.textContent = child.title || '(untitled task)';
      button.addEventListener('click', () => runTaskAction(child, (current) => {
        selectTask(current, { history: state.narrow ? 'push' : 'replace', navigate: true });
      }));
      list.append(button);
    });
    section.append(title, list);
    host.append(section);
  }

  function taskReferenceByIdentity(identity) {
    return (state.tasks.allTasks || state.tasks.tasks).find((candidate) => (
      taskReferencePath(candidate) === identity
    ));
  }

  async function renderTaskPropertyEditor(task, property) {
    const definition = EDITABLE_TASK_PROPERTIES.find((candidate) => candidate.key === property);
    if (!definition || state.pendingTask) return;
    if (property === 'prev' || property === 'depends') {
      await renderTaskForm(task);
      taskPanel.querySelector('[name="referenceSearch"]')?.focus();
      return;
    }
    const detail = taskPanel.querySelector(`.task-property-value[data-property="${property}"]`)?.closest('dd');
    const host = detail || taskPanel.querySelector('.task-property-actions');
    const form = document.createElement('form');
    form.className = 'task-property-editor';
    form.dataset.property = property;
    const label = document.createElement('label');
    label.textContent = definition.label;
    let control;
    if (['created', 'due', 'wait'].includes(property)) {
      control = document.createElement('input');
      control.type = 'datetime-local';
      control.value = localDateTimeValue(task[property]);
    } else if (property === 'priority') {
      control = document.createElement('input');
      control.type = 'number'; control.step = '1'; control.min = '-2147483648'; control.max = '2147483647';
      control.value = task.priority ?? '';
    } else if (property === 'recur') {
      control = document.createElement('select');
      [['', 'None'], ['P1D', 'Daily'], ['P1W', 'Weekly'], ['P1M', 'Monthly'], ['P1Y', 'Yearly']]
        .forEach(([value, text]) => control.add(new Option(text, value)));
      control.value = task.recur || '';
    } else {
      control = document.createElement('select');
      control.multiple = property === 'depends';
      if (!control.multiple) control.add(new Option('None', ''));
      (state.tasks.allTasks || state.tasks.tasks)
        .filter((candidate) => taskReferencePath(candidate) && candidate.key !== task.key)
        .forEach((candidate) => control.add(new Option(taskOptionLabel(candidate), candidate.key)));
      if (property === 'prev') {
        const previous = taskReferenceByIdentity(task.prevOn);
        control.value = previous?.key || '';
      } else {
        const selected = new Set(task.dependsOn || []);
        Array.from(control.options).forEach((option) => {
          const candidate = taskByKey(state.tasks, option.value);
          option.selected = candidate ? selected.has(taskReferencePath(candidate)) : false;
        });
      }
    }
    control.name = 'value';
    label.append(control);
    const error = document.createElement('span'); error.className = 'field-error'; error.setAttribute('role', 'alert');
    const actions = document.createElement('span'); actions.className = 'task-property-editor-actions';
    const save = document.createElement('button'); save.type = 'submit'; save.textContent = 'Save';
    const cancel = document.createElement('button'); cancel.type = 'button'; cancel.textContent = 'Cancel';
    actions.append(save, cancel); form.append(label, error, actions);
    host.replaceChildren(form);
    control.focus();
    cancel.addEventListener('click', () => renderTaskDetail(task));
    form.addEventListener('submit', (event) => {
      event.preventDefault();
      mutateTaskProperty(task, property, control, form);
    });
  }

  function taskFields(task) {
    const previous = taskReferenceByIdentity(task.prevOn);
    return {
      title: task.title,
      created: task.created,
      due: task.due,
      wait: task.wait,
      recur: task.recur,
      prev: previous ? taskIdentity(previous) : null,
      depends: (task.dependsOn || []).map(taskReferenceByIdentity).filter(Boolean).map(taskIdentity),
      priority: task.priority,
    };
  }

  async function mutateTaskProperty(task, property, control, form) {
    if (state.pendingTask) return;
    const fields = taskFields(task);
    if (['created', 'due', 'wait'].includes(property)) fields[property] = formDate(control.value);
    else if (property === 'priority') fields.priority = control.value === '' ? null : Number(control.value);
    else if (property === 'recur') fields.recur = control.value || null;
    else if (property === 'prev') {
      const previous = taskByKey(state.tasks, control.value);
      fields.prev = previous ? taskIdentity(previous) : null;
    } else if (property === 'depends') {
      fields.depends = Array.from(control.selectedOptions)
        .map((option) => taskByKey(state.tasks, option.value)).filter(Boolean).map(taskIdentity);
    }
    if (fields.recur && !fields.due) {
      form.querySelector('.field-error').textContent = 'Recurring tasks require a due date.';
      return;
    }
    const panelScroll = taskPanel.scrollTop;
    state.pendingTask = task.key;
    beginMutation(state.workspaceRevision);
    form.querySelectorAll('button, input, select').forEach((element) => { element.disabled = true; });
    try {
      const response = await fetch(`${config.taskActionBase}${encodeURIComponent(task.documentId)}/update`, {
        method: 'POST', headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ revision: task.revision, locator: task.locator, task: fields, placement: null }),
      });
      const body = await response.text();
      if (!response.ok) throw new Error(body || `HTTP ${response.status}`);
      observeMutationResponse(response);
      state.pendingTask = null;
      await loadTasks();
      const latest = taskByKey(state.tasks, task.key);
      if (latest && latest.key === state.selectedTask) {
        taskPanel.scrollTop = panelScroll;
        taskPanel.querySelector(`.task-property-value[data-property="${property}"]`)?.focus();
      }
      notify(`${EDITABLE_TASK_PROPERTIES.find((candidate) => candidate.key === property).label} updated.`);
    } catch (error) {
      state.pendingTask = null;
      await loadTasks();
      const latest = taskByKey(state.tasks, task.key);
      if (latest && latest.key === state.selectedTask) renderTaskPropertyEditor(latest, property);
      const fieldError = taskPanel.querySelector('.task-property-editor .field-error');
      if (fieldError) fieldError.textContent = String(error);
      notify(String(error), true);
    } finally {
      state.pendingTask = null;
      endMutation(state.workspaceRevision);
      void flushWorkspaceRevision();
    }
  }

  function taskReferencePath(task) {
    if (task.locator?.kind === 'document') return task.path;
    return task.id ? `${task.path}#${task.id}` : null;
  }

  function taskIdentity(task) {
    return { documentId: task.documentId, locator: task.locator };
  }

  function taskOptionLabel(task) {
    return `${task.title || '(untitled)'} — ${task.path}${task.id ? `#${task.id}` : ''}`;
  }

  async function renderTaskForm(task = null) {
    state.taskContext = null;
    state.taskDetailHidden = false;
    const documents = state.tasks.documents || [];
    if (!documents.length) return clearTaskDetail('Tasks unavailable', 'No valid task document is writable.');
    await Promise.all([
      searchTaskCandidates(),
      ...Array.from(
        new Set([task?.prevOn, ...(task?.dependsOn || [])].filter(Boolean)),
        (identity) => searchTaskCandidates({ query: identity, limit: 10 }),
      ),
    ]);
    taskPanel.innerHTML = `
      <form class="task-form" novalidate>
        <h1>${task ? 'Edit task' : 'New task'}</h1>
        <label>Document<select name="document"></select><span class="field-error" data-field="document"></span></label>
        <label>Title<input name="title" type="text" required><span class="field-error" data-field="title"></span></label>
        <div class="task-form-grid">
          <label>Parent<select name="parent"></select></label>
          <label>Position<select name="after"></select></label>
        </div>
        <div class="task-form-grid">
          <label>Created<input name="created" type="datetime-local"></label>
          <label>Due<input name="due" type="datetime-local"><span class="field-error" data-field="due"></span></label>
          <label>Wait until<input name="wait" type="datetime-local"></label>
          <label>Priority<input name="priority" type="number" step="1" min="-2147483648" max="2147483647"></label>
        </div>
        <label>Recurrence<select name="recur"><option value="">None</option><option value="P1D">Daily</option><option value="P1W">Weekly</option><option value="P1M">Monthly</option><option value="P1Y">Yearly</option></select><span class="field-error" data-field="recur"></span></label>
        <label>Find references<input name="referenceSearch" type="search" placeholder="Search tasks"></label>
        <label>Previous task<select name="prev"><option value="">None</option></select></label>
        <label>Dependencies<select name="depends" multiple size="6"></select><span class="field-error" data-field="depends"></span></label>
        <p class="form-error" role="alert"></p>
        <div class="task-actions"><button type="submit">Save</button><button class="cancel-task-form" type="button">Cancel</button></div>
      </form>`;
    const form = taskPanel.querySelector('form');
    documents.forEach((document) => form.elements.document.add(new Option(document.path, document.id)));
    if (task) { form.elements.document.value = task.documentId; form.elements.document.disabled = true; }
    if (!task) {
      const mark = document.createElement('button');
      mark.type = 'button';
      mark.textContent = 'Use selected document as task';
      mark.addEventListener('click', () => {
        const selected = documents.find((document) => document.id === form.elements.document.value);
        if (selected) void mutateDocumentTask(selected.id, selected.revision, true);
      });
      form.elements.document.closest('label').after(mark);
    }

    let all = state.tasks.allTasks || state.tasks.tasks;
    const updatePlacement = () => {
      const documentId = form.elements.document.value;
      const parentValue = form.elements.parent.value;
      const isDescendant = (candidate) => {
        let current = candidate;
        while (current?.parentKey) {
          if (current.parentKey === task?.key) return true;
          current = taskByKey(state.tasks, current.parentKey);
        }
        return false;
      };
      const candidates = all.filter((candidate) => candidate.documentId === documentId && candidate.key !== task?.key && !isDescendant(candidate));
      form.elements.after.replaceChildren(new Option('End of list', ''));
      candidates.filter((candidate) => (candidate.parentKey || '') === parentValue).forEach((candidate) => {
        form.elements.after.add(new Option(`After ${candidate.title || '(untitled)'}`, candidate.key));
      });
    };
    const updateParents = async () => {
      const documentId = form.elements.document.value;
      await searchTaskCandidates({ documentId, limit: 500 });
      all = state.tasks.allTasks || state.tasks.tasks;
      form.elements.parent.replaceChildren(new Option('Top level', ''));
      all.filter((candidate) => candidate.documentId === documentId && candidate.key !== task?.key).forEach((candidate) => {
        form.elements.parent.add(new Option(taskOptionLabel(candidate), candidate.key));
      });
      updatePlacement();
    };
    await updateParents();
    const updateReferences = async (query = '') => {
      const selectedPrev = form.elements.prev.value;
      const selectedDepends = new Set(Array.from(form.elements.depends.selectedOptions, (option) => option.value));
      const results = await searchTaskCandidates({ query });
      const pinned = new Set([task?.prevOn, ...(task?.dependsOn || [])].filter(Boolean));
      const referencesByKey = new Map(results
        .filter((candidate) => taskReferencePath(candidate) && candidate.key !== task?.key)
        .map((candidate) => [candidate.key, candidate]));
      (state.tasks.allTasks || []).forEach((candidate) => {
        if (taskReferencePath(candidate) && pinned.has(taskReferencePath(candidate))) {
          referencesByKey.set(candidate.key, candidate);
        }
      });
      const references = Array.from(referencesByKey.values());
      form.elements.prev.replaceChildren(new Option('None', ''));
      form.elements.depends.replaceChildren();
      references.forEach((candidate) => {
        form.elements.prev.add(new Option(taskOptionLabel(candidate), candidate.key));
        form.elements.depends.add(new Option(taskOptionLabel(candidate), candidate.key));
      });
      for (const key of [selectedPrev, ...selectedDepends]) {
        if (!key || references.some((candidate) => candidate.key === key)) continue;
        const candidate = taskByKey(state.tasks, key);
        if (!candidate) continue;
        form.elements.prev.add(new Option(taskOptionLabel(candidate), key));
        form.elements.depends.add(new Option(taskOptionLabel(candidate), key));
      }
      form.elements.prev.value = selectedPrev;
      Array.from(form.elements.depends.options).forEach((option) => { option.selected = selectedDepends.has(option.value); });
    };
    await updateReferences();
    if (task) {
      if (task.locator.kind === 'document') {
        form.elements.parent.closest('.task-form-grid').hidden = true;
        for (const name of ['parent', 'after', 'recur']) {
          form.elements[name].closest('label').hidden = true;
          form.elements[name].disabled = true;
        }
      }
      form.elements.title.value = task.title;
      form.elements.created.value = localDateTimeValue(task.created);
      form.elements.due.value = localDateTimeValue(task.due);
      form.elements.wait.value = localDateTimeValue(task.wait);
      form.elements.priority.value = task.priority ?? '';
      form.elements.recur.value = task.recur || '';
      form.elements.parent.value = task.parentKey || '';
      updatePlacement();
      const siblings = all.filter((candidate) => candidate.parentKey === task.parentKey && candidate.path === task.path);
      const ownIndex = siblings.findIndex((candidate) => candidate.key === task.key);
      const previous = ownIndex > 0 ? siblings[ownIndex - 1] : null;
      form.elements.after.value = previous?.key || '';
      form.dataset.originalParent = task.parentKey || '';
      form.dataset.originalAfter = previous?.key || '';
      const resolved = new Set(task.dependsOn || []);
      Array.from(form.elements.depends.options).forEach((option) => {
        const candidate = taskByKey(state.tasks, option.value);
        option.selected = resolved.has(taskReferencePath(candidate));
      });
      const references = state.tasks.allTasks || [];
      const prev = references.find((candidate) => (
        task.prevOn === taskReferencePath(candidate)
      ));
      if (prev) form.elements.prev.value = prev.key;
    }
    form.elements.document.addEventListener('change', updateParents);
    form.elements.parent.addEventListener('change', updatePlacement);
    let referenceTimer;
    const searchReferences = () => {
      clearTimeout(referenceTimer);
      referenceTimer = setTimeout(() => updateReferences(form.elements.referenceSearch.value), 200);
    };
    form.elements.referenceSearch.addEventListener('input', searchReferences);
    form.addEventListener('submit', (event) => { event.preventDefault(); mutateTaskForm(task, form); });
    form.querySelector('.cancel-task-form').addEventListener('click', () => task ? renderTaskDetail(task) : clearTaskDetail('Workspace tasks', 'Select a task to inspect its fields and dependencies.'));
    // A newly opened form is its own pushed detail on narrow screens.
    state.detailForms.tasks = true;
    form.elements.title.focus();
    syncDetail();
  }

  function formDate(value) {
    return value ? new Date(value).toISOString() : null;
  }

  async function mutateTaskForm(task, form) {
    form.querySelectorAll('.field-error').forEach((field) => { field.textContent = ''; });
    form.querySelector('.form-error').textContent = '';
    if (!form.elements.title.value.trim()) {
      form.querySelector('[data-field="title"]').textContent = 'Title is required.';
      return;
    }
    if (form.elements.recur.value && !form.elements.due.value) {
      form.querySelector('[data-field="recur"]').textContent = 'Recurring tasks require a due date.';
      return;
    }
    const document = state.tasks.documents.find((item) => item.id === (task?.documentId || form.elements.document.value));
    if (!document || state.pendingTask) return;
    const identity = (key) => { const candidate = taskByKey(state.tasks, key); return candidate ? taskIdentity(candidate) : null; };
    const fields = {
      title: form.elements.title.value.trim(), created: formDate(form.elements.created.value),
      due: formDate(form.elements.due.value), wait: formDate(form.elements.wait.value),
      recur: form.elements.recur.value || null,
      prev: identity(form.elements.prev.value),
      depends: Array.from(form.elements.depends.selectedOptions).map((option) => identity(option.value)).filter(Boolean),
      priority: form.elements.priority.value === '' ? null : Number(form.elements.priority.value),
    };
    const parent = identity(form.elements.parent.value);
    const after = identity(form.elements.after.value);
    const changedPlacement = !task
      || form.elements.parent.value !== (form.dataset.originalParent || '')
      || form.elements.after.value !== (form.dataset.originalAfter || '');
    const placement = changedPlacement && task?.locator.kind !== 'document' ? { parent: parent?.locator || null, after: after?.locator || null } : null;
    const action = task ? 'update' : 'create';
    state.pendingTask = task?.key || 'create';
    beginMutation(state.workspaceRevision);
    form.querySelectorAll('button, input, select').forEach((control) => { control.disabled = true; });
    try {
      const response = await fetch(`${config.taskActionBase}${encodeURIComponent(document.id)}/${action}`, {
        method: 'POST', headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ revision: task?.revision || document.revision, locator: task?.locator || null, task: fields, placement }),
      });
      const body = await response.text();
      if (!response.ok) throw new Error(body || `HTTP ${response.status}`);
      observeMutationResponse(response);
      await loadTasks();
      if (!state.selectedTask) clearTaskDetail(`Task ${action}d`, 'Select a task from the list to continue.');
      notify(`Task ${action}d.`);
    } catch (error) {
      await loadTasks();
      const latest = task ? taskByKey(state.tasks, task.key) : null;
      if (task && (!latest || latest.key !== state.selectedTask)) { notify(String(error), true); return; }
      await renderTaskForm(latest);
      const activeForm = taskPanel.querySelector('.task-form');
      const message = String(error);
      const field = message.includes('RFC 3339') ? 'due'
        : (message.includes('recur') ? 'recur'
          : (message.includes('reference') || message.includes('cycle') ? 'depends'
            : (message.includes('parent') || message.includes('position') ? 'document' : null)));
      (field ? activeForm.querySelector(`[data-field="${field}"]`) : activeForm.querySelector('.form-error')).textContent = message;
      notify(String(error), true);
    } finally {
      state.pendingTask = null;
      endMutation(state.workspaceRevision);
      void flushWorkspaceRevision();
      if (form.isConnected) {
        form.querySelectorAll('button, input, select').forEach((control) => { control.disabled = false; });
      } else {
        const selected = taskByKey(state.tasks, state.selectedTask);
        if (selected) renderTaskDetail(selected);
      }
    }
  }

  async function updateTask(task, action) {
    const verb = action === 'complete' ? 'Complete' : 'Cancel';
    if (state.pendingTask) return;
    const url = `${config.taskActionBase}${encodeURIComponent(task.documentId)}/${action}`;
    state.pendingTask = task.key;
    beginMutation(state.workspaceRevision);
    renderTaskDetail(task);
    try {
      const response = await fetch(url, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ revision: task.revision, locator: task.locator }),
      });
      const body = await response.text();
      if (!response.ok) throw new Error(body || `HTTP ${response.status}`);
      observeMutationResponse(response);
      const result = body ? JSON.parse(body) : {};
      await loadTasks(result.generatedTask ? { from: task.key, to: result.generatedTask } : null);
      notify(`${verb}d task.`);
    } catch (error) {
      await loadTasks();
      notify(String(error), true);
    } finally {
      state.pendingTask = null;
      endMutation(state.workspaceRevision);
      void flushWorkspaceRevision();
      const selected = taskByKey(state.tasks, state.selectedTask);
      if (selected) renderTaskDetail(selected);
    }
  }

  search.addEventListener('input', () => {
    state.query.graph = search.value;
    updateUrl();
    clearTimeout(state.searchTimer);
    state.searchTimer = setTimeout(loadGraph, 140);
  });
  taskSearch.addEventListener('input', () => {
    state.query.tasks = taskSearch.value;
    updateUrl();
    clearTimeout(state.searchTimer);
    state.searchTimer = setTimeout(loadTasks, 140);
  });
  graphViewButton.addEventListener('click', () => showView('graph', { historyMode: 'push' }));
  tasksViewButton.addEventListener('click', () => showView('tasks', { historyMode: 'push' }));
  newTaskButton.addEventListener('click', () => renderTaskForm());
  agendaViewButton.addEventListener('click', () => showView('agenda', { historyMode: 'push' }));
  agendaNowButton.addEventListener('click', () => {
    loadEvents().then(() => scrollAgendaToNow('smooth'));
  });
  edgeOptions.querySelectorAll('input[value]').forEach((input) => input.addEventListener('change', () => {
    updateUrl();
    loadGraph();
  }));
  document.querySelectorAll('.filters').forEach((container) => {
    const view = container.classList.contains('graph-filters') ? 'graph' : 'tasks';
    const menu = container.querySelector('.preset-menu');
    container.querySelector('.preset-add').addEventListener('click', () => { menu.hidden = !menu.hidden; });
    const sort = container.querySelector('.query-sort');
    if (sort) sort.addEventListener('change', (event) => {
      state.sort[view] = [event.target.value];
      state.sortsSpecified[view] = true;
      updateUrl(); runViewQuery(view);
    });
    container.querySelector('.search-toggle')?.addEventListener('click', () => {
      const open = !container.classList.contains('searching');
      container.classList.toggle('searching', open);
      container.querySelector('.search-toggle').setAttribute('aria-expanded', String(open));
      if (open) container.querySelector('.fuzzy-clause input')?.focus();
    });
    container.querySelector('.filters-toggle')?.addEventListener('click', openSheet);
  });
  shellMore.addEventListener('click', () => { if (shellMenu.hidden) openShellMenu(); else closeShellMenu(); });
  shellMenu.addEventListener('click', (event) => { if (event.target.closest('button')) closeShellMenu(); });
  sheetClose.addEventListener('click', closeSheet);
  scrim.addEventListener('click', () => {
    if (!sheet.hidden) return closeSheet();
    if (!shellMenu.hidden) return closeShellMenu();
  });
  detailBack.addEventListener('click', () => {
    if (history.state && history.state.detail) history.back();
    else closeDetail();
  });
  newEventFab.addEventListener('click', () => { closeDetail(); renderNewEventPrompt(); renderEventForm(); });
  window.addEventListener('keydown', (event) => {
    if (event.key !== 'Escape') return;
    if (!sheet.hidden) closeSheet();
    else if (!shellMenu.hidden) closeShellMenu();
  });
  const onNarrowChange = () => syncShell();
  if (narrowQuery.addEventListener) narrowQuery.addEventListener('change', onNarrowChange);
  else narrowQuery.addListener(onNarrowChange);
  document.querySelector('.task-sort-add').addEventListener('change', (event) => {
    if (event.target.value) changeTaskSort(addSortKey(state.sort.tasks, event.target.value));
    event.target.value = '';
  });
  document.querySelector('.task-sort-reset').addEventListener('click', () => changeTaskSort(['priority']));
  allLabels.addEventListener('change', refreshStyles);
  depth.addEventListener('change', () => { updateUrl(); loadGraph(); });
  direction.addEventListener('change', () => { updateUrl(); loadGraph(); });
  globalMode.addEventListener('click', () => setLocal(false));
  localMode.addEventListener('click', () => setLocal(true));
  document.getElementById('fit').addEventListener('click', fitVisibleGraph);
  document.addEventListener('click', (event) => {
    if (event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
    const link = event.target.closest('.node-detail a[data-plumb-document]');
    if (!link || link.download || (link.target && link.target !== '_self')) return;
    event.preventDefault();
    showView('graph', { historyMode: 'push', load: false });
    selectDocument(link.dataset.plumbDocument, new URL(link.href, location.href).hash, state.narrow ? 'push' : 'replace');
  });

  if (config.eventsUrl && window.EventSource) {
    const events = new EventSource(config.eventsUrl);
    events.addEventListener('workspace', workspaceChanged);
  }
  // Focus ages tick in place; nothing is written to any document.
  setInterval(() => {
    if (state.view === 'tasks' || state.view === 'graph') updateFocusDurations();
  }, 30000);
  window.addEventListener('popstate', () => {
    readUrlState();
    showView(state.view, { load: true });
  });

  readUrlState();
  syncShell();
  loadPresetRegistry().then(() => {
    showView(state.view, { load: false });
    const initialLoad = runViewQuery(state.view);
    if (state.view === 'graph' && (state.selectedGraph || state.current)) {
      initialLoad.then(() => {
        const id = state.selectedGraph || state.current;
        const node = state.renderedNodes.find((candidate) => candidate.id === id);
        if (node) selectNode(node);
      });
    } else if (state.view === 'tasks' && state.selectedTask) {
      initialLoad.then(() => {
        const selected = taskByKey(state.tasks, state.selectedTask);
        if (selected && revealTask(state.collapsed, state.tasks.tasks, selected)) renderTasks();
      });
    }
  }).catch((error) => notify(`Cannot load query presets: ${error}`, true));
})();
