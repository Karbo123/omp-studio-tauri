/**
 * OMP 19 compatibility: omp replaced the old component pi-tui API with the
 * reactive/JSX one. Keep this extension's existing component UI working by
 * re-exporting the legacy pi-tui package under its npm alias.
 *
 * `Ellipsis` lived in `@oh-my-pi/pi-natives` and the legacy truncate helper
 * takes the ellipsis string directly, so map the enum to its text form.
 */
export * from "pi-tui-legacy";
export const Ellipsis = {
    Unicode: "…",
    Ascii: "...",
    Omit: "",
};
