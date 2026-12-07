---
name: docs
title: Docs, comments and messages people can use
when: READMEs, docs, guides, changelogs, code comments, commit and PR text, error messages.
personas: maintainer
---
# Docs

## Plan the page
- Who reads it and what they are trying to do. One job per page, one type: tutorial (learn by doing),
  how-to (do one task), reference (look something up), explanation (understand why).
- Title the page with the reader's question or task, not the feature name.

## Write
- Answer first, background after. A one-paragraph summary at the top of long pages.
- Plain words, active voice, "you". Sentences under ~20 words; paragraphs of 2-4 sentences.
- One term per thing; define it once, on first use. Spell out acronyms the first time.
- Concrete beats abstract: an example, a command, a number with its unit.
- Cut words that don't change what the reader does: easy, simple, just, simply, very, really, powerful,
  seamless. Replace vague amounts with numbers.
- No recap transitions ("In summary"), no rhetorical questions, no marketing voice.

## Structure
- Headings name tasks or answers; never a lone "Overview" or "Notes".
- Numbered steps, one action each; show the expected result after steps that can fail.
- Three or more parallel items become a list.
- A tutorial shows a working result within its first few steps; a how-to ends with how to verify and what
  to do if it fails.
- A README: what it is, install, a first working example, use and configuration, contributing, license.
- Reference: for each function or endpoint, parameters, return value, errors, an example. Every claim
  traceable to the code.

## Code samples
- Copy-pasteable, tested, with a language tag, short (under ~25 lines), placeholders that look like
  placeholders (`your_api_token`), never real secrets.

## Comments and messages
- Code comments say why, never what the code already says.
- Error messages: what happened, why if known, what to do next.
- Commit and PR text: why the change exists, then what it does.

## Keep it true
- Update docs in the same change as the code. Link to one source instead of copying text that will drift.
- Delete wrong docs rather than adding warnings to them.

## Memory
- The project's voice and terms (product names, spelling, words to avoid, heading case) are rules: record
  them when the user corrects your writing.
