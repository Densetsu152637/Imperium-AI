---
section: Added
---

- A model whose name, metadata, repository or tags say its refusals were removed (abliterated,
  uncensored and the like) is marked "refusals removed" in the model browser, the Local models page
  and `list_local_models`, and never decides auto-mode permissions: the next eligible model does, or
  you are asked. To let one decide anyway, name it in "Auto-mode classifier without refusals"
  (Settings, Permissions) and say yes to the warning in the session. A downloaded model keeps what
  its Hugging Face tags said; when they cannot be read, it is treated as marked.
