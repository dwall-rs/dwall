// Responsibility: let a store that cannot import settings.store directly ask it to reload.

/**
 * A stop clears the theme in the config file. Reloading the file to see it would also
 * discard every unsaved edit on the page, so the form is told what changed instead:
 * the command cleared `wallpaper_mode`.
 */
type StoppedSync = () => void;

// More than one store derives a view of the configuration that a stop invalidates:
// the settings draft/snapshot, and the fixed mapping the stage and Displays read.
const stoppedSyncs = new Set<StoppedSync>();

export const registerStoppedSync = (fn: StoppedSync) => {
  stoppedSyncs.add(fn);
};

export const syncStoppedSettings = () => {
  for (const sync of stoppedSyncs) sync();
};
