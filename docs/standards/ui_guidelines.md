# User interface

These rules apply to every program that has a graphical interface.

## Propose mockups first

- Before you build a new screen or change the design of an existing one, always make mockups of several different versions, so that the user can compare them and choose one.
- Prefer HTML mockups. Give the user the absolute path of each mockup file.
- Build the design only after the user has chosen a version.
- A small fix that keeps the design, such as a corrected label or spacing, does not need a mockup.

## Use icons where their meaning is clear

- Use SVG icons for buttons, menus and similar controls where an icon makes the action clear.
- On desktop, give every button that only has an icon a tooltip that says what the button does.
- On mobile, the user cannot hover over a button to see a tooltip. Any well-known icon still works well without text. Three dots, three bars, a back arrow and a microphone are only a few examples. If an icon is not well known, consider a button with text.

## Make the interface react to the user

- Make every control change visibly when the pointer is over it and when it is pressed.
- Show which control has the keyboard focus, for example with a colored ring around it.
- Where it is relevant, use a short, light fade when an element such as a menu opens or closes.

## Show that work is in progress

When the program is processing something, show it in the interface, unless the result appears immediately. Otherwise, the user cannot tell whether the program is working or has stopped.

- **Up to about 1 second:** show a small indicator where the user acted, such as a spinner or three dots in the button.
- **More than 1 second:** also say what the program is doing, for example "Looking for the file".

For work that takes more than 1 second, the interface should also show, if possible:

- a progress bar;
- the estimated time left;
- a way to see the details, such as the current step and the items that are done or have failed.

## Keep long animations at a low frame rate

This rule does not apply to games.

An animation that runs for a long time, such as a spinner, should change only a few times per second. A smooth one can make the program redraw its whole window 60 times per second, even if nothing else changes. In one desktop app, the process that draws the interface used about 54% of a processor core with a smooth spinner. With a spinner that changes 8 times in 1.2 seconds and redraws only its own area, it used about 8%.

In CSS, use `steps()` instead of `linear` or `ease` for these long animations. In this example, `spinner-frame` is a `@keyframes` rule that has only a `to` frame, so the animation changes 8 times in 1.2 seconds:

```css
animation: spinner-frame 1.2s steps(8) infinite;
```

## Keep modal dialogs short

- Use a modal dialog only for a short interaction, such as a confirmation, because the user cannot use the rest of the interface while it is open.
- For a long form or task, use a page, a tab or a side panel, so that the rest of the interface stays usable.

## Handle long names

Names that come from outside the program, such as titles, file names and paths, can have any length.

- A long name must not change the size of its control or move the controls around it, unless the layout lets names wrap on purpose.
- If a name does not fit, cut it and end it with "…". On desktop, show the whole name in a tooltip.
- On mobile, choose how the user sees the whole name, depending on the screen. For example, show it after a long press or where the user opens the item, or let it wrap.
- Test the layout with a long name that has no spaces, because such a name is the most likely to overflow its control.

## Make names that the user typed look different

Users give names to devices, folders and other things. Such a name can be any word, so a reader can mistake it for a part of the sentence: in "Home then sees your files", nothing says that "Home" is a computer.

- In a sentence, show the name in a style that the text of the program does not use, such as a small box with an icon. The icon shows what the name belongs to, for example a computer or a phone.
- Say what the thing is if the screen does not show it yet: "Home, a media manager".
- If the reader does not need the name, write what the thing is instead, such as "this computer".
- A name that stands alone, such as the title in a list, does not need the style.
