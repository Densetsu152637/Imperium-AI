---
section: Fixed
---

- After a conversation is shortened, a required workflow rule counts as loaded only when Imperium loaded it: text in a skill or project file that looks like the rule no longer stands in for it, and a rule that was dropped before a restart in the middle of a turn still holds the next write after it (#746).
- When a full context is shortened inside a Ratio turn and a required rule does not fit, writes and commands are held at once until the rule is loaded again. Before, they were held only from the next message on (#746).
- A review wake, a schedule's message or a message from another agent is no longer listed as your own words when a conversation is shortened, also after a restart. The agent still sees it, marked as a message from the app (#816).
