// Responsibility: read an async value without letting a failed read escape.

import { NotReadyError } from "solid-js";

/** The part of a read this helper needs; kept structural so a test needs no runtime. */
type Readable<T> = () => T | undefined;

/**
 * Reads an async value, returning `undefined` instead of throwing when it failed.
 *
 * Solid's async computations *throw* on a failed read, and a render-time throw takes down
 * the whole reactive tree. Here a denied location permission or a corrupt theme file is an
 * expected outcome, not a crash, so callers get `undefined` and show their own fallback.
 *
 * `NotReadyError` is deliberately re-thrown: it is Solid's suspension protocol, and
 * swallowing it would leave the caller computed once with `undefined` and never re-run
 * when the value lands (a throwing read registers no dependency). A pending read still
 * has to reach its enclosing `<Loading>` boundary.
 */
export const resourceValue = <T>(read: Readable<T>): T | undefined => {
  try {
    return read();
  } catch (error) {
    if (error instanceof NotReadyError) throw error;

    return undefined;
  }
};
