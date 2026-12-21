---
name: pdf-forms
description: >-
  Fill in, read and merge PDF forms. Use when the user mentions a PDF form,
  a fillable field or merging PDFs.
when_to_use: |
  A .pdf file is attached or named.
license: Complete terms in LICENSE.txt
compatibility: Needs python3 with pypdf
version: 1.2.0
metadata:
  author: example
  category: documents
allowed-tools:
  - Read
  - Bash(python3:*)
  - Write
---

# PDF forms

Read ${CLAUDE_SKILL_DIR}/references/forms.md before filling a form, then run
`python3 ${CLAUDE_SKILL_DIR}/scripts/fill.py` with the field values.

The plugin lives at ${CLAUDE_PLUGIN_ROOT}.
