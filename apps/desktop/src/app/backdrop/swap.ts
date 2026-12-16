// Puts a picture on the element as its inline `background-image`, and takes it off again.
//
// Over an opaque backdrop a new picture is painted over what is there (the old picture, else
// the stylesheet's gradients) for a few frames before it is painted alone, so no frame is
// without a backdrop while the engine loads it. A see-through backdrop (native glass) is never
// layered: two see-through layers are denser than one, and that would be the flash.

/** How many frames a new picture is painted over the old backdrop before it is painted alone. */
const SWAP_FRAMES = 2;

/** Which picture the element paints: the small one, stretched, or the one of every device pixel. */
export type PictureKind = "small" | "full";

export type Swapper = Readonly<{
  /** Paints the picture; `data-backdrop` names its kind once it is painted alone. `opaque` says the backdrop hides what is under it. */
  show: (url: string, kind: PictureKind, opaque: boolean) => void;
  /** Gives the element back to the stylesheet. */
  drop: () => void;
}>;

export function swapper(app: HTMLElement, view: Window): Swapper {
  let picture: string | null = null; // the picture painted alone
  let frame = 0;
  const alone = (url: string, kind: PictureKind) => {
    frame = 0;
    picture = url;
    app.style.setProperty("background-image", `url("${url}")`);
    app.setAttribute("data-backdrop", kind);
  };
  return {
    show: (url, kind, opaque) => {
      view.cancelAnimationFrame(frame);
      if (!opaque) return alone(url, kind);
      app.style.setProperty("background-image", `url("${url}"), ${picture ? `url("${picture}")` : "var(--backdrop)"}`);
      let frames = SWAP_FRAMES;
      const settle = () => {
        if (--frames > 0) frame = view.requestAnimationFrame(settle);
        else alone(url, kind);
      };
      frame = view.requestAnimationFrame(settle);
    },
    drop: () => {
      view.cancelAnimationFrame(frame);
      frame = 0;
      picture = null;
      app.style.removeProperty("background-image");
      app.removeAttribute("data-backdrop");
    },
  };
}
