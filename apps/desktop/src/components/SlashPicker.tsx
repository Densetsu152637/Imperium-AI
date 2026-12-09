// The picker `/` opens at the start of the composer's message: the built-in commands and the
// session's skills whose names match what was typed. The composer's text field keeps focus and
// drives it (arrow keys, Enter or Tab, Esc), so this is a listbox the field points at with
// `aria-activedescendant`, like the `@` mention picker.

import { BookOpen, Play, Plug } from "lucide-react";

import type { SlashOption } from "../sessions/slash";

type Props = {
  id: string;
  options: SlashOption[];
  index: number;
  onChoose: (option: SlashOption) => void;
  onHover: (index: number) => void;
};

export const slashOptionId = (id: string, index: number) => `${id}-slash-${index}`;

export function SlashPicker({ id, options, index, onChoose, onHover }: Props) {
  return (
    <ul className="mention-picker" id={id} role="listbox" aria-label="Commands, skills and MCP prompts">
      {options.map((option, position) => (
        <li
          key={`${option.kind}:${option.name}`}
          id={slashOptionId(id, position)}
          role="option"
          aria-selected={position === index}
          className={`mention-option${position === index ? " active" : ""}`}
          title={option.description}
          // The field keeps focus: choosing on mouse-down stops it blurring first.
          onMouseDown={(event) => {
            event.preventDefault();
            onChoose(option);
          }}
          onMouseMove={() => position !== index && onHover(position)}
        >
          {option.kind === "skill" ? (
            <BookOpen aria-label="Skill" />
          ) : option.kind === "mcp-prompt" ? (
            <Plug aria-label="MCP prompt" />
          ) : (
            <Play aria-label="Command" />
          )}
          <span className="mention-name">
            /{option.name}
            {option.argumentHint && <span className="muted"> {option.argumentHint}</span>}
          </span>
          <span className="mention-folder muted">{option.description}</span>
        </li>
      ))}
    </ul>
  );
}
