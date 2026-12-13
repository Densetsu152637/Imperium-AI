// The presentational pieces the desktop and phone apps share. They take data and callbacks only: no
// settings, command registry or daemon access, so each app supplies those as props. The tokens and
// the command palette's rules are `styles/tokens.css` and `styles/palette.css` (package exports).

export { ApprovalCard } from "./components/ApprovalCard.tsx";
export { Badge, type BadgeTone } from "./components/Badge.tsx";
export { EmptyState } from "./components/EmptyState.tsx";
export { Markdown, type MarkdownComponents } from "./components/Markdown.tsx";
export { Notice, type NoticeTone } from "./components/Notice.tsx";
export { ThinkingBlock } from "./components/ThinkingBlock.tsx";
export { ToolCall } from "./components/ToolCall.tsx";
export { ToolGroup } from "./components/ToolGroup.tsx";
export { ToolState } from "./components/ToolState.tsx";
export { WaitLine, type WaitHandlers, type WaitLineProps } from "./components/WaitLine.tsx";
