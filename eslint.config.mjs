// Paradigm lint: a small rule set that enforces the functional-style rules and nothing else.
// Formatting is not linted. Scope: every TypeScript and JavaScript package, app, mod and script.
// Run with `pnpm lint` (scripts/check-web.sh runs it in the CI `web` job).
import functional from "eslint-plugin-functional";
import reactHooks from "eslint-plugin-react-hooks";
import tseslint from "typescript-eslint";

export default tseslint.config(
  {
    ignores: [
      "**/node_modules/**",
      "**/dist/**",
      "**/target/**",
      "**/playwright-report/**",
      "**/test-results/**",
      "**/*.d.ts",
      "apps/desktop/src-tauri/**",
      "crates/**",
    ],
  },
  {
    files: ["**/*.{ts,tsx,js,jsx,mjs,cjs}"],
    languageOptions: { parser: tseslint.parser },
    // Registered only so the existing `eslint-disable react-hooks/exhaustive-deps` comments
    // resolve; none of its rules is enabled here.
    plugins: { functional, "react-hooks": reactHooks },
    linterOptions: { reportUnusedDisableDirectives: "off" },
    rules: {
      "prefer-const": "error",
      "no-var": "error",
      // Parameters are not reassigned, and their properties are not mutated, except the values
      // the platform hands a callback to act on: DOM events and their targets, React refs and
      // canvas contexts.
      "no-param-reassign": [
        "error",
        { props: true, ignorePropertyModificationsForRegex: ["^(event|ctx|target)$", "Ref$"] },
      ],
      "array-callback-return": "error",
      // `let` stays legal inside a function (contained local mutation); a module-level `let`
      // is hidden shared mutable state.
      "functional/no-let": ["error", { allowInFunctions: true }],
    },
  },
  {
    // Test doubles and fixtures are built up by mutating the fake they are handed.
    files: ["**/test/**", "**/e2e/**"],
    rules: { "no-param-reassign": ["error", { props: false }] },
  },
  {
    // The nursery mod keeps its state in long-lived objects that its view and panels wire up and
    // update in place (the Nursery, each pet's arbiter state, one DOM cell per pet), as its
    // header comments describe. Rewriting that as copy-on-write would change a ported, tested
    // state machine and its per-frame DOM work for no gain.
    files: ["mods/imperium-nursery/src/**"],
    rules: { "no-param-reassign": ["error", { props: false }] },
  },
  {
    // TODO(paradigm): App.tsx still holds one module-level `let` (the environments migration
    // promise). Open pull requests are editing the file, so it is turned into explicit state after
    // they merge; delete this block then.
    files: ["apps/desktop/src/App.tsx"],
    rules: { "functional/no-let": "off" },
  },
);
