// SPDX-License-Identifier: Apache-2.0

/*
 * The anchor point of a tooltip card in the top layer of the page (SMA-1130). The library hides such a
 * card if its anchor point is out of the visual viewport. A scrolled page or container, or a zoomed page,
 * can move the left side of a drawing, or the centre of a row, out of it. So the anchor point stays in
 * the visible part.
 */

/** The largest width of a card: 30rem. */
const MAX_WIDTH = 480;
/** The card is at least this much narrower than the drawing, so that it ends inside the drawing. */
const DRAWING_MARGIN = 24;
/** The space that the library keeps between a card and the side of the viewport. */
const EDGE = 8;
/** The smallest width that the card gets when only a narrow part of the drawing is visible. */
const MIN_WIDTH = 160;
/** A point on the exact side of the viewport can be out of it after a calculation with fractions. */
const INSIDE = 0.5;

/** The visual viewport. The fallbacks are the ones of the library. */
function viewport() {
  const view = window.visualViewport;
  const left = view?.offsetLeft ?? 0;
  const top = view?.offsetTop ?? 0;
  return {
    left,
    top,
    right: left + (view?.width || document.documentElement.clientWidth || window.innerWidth),
    bottom: top + (view?.height || document.documentElement.clientHeight || window.innerHeight),
  };
}

/** A value on or past a side of the viewport moves just inside that side. */
function within(value: number, low: number, high: number): number {
  return value < low ? low + INSIDE : value > high ? high - INSIDE : value;
}

/** The left side of the anchor point in the viewport, and the space for a card at its right. */
function horizontal(drawing: DOMRect, offset: number): { left: number; room: number } {
  const view = viewport();
  const left = within(drawing.left, view.left, Math.max(view.left + 2 * INSIDE, view.right - EDGE - offset - MIN_WIDTH + INSIDE));
  return { left, room: Math.max(0, view.right - EDGE - offset - left) };
}

/**
 * The largest width of a card in CSS pixels. It does not depend on the row or on the text of the card.
 * The card gets it on its own content, so it applies wherever the card is in the document.
 */
export function cardWidth(drawing: DOMRect, offset: number): number {
  return Math.max(0, Math.min(MAX_WIDTH, drawing.width - DRAWING_MARGIN, horizontal(drawing, offset).room));
}

export interface CardAnchorInput {
  /** The position and the size of the drawing in the viewport. */
  readonly drawing: DOMRect;
  /** The size of the drawing in its own units. */
  readonly surface: { readonly width: number; readonly height: number };
  /** The centre of the row, in units of the drawing. */
  readonly y: number;
  /** The distance from the anchor point to the left side of the card. */
  readonly offset: number;
}

/** The anchor point in units of the drawing. */
export function cardAnchor({ drawing, surface, y, offset }: CardAnchorInput): { x: number; y: number } {
  const view = viewport();
  const scaleX = drawing.width / surface.width;
  const scaleY = drawing.height / surface.height;
  // A drawing with no size, for example in a hidden parent. The library shows no card then.
  if (!(scaleX > 0 && scaleY > 0)) return { x: 0, y };
  const { left } = horizontal(drawing, offset);
  const top = within(drawing.top + y * scaleY, view.top, view.bottom);
  return { x: (left - drawing.left) / scaleX, y: (top - drawing.top) / scaleY };
}
