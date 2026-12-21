// The pending comments on the assistant's replies, above the composer: numbered, each with the
// excerpt it is about and a button to remove it (sessions/comments.ts).

import { X } from "lucide-react";

import type { ReviewComment } from "../sessions/comments";
import { IconButton } from "./IconButton";

export function CommentList({ comments, onRemove }: { comments: readonly ReviewComment[]; onRemove: (id: number) => void }) {
  if (comments.length === 0) return null;
  return (
    <ol className="comment-list" aria-label="Pending comments">
      {comments.map((comment, index) => (
        <li key={comment.id} className="comment-item">
          <span className="comment-number" aria-hidden="true">
            {index + 1}
          </span>
          <span className="comment-body">
            <q className="comment-excerpt" title={comment.excerpt}>
              {comment.excerpt}
            </q>
            <span className="comment-text">{comment.text}</span>
          </span>
          <IconButton icon={X} label={`Remove comment ${index + 1}`} size="sm" onClick={() => onRemove(comment.id)} />
        </li>
      ))}
    </ol>
  );
}
