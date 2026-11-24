# Standard Semantics

Core keeps marker spellings generic. This file defines the official profile.

## Headings and Anchors

A single `#` is section shorthand, equivalent to a `-` or `.` item
with a direct leaf `+ section` facet.
Its complete head is the heading; its indented non-declaration children are the body.
Level is one plus the number of section ancestors, with no six-level limit.
Ordinary containers do not increase the level. Sections interrupt ordinary list groups
and export a Header plus body without a bullet. Multi-hash markers such as `##` are generic owners.
Section is orthogonal to task/event facets. Table structural rows/cells are excluded.

```plumb
`# Introduction
 `@ intro

 Body.

 `# Details

  Nested body.
```

No implicit anchor is generated from a title. Add direct `@` for an explicit target.
Pandoc import rejects heading levels that cannot be expressed by section ancestry.

## Lists and Definitions

An item is a `-`, `.`, or `#` owner in body position: not a property value
item and not a table row or cell. `-` and `.` are bullet and ordered items.
Adjacent non-section items with the same marker form one list, whose members
are list items; nested items form nested lists.

```plumb
`- First
`- Second
 `- Nested

`. First
`. Second
```

`:` is a definition entry. Without structural children, its first positional
element is the term and all remaining head elements form the inline body. Group a multi-element term.
With children, the complete head is the term and children are the block body.

```plumb
`: Term Inline body.
`: {Term with spaces} Another inline body.

`: Term with spaces
 Definition body.
```

## Metadata and Direct Declarations

Direct top-level `=` blocks are document metadata. Document identity comes
from workspace-relative path, so top-level `@` is unsupported. Direct leaf `+`
declarations preserve document facets with one nonempty plain name; unknown
facets are opaque and do not render as body content.

```plumb
`= title Document title
`= created 2026-09-02T09:00:00+08:00
`= tags
 `- plumb
 `- notes
`= author
 `= name Alice
```

A leaf property uses its first positional element as key and all remaining head elements as
value. Group a key containing spaces. With children, the complete head is the
key and children form a null, scalar, `+` sequence, nested `=` map, or one
verbatim value. Metadata `+` is non-rendered sequence data; `-` value items
remain a rendered list. Root `tags` is an explicit exception: it uses direct leaf
`-` value items, never `+` sequence members.

Under an ordinary marked block or inline group, direct `@`, `+`, and `=` owners
project as id, facet, and property declarations. They stay source ordered and
may interleave with ordinary children/content. Semantic positional views skip
recognized direct declarations; unknown marked owners remain visible content.

When writing declarations, use authoring order: on a non-document owner the id
comes right after the head, then facets, then properties; at the document root
properties come first and facets last. Parsing accepts any order. When adding a
declaration, insert it before the first later-ranked declaration and never move
existing ones, even when they are out of order.

## Links

`->` is the sole Link inline kind. With one non-declaration element, its rich
source is the derived label and its recursive string value is the target. With
two or more elements, the first is an explicit label and all remaining elements
stringify to one target, preserving whitespace and direct adjacency.

```plumb
`->{guide.plumb}
`->{`!{guide.plumb}}
`->{same-file target #intro}
`->{guide Project Guide.plumb}
`->{{other document} guide.plumb}
`->{{cross-file target} guide.plumb#intro `@{cross-file}}
`->{{Project guide} `"Project Guide.plumb"}
```

The target is omitted from containing plain-text projections. A target with a
scheme or `//` is external; other targets are raw relative filesystem paths.
`#` separates an explicit anchor.

Marked verbatim is the compact derived-label Link spelling:

