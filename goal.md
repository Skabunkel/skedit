1. I feel like the templates should be per user and shared, so move them to a folder user folder under ~/.local/<where-it-fits>/skyde.
2. Create a dialog for new workspace. This dialog should allow you to create a new workspace with a template as a base. i.e. i want a rust project. or a C project.
3. Add a recent workspaces tab under edit, this should show a dialog for recently opend workspaces. This should be a simple text file in the skyde user folder, it should just be stored in a simple file with one entry per line with <name-of-workspac> <path-to-workspace> <epoch-last-opend>
4. under edit, add a menu item to add templates from a path, be it file, http or git repo. 
5. "Large files" like 00_moc_code_view.html take forever to open, speed it up.
6. Add support for go to line, via ctrl+g and go to menu option.
7. add support for super large files, when a file is too large we will not render any markdown in it, we will only show line numbers. and allow edits. We should use a piece table for our text buffer. And as mentioned super large files should be streamed in.
8. Add the command pallet.
9. Add auto indentation.
