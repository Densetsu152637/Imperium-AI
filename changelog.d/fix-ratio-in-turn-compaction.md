---
section: Fixed
---

- A turn that fills the model's context window no longer ends with an error: inside a Ratio turn, the older messages of the main conversation, and of a program's own, are summarised for the model when they no longer fit, and the user's requests, the paths of the files read and changed and the app's notices stay word for word. The stored conversation, its marks and its rollbacks are unchanged; the summary counts against the budgets and keeps the secrecy labels of what it stands for (#742).
