import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

import { App } from "./App.tsx";
import { native } from "./bridge/native.ts";
import { followSystemTheme } from "./theme.ts";
import "./app.css";

followSystemTheme(document.documentElement);
createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App native={native} />
  </StrictMode>,
);
