# ONB-02: Set up a model and run the first session

Persona: first-time user with either a folder of GGUF models, a Hugging Face wish, or an API key (OpenRouter-style). Mouse and keyboard.
Goal: get one usable model and send the first message to an agent.
Entry state: F-FRESH connected (ONB-01 done). No default model, no endpoints, local models off.
Preconditions: for the endpoint path an OpenAI-compatible URL and a throwaway key (use the e2e fake daemon or a local llama.cpp server; never a real key in a recorded walk). For the folder path a folder with at least one `.gguf`.
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Start a session | In the Projects panel click "New session" (or Ctrl+K -> "New session") | The New session view: heading "New session", "In **Home**", message box (aria "First message") with placeholder "What should the agent do? (Enter starts the session)", footer selects Environment, Model, Profile |
| 2 | Understand what is missing | Read the view | Card "Set up a model": "Sessions need a model. Use models you already have, download one, or connect an API." with three actions: "Add folder", "Download", "Connect". The house-model card "Imperium's own models" may show above it (see ONB-02 edge) |
| 3a | Use my own models | Click "Add folder" | A native folder picker opens (browser preview: a text prompt for an absolute path). Choose the models folder. The model lists refresh; the card disappears once a local model is usable; Model select shows the models |
| 3b | Download one | Click "Download" | The model dialog opens on Local models with the Hugging Face form (see MOD-01) |
| 3c | Connect an API | Click "Connect" | Form "Connect an API endpoint": Name (placeholder openrouter), Base URL (<https://openrouter.ai/api/v1>), API key ("kept in the system keychain"), Model (optional, openai/gpt-4.1-mini). Note "With a model, it becomes the default for new sessions." Fill and submit |
| 4 | Pick the model | Open the Model select | The new model is listed (favourites first); choose it (or it is already the default) |
| 5 | Send the first message | Type "Say hello" in "First message", press Enter (or click "Start session") | The session opens in the Session panel; the user message shows; status badge changes Working then Idle; an assistant reply streams in |
| 6 | Check persistence | Reload/restart the app | The session is under its project in the Projects panel; the default model persists (Settings -> Models "Default model") |

Success criteria

- A session exists with the chosen model shown in its footer model select; one assistant reply is visible; the endpoint key is not shown anywhere in plain text afterward.
- After restart: session listed, model set, "Set up a model" card gone.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 2 | Local models are off (`models.local.enabled` false) | "Add folder" and "Download" are disabled, each with "Turn on local models first" in words under it; "Connect" stays usable; the Models panel's "Local models" summary shows the badge "off" and the button "Open Local models"; Local models has switch "Enabled: local models" |
| 2 | Imperium Core is not connected | All three actions are disabled, each with "Imperium Core is not connected" under it |
| 3a | Folder has no models | Empty row in Local models: "No models in <folder> yet" with body "GGUF files and Hugging Face folders are recognised." |
| 3c | Empty name/URL, bad URL, daemon rejects | Inline error notice in the form; nothing saved; fields keep their values |
| 3c | Keychain unavailable (Linux without Secret Service) | Falls back to the encrypted file; walker confirms no error |
| 5 | No model chosen | The Start button still works only when no blocker; with no model the option "No model - Pick one later; messages wait until then" starts a session whose status badge reads "Needs a model" and whose banner says "This session has no model yet..." |
| 5 | Default model is switched off | Under Model select: "Your default model is off; pick one." |
| 5 | Offline | Start button disabled, tooltip "Not connected to imperium-core" |
| House model card | Not yet available | Card text "Not yet available: still in training"; "Dismiss the model suggestion" hides it for good (`houseModelsDismissed`) |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1 | Message box is focused on open | "First message" edit | Placeholder 4.5:1 | Autofocus in message box |
| 3c | All fields reachable by Tab; Enter submits | Labels Name, Base URL, API key, Model read; dialog "Connect an API endpoint" | Form labels 4.5:1 | Focus moves into the form, returns to "Connect" on cancel |
| 4 | Model select opens with Enter/Space, arrows choose, Esc closes | "Model" combobox, selected value | Dropdown items 4.5:1 | Returns to the select |

Variants

- Narrow (560x800): footer selects wrap; setup card stacks.
- Dark/light; reduced transparency; Interface scale 150%.

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-22 UIX/5: a setup action that cannot run says why in words under its button (and as its description), not in a native title; the edge rows for local models off and for a lost connection follow that. Not yet walked.
