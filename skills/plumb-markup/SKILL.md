---
name: plumb-markup
description: Write, edit, review, or convert strict plumb (.plumb) documents using the released core syntax and official semantic profile. Use for plumb blocks, inline elements, direct children, raw content, headings, lists, definitions, metadata, links, images, file attachments, citations, quotes, inline styles, tasks, events, anchors, references, or documents consumed by the plumb toolchain.
---

# Plumb Markup

Treat `.plumb` as strict plumb, not Markdown or Djot. A special spelling that
starts parsing must be complete and valid; never rely on fallback to literal
text.

## Workflow

1. Read `references/core-syntax.md` completely before changing plumb source.
2. Read `references/standard-semantics.md` completely when standard semantic
   structures are involved.
3. Preserve nearby indentation, direct declarations, ids, raw bytes, and
   reference spelling unless the requested change requires modifying them.
4. Validate edited documents with repository checks or `plumb export FILE`.
5. Use `plumb-edit` owned mutations in the plumb repository; do not construct
   authoritative replacement syntax in adapters.

Inside the repository, `docs/reference/core-syntax.plumb`,
`docs/reference/standard-semantics.plumb`, and
`docs/reference/diagnostics.plumb` override this portable projection.

## Core Rules

- A nonblank physical line starts one block, except that an immediately
  indented plain line with no intervening blank continues the preceding parsed
  owner's inline content. A blank ends continuation; a following indented plain
  line is an anonymous child. Anonymous and marked parsed blocks may own children.
- A marked block starts with backtick plus a nonempty marker. A block marker is
  followed by ASCII space or line ending. A marker immediately followed by `{`
  or an inline quote envelope belongs to an inline owner instead.
- Inline content losslessly preserves Text, ASCII SpaceRun, continuation
  SoftBreak, Group, and Verbatim elements. Each Text/Group/Verbatim is one
  positional element; whitespace elements occupy no positional index. Direct
  adjacency never merges elements. Write `{}` for an explicit empty element.
- Formatting existing valid blocks preserves inline source spelling, including
  inter-element SpaceRun widths, escapes, verbatim delimiters,
  and continuation wrapping. It canonicalizes continuation structural
  indentation and removes line-end padding and parsed group boundary ASCII spaces
  recursively. Whitespace-only groups become `{}`; verbatim payloads stay intact.
- `{content}` is one anonymous group in its parent. `` `kind{content} `` is a
  marked group. Groups recurse and stay on one physical line.
- Use `` `` `` for a literal backtick, `` `{ `` for a literal opening brace,
  and `` `} `` for a literal closing brace. Brackets and pipe are ordinary text.
- Compact inline raw is `` `"raw" `` or `` `kind"raw" ``. Empty compact raw is
  valid. Payloads containing quotes or beginning with `{` use the strengthened
  form `` `"{raw "content"}" ``; increase the opening/closing quote run when
  the payload contains a closing-like sequence.
- Anonymous and marked block raw open with an own-line `` `" `` or
  `` `kind" ``. Every payload line carries one additional structural ASCII
  space, which is stripped; all following bytes are raw. A blank line without
  the full margin is preserved verbatim when the immediately following line
  has the margin; a final blank needs the margin to belong to raw payload.
  There is no closing fence and no raw tail.
- The document is an implicit root owner. Direct top-level `=` blocks are
  metadata. Direct `@`, `+`, and `=` children project as id, facet, and property
  declarations under the official profile; core keeps them as generic owners.
- For leaf `=`/`:` blocks, the first positional element is the key/term and
  remaining elements form the value/body. With structural children, the complete head is the
  key/term and children form the value/body.
- The toolchain accepts only the released current syntax. It does not detect or
  convert historical syntax epochs.

## Standard Spelling

```plumb
`= title Example
`= tags
 `- guide

`# Heading
 `@ intro

`- List item
`. Ordered item

`- Implement parser
 `@ write-parser
 `+ task
 `= created 2026-09-02T09:00:00+08:00

`- 14:00--15:00 Parser review
 `+ event
 `= date 2026-09-02
 `= timezone +08:00

`: Term Inline definition body.

`: {Term with spaces}
 Definition body.

`|
 `- name    age
  `+ header
 `- {Alice Smith}    10

See `->{guide guide.plumb#intro}, `->"guide.plumb#intro", and `cite{smith2004}.
Use `->{status static/status.png `+{embed}} for an image.
Use `->{Demo static/demo.mp4 `+{embed}} for embedded video.
Use `->{Download static/manual.pdf} for an ordinary attachment.

Use `*{emphasis}, `!{strong}, `=={mark}, `~{strikeout}, `^{superscript}, and `_{subscript}.
Inline `$"x^2" math.

`rust"
 fn main() {}
```

Use `-` and `.` for items (`#` is a section item). Direct leaf `+ section` turns an item
into a heading with an indented body; `+ task` and `+ event` add orthogonal facets.
A single `#` is the preferred section shorthand; `##` and other multi-hash
markers remain generic owners. Section ancestors determine level.
Letter prefixes such as `t`/`task` and `e`/`event` offer no legacy construct
completion. Use `->` as the sole Link kind: one element derives its label from
the target; with two or more elements, the first is the explicit label and all
remaining elements form the target. Marked verbatim `` `->"target" `` is the
compact derived-label spelling.

`()` is the transparent block/inline container. Inline ownership is written as
`` `(){container `+{notice}} ``. A standard same-file Link is
`` `->{same-file target #intro} ``. `$` on inline or block verbatim is TeX math.
The six standard inline styles are whole-content containers: they accept zero
or more visible elements, including spaces and nested styles, while direct
declarations remain attributes.

`|` owns direct `-` rows. Nonempty row-head positional elements are compact cells; an empty
row uses direct non-declaration block children as expanded cells. Direct
`+ header` marks leading header rows or expanded row-header cells.

Document and parsed-block `tags` properties classify only their declaring owner.
Inline positional elements each form one label (group multiword labels); direct leaf `-` children each contribute their whole plain content. The same value splitting applies to event-category; tags never
inherit. `plumb tag` queries owners or vocabulary. See the semantic reference.
