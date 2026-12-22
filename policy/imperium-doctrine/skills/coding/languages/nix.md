# Language guide: Nix

Role: shared. Lane: core. Load when: writing or reviewing Nix expressions, flakes, NixOS modules or Home Manager configuration.

## Paradigm

- Lazy, pure functional configuration: derivations and modules are values produced by functions; reproducibility comes from pinned inputs.

## Conventions

- Format with nixfmt (the official formatter); lint with statix and remove dead code with deadnix.
- Flakes (or another pinning method) with a committed lock file; no unpinned `fetchTarball` or channels in reproducible builds.
- `callPackage` style package functions that take dependencies as arguments; overlays for modifications.
- Avoid top-level `with pkgs;` in large expressions, because it hides where names come from; use `inherit` or explicit references.
- NixOS modules: options with types and descriptions, `lib.mkIf` and `lib.mkMerge` for conditional configuration, `lib.mkDefault` for overridable defaults.

## Safety

- Secrets written into derivations land in the world-readable Nix store; use a secrets tool (agenix, sops-nix) that decrypts at activation.
- Fixed-output derivations must carry correct hashes; never disable sandboxing to make a build pass.

## Performance

- Prefer filtered sources (`lib.fileset` or `lib.cleanSource`) over whole-directory sources, because unrelated file changes otherwise trigger rebuilds.
- Prefer separate derivations for dependencies and the application (for example language-specific dependency builders), because code changes then do not rebuild dependencies.
- Prefer avoiding import from derivation (IFD), because it blocks evaluation on builds and defeats parallel evaluation.
- Prefer a binary cache (a substituter or Cachix) in CI and for teams, because cached builds are downloaded instead of rebuilt.
- Prefer measuring evaluation cost (`NIX_SHOW_STATS=1`) when evaluation is slow, and avoid repeated `import nixpkgs` instances.

## Workloads

- Development shells: `devShells` with `nix develop` and nix-direnv for cached environments.
- Containers: `dockerTools` images built from Nix closures, kept small by limiting runtime dependencies.

## Tooling

- `nixfmt --check` (on the changed files), `statix check`, `deadnix --fail`
- `nix flake check`
- Diagnostics: `nix-tree` or `nix path-info -rS` for closure size
