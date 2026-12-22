---
section: Changed
---

- After an update, new Home sessions start in chat, also when `harness.select` names a Ratio
  profile. Running `/mode code` starts the chosen profile again. In other environments with no
  `harness.select`, sessions now run `std:default` instead of the native loop. (#797)
