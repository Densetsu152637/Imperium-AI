### Fixed

- The local model listing shows an unknown context as unknown instead of 4294967295, sizes no KV cache from that value, and reads a context length keyed under another architecture prefix (#639).
- A file name such as `UD-Q3_K_XL` is now the quantisation label, rather than the dominant base type in the file header (#639).
- A model card no longer reports log probabilities for an `ncm:` row (#639).
- The runtime status names the llama.cpp build the server reports, in the CLI and the desktop runtime row, not the pinned release (#640).

### Added

- When no default model is set and one has been found, the Local models page offers once to make it the default (#639).
