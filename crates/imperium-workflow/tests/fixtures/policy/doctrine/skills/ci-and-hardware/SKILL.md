---
name: ci-and-hardware
description: Running a project's CI checks locally before pushing, parallel CI with several writers, and heavy tests on shared hardware with the hardware lock.
---

# CI and shared hardware

## CI-first checks

- When the project's CI runs a check, do not run that check locally.

## Parallel CI

- Each writer pushes its own branch and reads its own run.

## Shared hardware tests

- Lock shared hardware before long or heavy runs.