```plumb
`->"https://example.test/a%20b"
`->"guide.plumb#intro"
`->"../assets/manual draft.pdf"
```

## Embedded Links

Only parsed `->` links accept the `embed` facet. Other groups receive
`resource.invalid-owner`. The first/rest binding is the same as ordinary links:
one element derives its label; otherwise the first element is the label.

```plumb
`->{{status icon} static/status.png `+{embed}}
`->{{Demo video} static/demo.mp4 `+{embed}}
`->{Podcast https://example.test/stream `+{embed} `={type audio/ogg}}
`->{{} static/decorative.png `+{embed}}
`->{{Download report} reports/final.pdf}
```

Explicit `type` (MIME) takes precedence over case-insensitive path extension
inference. URL query/fragment do not participate. Unknown explicit type falls
back to a link without extension inference. Classification never reads files
or fetches URLs. Images export as Pandoc Image; other embeds export as Link.
Both preserve `data-plumb-facet=embed` and the original explicit type on round
trip. Web supports image/video/audio with link fallback. All embeds are excluded
from document graph edges. Plain downloads need only an ordinary link.
Neither `img`/`file` markers nor facets select resource semantics, and `src` is
not a target property.

## Citations

The initial citation profile accepts one plain id:

```plumb
See `cite{smith2004}.
```

Declare CSL JSON bibliography paths in metadata:

```plumb
`= bibliography
 `+ static/library.json
```

Clusters, locators, affixes, and alternate citation modes are not defined.

## Quotes and Inline Styles

`>` is block quote. Its head is the opening paragraph and body children are
subsequent quote blocks.

```plumb
`> Opening quote.
 Second paragraph.
 `> Nested quote.
```

The six standard inline styles are:

```plumb
`*{emphasis}
`!{strong content with spaces}
`!{prefix`*{nested}suffix}
`=={mark}
`~{strikeout}
`^{superscript}
`_{subscript}
`!{}
```

Each is a content container and accepts zero or more visible elements. Direct
declarations become attributes rather than visible style content. Multiple
elements inside a style need no anonymous group.

## Tasks

A root `+ task` facet makes the document itself a task. Its title is document
metadata `title` (fallback: filename), and its body is the details. Top-level
item tasks become children without inheriting closure, focus, or dependencies.
Document tasks have path identity, no root anchor, and do not support `recur`.
Removing the facet preserves properties, focus history, body, and children.

```plumb
`= title Release plan
`+ task
`= depends
 `+ Project Plan.plumb
 `+ other.plumb#review

Release details.
```

A path without a fragment refers only to a document task; `path.plumb#id`
refers to an item task. Paths are relative to the referring file. For multiple
references use separate groups or direct `+` sequence items, preserving spaces
inside each path. `prev` accepts one scalar reference.

An item (including a `#` section) becomes a task through direct leaf `+ task`:

```plumb
`- Implement parser
 `@ write-parser
 `+ task
 `= created 2026-09-02T09:00:00+08:00
 `= due 2026-09-03T09:00:00+08:00
 `= depends #design Project Plan.plumb#review
```

The complete item head is title and body children are details. Defined fields
include `created`, `due`, `wait`, `done`, `canceled`, `recur`, `prev`,
`priority`, `depends`, and `focused`. Datetimes are RFC 3339. State is derived as ready,
waiting, blocked, done, canceled, or conflicted; no status field or checkbox
syntax exists. `task` as a block marker is generic.

Letter prefixes such as `t`/`task` and `e`/`event` offer no legacy construct
completion. Task/Event completion starts from list-marker context.

## Events

An item becomes an event through direct leaf `+ event`. The first head
positional element is schedule and all remaining head elements form title, so ordinary multiword
titles need no group.

```plumb
`- 14:00--15:00 Parser review
 `@ review
 `+ event
 `= date 2026-09-02
 `= timezone +08:00
 `= tasks #write-parser
```

Schedules accept a point, `START--END`, or a running `START--` interval; document/ancestor `date` and
`timezone` provide context. A valid `START--` always emits an `event.ongoing` warning,
even when its start is in the future; no clock is consulted. Open events are excluded
from duration accounting and timeline checks without making reports incomplete.
Supplying a valid end clears the warning and includes the event in those queries.
Task and event facets conflict on one item.

Events can inherit `event-category` values from directly linked items or whole plumb
documents (including ordinary documents). Reusable activities are ordinary anchored items, without an `activity`
property or facet. Explicit `tasks` takes precedence over title links; details and
nested inline links do not participate in accounting. Distinct targets split time
equally before event-category aggregation. Duplicate references count once. Missing
categories remain unclassified. Invalid times, titles, categories or accounting references
exclude the entire affected event from accounting, without redistributing its shares.
Syntax-invalid owners and descendants are excluded; valid siblings still contribute.
Source diagnostics explain exclusions without marking valid-event totals incomplete.
Pending analysis/indexing and genuine loading/query failures remain incomplete.
An event's own `event-category` takes precedence, followed by the nearest structural
ancestor declaration and then the document root default. Only when all are absent
does accounting use linked item categories. Indentation defines ancestry; a preceding
sibling heading does not supply defaults. Category lists replace rather than merge.
Invalid or empty declarations block fallback. Overrides do not change item shares.
Categories accept nonempty plain text, anonymous grouping and unmarked verbatim,
but not rich values or duplicate declarations. Inline classification values split by positional elements:
`= event-category {phd misc} daily` declares two categories; ungrouped inline words are separate values. Alternatively use direct leaf `-`
children under `= event-category`, one full plain value per item. Duplicate values count
once; each item share is divided equally among its categories.

`plumb check` and `plumb lsp` share workspace diagnostics. Optional event rules are disabled
by default. Enable them in the workspace root's `.plumb/config.toml`:

```toml
[diagnostics.event-category]
enabled = true

[diagnostics.event-timeline]
enabled = true
```

Each rule has only an `enabled` boolean. Repeated `--config KEY=VALUE` arguments override
file settings for this invocation, with the last value for a key winning:

```sh
plumb check --config diagnostics.event-category.enabled=true
plumb lsp --config diagnostics.event-category.enabled=true
```

Values use TOML syntax; unknown keys, invalid types and malformed configuration fail.
LSP reads each workspace root's configuration and reloads it on config file changes or
`workspace/didChangeConfiguration`. CLI overrides retain precedence after reload.
Open buffers override disk content; category inheritance and timeline diagnostics refresh
across files. Disabling a rule clears its diagnostics. Each workspace root has a separate
timeline, with nested roots owning their subtrees. Invalid startup configuration rejects
initialization; invalid runtime configuration clears that root's optional diagnostics and
reports an error until repaired. Optional LSP rule diagnostics have Warning severity;
CLI exit rules are unchanged. While indexing, LSP publishes current document-local
diagnostics, then replaces the list with merged workspace diagnostics after indexing.
Incomplete rules defer their conclusions silently; genuine I/O or query failures log
specific causes without popup notifications. A successful in-memory cache fallback
allows checks to proceed; file changes retry failed indexing. Background results are
revision-guarded; LSP publishes UTF-16 locations and cross-file related locations.

Category checking includes all events and every effective inherited accounting share,
including point events. There is no explicit-only mode.
Timeline checking finds internal gaps and overlaps across all workspace intervals,
from their earliest start to latest end, without an external time window or filter.
Points do not affect coverage or boundaries; empty sets and a single valid interval pass.
Open or invalid intervals are excluded without making the check incomplete; their
diagnostics remain visible. Timeline coverage is independent of category/reference validity.
Exit 0 means no base errors and
all enabled rules pass, 1 means errors or rule violations, and 2 means configuration,
loading or query failure/incompleteness. The old `event check-*` subcommands are removed.

`plumb event summary --from RFC3339 --to RFC3339` still clips events to a half-open
window and supports `--group-by category|item|task` and `--json`. Gaps and overlaps do
not fail a complete summary. Task focus history and note tags do not define event
accounting. Calendar `CATEGORIES` is only a set; use summary JSON for exact allocated totals.

## Tables

`|` owns direct `-` rows. Every direct row-head positional element is a compact cell;
one or more spaces are one separator, so explicit alignment padding does not
change arity. Group a multiword cell and use `{}` for an empty cell.

```plumb
`|
 `- name             age
  `+ header
 `- {Alice Smith}    10
 `- Bob              {}
```

An empty-head row uses direct non-declaration block children as expanded cells:

```plumb
`|
 `-
  `+ header
  name
  age
 `-
  {Alice Smith}
  10
```

Direct `+ header` marks leading header rows or expanded row-header cells.
Rows must have one effective column count. Rowspan, colspan, widths, alignment,
table foot, and complex grouping are unsupported.

## Math and Generic Export

`$` on inline or block verbatim is TeX math:

```plumb
Inline `$"x^2" math.

`$"
 E = mc^2
```

`()` is the transparent container and `>` is quote. Other generic marked
blocks export as Divs, marked groups as Spans, verbatim blocks as CodeBlocks,
and inline verbatim as Code. Export emits Pandoc JSON for piping to a Pandoc
writer; unsupported Pandoc import nodes are rejected rather than discarded.

The accounting declaration is `event-category`; a generic `category` property does not
participate. Whole-document links inherit root event-category; item links do not
fall back to their document. Ordinary documents do not become tasks. Summary report JSON fields are unchanged.

Editor event-category value completion reuses all valid category sets declared by workspace documents and items, including items without ids. Both scalar values and direct category value items support prefix completion; multiword values remain a single category.

## Owner Tags

Document roots and parsed blocks, including items, headings, tasks, events,
and anonymous blocks, can declare `tags`. Each inline positional element is one label; group multiword values.
Alternatively, direct leaf `-` children each contribute their complete plain content. Labels are case-sensitive, trimmed,
and deduplicated in first-occurrence order. Empty/rich values, malformed
sequences, or repeated `tags` properties invalidate that owner's whole set.

```plumb
`= tags journal
`- Fix folding
 `= tags
  `- neovim
  `- debugging
 `- Read help
```

Tags belong only to their declaring owner: `Read help` has no tags. Queries can
summarize a document or subtree while retaining the original owners. Tags do not
create task facets, event categories, reference edges, or implicit hierarchy.
`plumb tag --root DIR neovim` locates tagged owners;
`plumb tag --root DIR --document day.plumb --json` inspects document-local facts.
Inline owners and declaration payloads do not acquire owner-tag semantics.

Note/task/event CEL queries and Web graph/task filters expose `tags` as a list of
strings belonging directly to the queried owner. Documents use the same field;
a document task reads its root tags, while a block task/event reads only its own
tags. Missing or invalid tag sets yield `[]`, with existing diagnostics retained.
Use `tags.contains("project/xxx")` or `"project/xxx" in tags` for exact,
case-sensitive membership; `tags.exists(t, t.startsWith("project/"))` explicitly
matches a prefix. Tags never inherit from a document or ancestor.
