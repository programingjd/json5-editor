# Changelog

## Version 0.1.7

### Fixes

Fixed Select All freezing for seconds on large documents

Resizing the window no longer blocks the editor on large documents

Fixed clicks below a collapsed last line, which put the cursor inside the hidden text

Fixed triple-click and drag over a collapsed line, which left out its trailing comma

Fixed double-click below a collapsed last line, which left out its opening brace

Fixed the missing touch selection handle after a collapsed range

Fixed Shift+Tab followed by Tab indenting twice when it brought two cursors together

Pasting with Ctrl/Cmd+V no longer needs the clipboard permission

Fixed selecting and copying the text of an error popover, which closed on the first click

Loading a new build of the unpacked Chrome extension now updates the installed one instead of adding a second copy

Merged upstream GPUI Kit fixes and improvements from 1.0.0 to 1.1.0

### Features

Theme dialog in the overflow menu, to choose a light and a dark theme. It has Nord, One, GitHub and Dracula themes for each mode, and its search finds VS Code themes in the Open VSX Registry. Darcula and JetBrains Light remain the defaults

Import of custom themes made for VS Code (.json, .vsix), JetBrains IDEs (.icls, .xml, .jar, .zip), Zed (.json), TextMate (.tmTheme) and Base16 (.yaml)

Copy to clipboard button in the download dialog, with the same formatting and JSON conversion options

Shift+Delete, Ctrl+Insert and Shift+Insert cut, copy and paste

## Version 0.1.6

### Fixes

Fixed deleting collapsed sections

Fixed Undo/Redo for Indent, Convert to JSON, and Repair actions

Merged upstream GPUI Kit fixes and improvements from 0.13.0 to 1.0.0

## Version 0.1.5

### Fixes

Fixed the cursor position reset after Reformat or Convert to JSON

Fixed the cursors when the tab is not focused

Merged upstream GPUI Kit fixes and improvements from 0.12.0 to 0.13.0

Massive performance improvements

## Version 0.1.4

### Fixes

Fixed Convert to JSON error reporting

Removed error indicator when the document is empty

Fixed expand current scope when the cursor is inside the scope

Add missing spinner when an action is repeated with Redo

### Features

Auto indent pasted content

Indent action (without JSON conversion)

Repair action

Merged upstream GPUI Kit fixes and improvements from 0.9.1 to 0.12.0

## Version 0.1.3

### Fixes

Keep the editor selection visible when it loses its focus to the search/replace input fields.

Dedicated mouse buttons for browser navigation now work correctly.

Merged upstream GPUI Kit fixes and improvements from 0.9.0 to 0.9.1

## Version 0.1.2

### Features

Double-click a word and drag before releasing the second click to extend the selection by whole words in either direction.

### Fixes

Merged upstream GPUI Kit fixes and improvements from 0.7.1 to 0.9.0

## Version 0.1.1

### Fixes

On Firefox-based browsers, key inputs stopped working after giving the focus to the search field.

Ctrl+F could still trigger the browser search rather than the editor search.

Right-padding on the search bar close button was missing.

Current line highlight didn't extend all the way to the right edge.

## Version 0.1.0

Initial version
