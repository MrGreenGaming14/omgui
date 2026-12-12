# Accessibility

The desktop uses Chromium's accessibility tree. A label on a control can be read by assistive technology; text drawn into an image or a remote pixel surface is not automatically available as text. Use a document's text view where available. Screen reader behavior depends on the operating system and the control.

## Keyboard map and reachability

Use **Ctrl/Cmd+K** outside a text field to open the command palette, then Up/Down, Enter or Esc. Use **Ctrl/Cmd+L** to focus the composer and **Ctrl/Cmd+Shift+F** to focus session search. See the [workspace guide](user-guide.md) for more shortcuts.

## Reduce motion

In settings, **Reduce motion** offers **Follow system**, **Always reduce** and **Don’t reduce**. The system choice follows the operating system's reduced-motion preference. This is an application setting, not a theme token.

## Checking a UI change

- Use a keyboard to reach and activate controls, dismiss popovers and return focus to the invoking control.
- Give icon-only buttons an accessible name. Check the name, role and state in the accessibility tree, not just in the tooltip.
- Pair color with text or a labeled icon for status changes. Check foreground contrast, focus indicators and selected states in both light and dark themes.
- Test with reduced motion enabled and confirm that progress and errors remain understandable without animation.
