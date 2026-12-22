# Failure catalog entry

Role: root. Lane: core. Load when: writing or updating a failure-catalog entry.

This file owns failure-entry fields. Use them under [catalog maintenance](../learning/README.md#maintaining-lessons).

```text
ID; short title; status: candidate | verified | superseded
Source: lesson candidate (task_id, agent_id, ts) or review finding, if any:
Applies to: task type, relevant tools/environment/versions, matching symptoms:
Does not apply to / invalidation conditions:
Observed symptom and impact:
Evidence: source/artifact/revision and locator; observation date:
Cause: confirmed or hypothesis, with supporting evidence:
Failed approaches and why they did not help:
Smallest successful correction, or proposed correction if unverified:
Verification procedure and actual result/revision, or unverified:
Recurrence/evidence links; last verified date; maintainer/owner:
Supersedes / superseded by, if applicable:
```
