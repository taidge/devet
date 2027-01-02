use crate::{
    kernel::Editor,
    model::{Document, Tabs},
    ui::{self, Item, Tab, Ui, set},
    viewport,
    workspace::{self, Entry, Hit},
};
use glory::apace::shell::{Shell, WindowApp, WindowAttributes};
use glory::{
    Scope,
    render::{Query, QueryValue, Rect},
};
use wingy::event_loop::EventLoopProxy;
#[path = "debug_accessibility.rs"]
mod accessibility;
#[path = "breadcrumbs.rs"]
mod breadcrumbs;
#[path = "compare.rs"]
mod compare;
#[path = "debugger.rs"]
mod debugger;
#[path = "editor_options.rs"]
mod editor_options;
#[path = "editor_theme.rs"]
mod editor_theme;
#[path = "extension_manager.rs"]
mod extension_manager;
#[path = "file_compare.rs"]
mod file_compare;
#[path = "goto_settings.rs"]
mod goto_settings;
#[path = "host_theme.rs"]
mod host_theme;
#[path = "local_history.rs"]
mod local_history;
#[path = "search_editor.rs"]
mod search_editor;
#[path = "search_history.rs"]
mod search_history;
#[path = "theme_library.rs"]
mod theme_library;
#[path = "workbench_theme.rs"]
mod workbench_theme;
#[path = "workspace_settings.rs"]
mod workspace_settings;
pub use debugger::{GutterAction, GutterMenu};
#[path = "explorer.rs"]
mod explorer;
pub use explorer::FileAction;
#[path = "disk.rs"]
mod disk;
#[path = "find.rs"]
mod find;
#[path = "keybindings.rs"]
mod keybindings;
#[path = "merge.rs"]
mod merge;
#[path = "native.rs"]
mod native;
#[path = "terminal_windows.rs"]
mod terminal_windows;
use terminal_windows::WindowAction;
#[path = "editor_preview.rs"]
mod editor_preview;
#[path = "outline_pane.rs"]
mod outline_pane;
#[path = "panel.rs"]
mod panel;
use editor_preview::{Preview, ReferenceSashes};
#[path = "closed_history.rs"]
mod closed_history;
#[path = "panes.rs"]
mod panes;
#[path = "pointer_hover.rs"]
mod pointer_hover;
#[path = "problem_panel.rs"]
mod problem_panel;
#[path = "quick_diff.rs"]
mod quick_diff;
#[path = "reload.rs"]
mod reload;
#[path = "replace_files.rs"]
mod replace_files;
#[path = "resource_buffers.rs"]
mod resource_buffers;
#[path = "review.rs"]
mod review;
#[path = "tasks.rs"]
mod tasks;
#[path = "workspace_undo.rs"]
mod workspace_undo;
use review::Review;
#[path = "scm.rs"]
mod scm;
pub use scm::HistoryCommand;
#[path = "services.rs"]
mod services;
#[path = "session.rs"]
mod session;
#[path = "snippets.rs"]
mod snippets;
use rfd::{FileDialog, MessageButtons, MessageDialog, MessageDialogResult};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, OnceLock, mpsc},
    thread,
};

const COMMANDS: &[(&str, &str, &str)] = &[
    (
        "breadcrumbs",
        "Navigation: Focus Breadcrumbs",
        "Ctrl+Shift+;",
    ),
    ("breadcrumbFiles", "Navigation: Browse Sibling Files", ""),
    ("toggleSticky", "View: Toggle Sticky Scroll", ""),
    ("stickyJump", "Navigation: Go to Pinned Scope", ""),
    ("boxUp", "Selection: Column Select Up", "Ctrl+Alt+Shift+Up"),
    (
        "boxDown",
        "Selection: Column Select Down",
        "Ctrl+Alt+Shift+Down",
    ),
    (
        "boxLeft",
        "Selection: Column Select Left",
        "Ctrl+Alt+Shift+Left",
    ),
    (
        "boxRight",
        "Selection: Column Select Right",
        "Ctrl+Alt+Shift+Right",
    ),
    ("workspaceSymbols", "Go to Symbol in Workspace…", "Ctrl+T"),
    ("taskRun", "Tasks: Run Task…", ""),
    ("taskBuild", "Tasks: Run Build Task", "Ctrl+Shift+B"),
    ("taskTest", "Tasks: Run Test Task", ""),
    ("taskStop", "Tasks: Terminate Running Task", ""),
    ("taskRepeat", "Tasks: Rerun Last Task", ""),
    ("taskConfigure", "Tasks: Open tasks.json", ""),
    ("taskOutput", "Tasks: Show Output", ""),
    ("testsView", "Testing: Show Test Explorer", ""),
    ("testsRefresh", "Testing: Refresh Rust Tests", ""),
    (
        "testing.discoverCompiled",
        "Testing: Discover Compiled Tests",
        "",
    ),
    ("testing.selectProfile", "Testing: Choose Test Profile…", ""),
    ("testsRun", "Testing: Run All Tests", ""),
    ("testsFile", "Testing: Run Tests in Active File", ""),
    ("testsFailed", "Testing: Rerun Failed Tests", ""),
    (
        "testing.coverageAll",
        "Testing: Run All Tests with Coverage",
        "",
    ),
    (
        "testing.coverageFilePerTest",
        "Testing: Collect Coverage by Test in Current File",
        "",
    ),
    (
        "testing.coveragePerTest",
        "Testing: Collect Coverage by Test",
        "",
    ),
    (
        "testing.coverageAtCursor",
        "Testing: Run Tests at Cursor with Coverage",
        "",
    ),
    (
        "testing.coverageCurrentFile",
        "Testing: Run Current File with Coverage",
        "",
    ),
    ("testing.openCoverage", "Testing: Show Test Coverage", ""),
    (
        "testing.coverage.history",
        "Testing: Show Coverage History",
        "",
    ),
    (
        "testing.coverage.targets",
        "Testing: Select Coverage Target",
        "",
    ),
    ("testing.coverage.close", "Testing: Close Test Coverage", ""),
    ("testing.coverage.clear", "Testing: Clear Test Coverage", ""),
    (
        "testing.coverageLastRun",
        "Testing: Rerun Last Run with Coverage",
        "",
    ),
    (
        "testing.coverageFailedFromLastRun",
        "Testing: Rerun Failed Tests with Coverage",
        "",
    ),
    (
        "testing.coverageFilterToTest",
        "Testing: Filter Coverage to Test",
        "",
    ),
    (
        "testing.coverageFilterToTestInEditor",
        "Testing: Filter Coverage to Test in Current File",
        "",
    ),
    (
        "testing.coverageViewChangeSorting",
        "Testing: Change Coverage Sorting",
        "",
    ),
    (
        "testing.coverageViewCollapseAll",
        "Testing: Collapse Coverage Tree",
        "",
    ),
    (
        "testing.toggleInlineCoverage",
        "Testing: Toggle Inline Coverage",
        "",
    ),
    (
        "testing.toggleCoverageInExplorer",
        "Testing: Toggle Coverage in Explorer",
        "",
    ),
    (
        "testing.coverageToggleToolbar",
        "Testing: Toggle Coverage Toolbar",
        "",
    ),
    (
        "testing.coverage.goToNextMissedLine",
        "Testing: Go to Next Missed Line",
        "",
    ),
    (
        "testing.coverage.goToPreviousMissedLine",
        "Testing: Go to Previous Missed Line",
        "",
    ),
    ("testing.results", "Testing: Show Test Results", ""),
    (
        "testing.openTestMessage",
        "Testing: Open Selected Message in Editor",
        "",
    ),
    (
        "testing.rerunWithBacktrace",
        "Testing: Rerun Selected Test with Backtrace",
        "",
    ),
    ("testing.debugAll", "Testing: Debug All Tests", ""),
    (
        "testing.debugAtCursor",
        "Testing: Debug Tests at Cursor",
        "",
    ),
    (
        "testing.debugCurrentFile",
        "Testing: Debug Tests in Current File",
        "",
    ),
    ("testing.debugLastRun", "Testing: Debug Last Run", ""),
    (
        "testing.debugFailedFromLastRun",
        "Testing: Debug Failed Tests from Last Run",
        "",
    ),
    ("testing.runAtCursor", "Testing: Run Tests at Cursor", ""),
    (
        "testing.toggleInlineTestOutput",
        "Testing: Toggle Inline Test Output",
        "",
    ),
    ("testing.openOutputPeek", "Testing: Peek Test Error", ""),
    (
        "testing.goToNextMessage",
        "Testing: Go to Next Test Message",
        "",
    ),
    (
        "testing.goToPreviousMessage",
        "Testing: Go to Previous Test Message",
        "",
    ),
    (
        "testing.toggleTestingPeekHistory",
        "Testing: Toggle Test Peek History",
        "",
    ),
    ("testing.nextTestFailure", "Testing: Next Failure", ""),
    (
        "testing.previousTestFailure",
        "Testing: Previous Failure",
        "",
    ),
    ("editor.closeTestPeek", "Testing: Close Test Peek", ""),
    (
        "testing.showMostRecentOutput",
        "Testing: Show Most Recent Output",
        "",
    ),
    ("testing.reRunLastRun", "Testing: Rerun Last Run", ""),
    (
        "testing.reRunFailedFromLastRun",
        "Testing: Rerun Failed Tests from Last Run",
        "",
    ),
    (
        "testing.clearTestResults",
        "Testing: Clear Test Results",
        "",
    ),
    ("testsFilter", "Testing: Find a Test…", ""),
    (
        "testing.startContinuousRun",
        "Testing: Start Continuous Run",
        "",
    ),
    (
        "testing.stopContinuousRun",
        "Testing: Stop Continuous Run",
        "",
    ),
    (
        "testing.toggleContinuousRunForTest",
        "Testing: Toggle Continuous Run for Test at Cursor",
        "",
    ),
    ("testsWatchFile", "Testing: Watch Tests in Active File", ""),
    ("replaceFiles", "Replace in Files", "Ctrl+Shift+H"),
    ("previewFiles", "Search: Preview Replacements", ""),
    ("hover", "Show Hover Information", "F1"),
    (
        "editor.action.showDefinitionPreviewHover",
        "Show Definition Preview Hover",
        "",
    ),
    (
        "workbench.extensions.action.installVSIX",
        "Extensions: Install from VSIX…",
        "",
    ),
    (
        "workbench.extensions.action.showInstalledExtensions",
        "Extensions: Show Installed Extensions",
        "Ctrl+Shift+X",
    ),
    (
        "workbench.extensions.action.showEnabledExtensions",
        "Extensions: Show Enabled Extensions",
        "",
    ),
    (
        "workbench.extensions.action.showDisabledExtensions",
        "Extensions: Show Disabled Extensions",
        "",
    ),
    (
        "workbench.action.selectProductIconTheme",
        "Preferences: Product Icon Theme",
        "",
    ),
    (
        "workbench.action.selectIconTheme",
        "Preferences: File Icon Theme",
        "",
    ),
    (
        "workbench.action.selectTheme",
        "Preferences: Color Theme",
        "",
    ),
    ("toggleWordWrap", "View: Toggle Word Wrap", "Alt+Z"),
    ("toggleMinimap", "View: Toggle Minimap", ""),
    ("toggleInlayHints", "View: Toggle Inlay Hints", ""),
    ("inlayBrowse", "Inspect Inlay Hints", "Ctrl+Shift+I"),
    ("showCodeLens", "Show CodeLens Commands", "Alt+Shift+L"),
    ("toggleCodeLens", "Toggle CodeLens", ""),
    ("refreshCodeLens", "Refresh CodeLens", ""),
    ("openLink", "Open Link at Cursor", "Ctrl+Alt+O"),
    ("documentLinks", "Show Document Links", "Ctrl+Alt+U"),
    ("toggleLinks", "Toggle Document Links", ""),
    ("inlayApply", "Apply Inlay Hint at Cursor", ""),
    ("inlayOpen", "Follow Inlay Hint at Cursor", ""),
    ("insertSnippet", "Snippets: Insert Snippet…", "Ctrl+Alt+I"),
    ("snippetNext", "Snippets: Next Placeholder", "Tab"),
    ("snippetPrev", "Snippets: Previous Placeholder", "Shift+Tab"),
    ("snippetChoice", "Snippets: Next Choice", "Alt+]"),
    ("snippetChoicePrev", "Snippets: Previous Choice", "Alt+["),
    ("snippetCancel", "Snippets: Leave Snippet", "Esc"),
    ("expandSelection", "Expand Selection", "Shift+Alt+Right"),
    ("shrinkSelection", "Shrink Selection", "Shift+Alt+Left"),
    ("linkedEditing", "Start Linked Editing", "Ctrl+Shift+F2"),
    ("cancelLinkedEditing", "Stop Linked Editing", "Esc"),
    ("toggleLinkedEditing", "Toggle Automatic Linked Editing", ""),
    ("toggleSelectSubwords", "Selection: Toggle Subwords", ""),
    (
        "toggleSelectWhitespace",
        "Selection: Toggle Leading and Trailing Whitespace",
        "",
    ),
    ("signature", "Show Parameter Hints", "Ctrl+Shift+Space"),
    ("codeActions", "Quick Fix and Code Actions…", "Ctrl+."),
    ("compareIndex", "Git: Compare Editor with Index", ""),
    ("nextChange", "Git: Go to Next Change", "Alt+F3"),
    ("prevChange", "Git: Go to Previous Change", "Shift+Alt+F3"),
    ("fileActions", "Explorer: Actions for Current File…", ""),
    (
        "openInIntegratedTerminal",
        "Explorer: Open in Integrated Terminal",
        "",
    ),
    ("openInTerminal", "Explorer: Open in External Terminal", ""),
    ("fileNew", "Explorer: New File…", ""),
    ("fileFolder", "Explorer: New Folder…", ""),
    ("fileRename", "Explorer: Rename or Move…", ""),
    ("fileCopy", "Explorer: Duplicate…", ""),
    ("fileTrash", "Explorer: Move to Trash…", ""),
    ("fileRevert", "File: Revert to Last Saved Version…", ""),
    ("fileRecreate", "File: Restore Missing File…", ""),
    ("fileCopyPath", "File: Copy Path", ""),
    ("compareSelected", "File: Compare Selected", ""),
    ("selectForCompare", "File: Select for Compare", ""),
    ("compareFiles", "File: Compare with Selected", ""),
    (
        "filesExplorer.findInFolder",
        "Search: Find in Folder…",
        "Shift+Alt+F",
    ),
    (
        "search.action.clearHistory",
        "Search: Clear Search History",
        "",
    ),
    (
        "search.action.openNewEditor",
        "Search: New Search Editor",
        "",
    ),
    ("search.action.openEditor", "Search: Open Search Editor", ""),
    (
        "search.action.openNewEditorFromView",
        "Search: New Search Editor from View",
        "",
    ),
    (
        "search.action.openInEditor",
        "Search: Open Results in Editor",
        "Ctrl+Shift+Enter",
    ),
    (
        "rerunSearchEditorSearch",
        "Search Editor: Run Search",
        "Ctrl+Shift+R",
    ),
    (
        "selectAllSearchEditorMatches",
        "Search Editor: Select All Matches",
        "Ctrl+Shift+L",
    ),
    (
        "search.searchEditor.action.deleteFileResults",
        "Search Editor: Delete File Results",
        "Ctrl+Shift+Backspace",
    ),
    ("searchEditor.next", "Search Editor: Next Match", "F4"),
    (
        "searchEditor.previous",
        "Search Editor: Previous Match",
        "Shift+F4",
    ),
    ("searchEditor.open", "Search Editor: Go to Source", "Enter"),
    (
        "searchEditor.openSide",
        "Search Editor: Open Source to the Side",
        "Ctrl+Enter",
    ),
    (
        "searchEditor.focusQuery",
        "Search Editor: Focus Query",
        "Ctrl+Shift+F",
    ),
    (
        "searchEditor.toggleContext",
        "Search Editor: Toggle Context",
        "Alt+L",
    ),
    (
        "searchEditor.details",
        "Search Editor: Toggle Details",
        "Ctrl+Shift+J",
    ),
    (
        "cleanSearchEditorState",
        "Search Editor: Clear Saved Configuration",
        "",
    ),
    ("fileCopyRelative", "File: Copy Relative Path", ""),
    ("toggleTimeline", "Explorer: Toggle Timeline", ""),
    (
        "workbench.action.localHistory.show",
        "Local History: Show Current File",
        "",
    ),
    (
        "workbench.action.localHistory.create",
        "Local History: Create Entry",
        "",
    ),
    (
        "workbench.action.localHistory.restoreViaPicker",
        "Local History: Find Entry to Restore",
        "",
    ),
    (
        "workbench.action.localHistory.restoreViaEditor",
        "Local History: Restore from Editor",
        "",
    ),
    (
        "workbench.action.localHistory.deleteAll",
        "Local History: Delete All Workspace Entries",
        "",
    ),
    ("saveAll", "File: Save All", ""),
    ("debugCondition", "Debug: Edit Breakpoint Condition…", ""),
    ("debugTrigger", "Debug: Set Triggered Breakpoint…", ""),
    ("debugHitCount", "Debug: Edit Breakpoint Hit Count…", ""),
    ("debugLogPoint", "Debug: Edit Logpoint…", ""),
    ("debugConsole", "Debug: Evaluate in Console…", ""),
    ("debugConsoleShow", "View: Show Debug Console", "Ctrl+Alt+Y"),
    (
        "debugConsoleSuggest",
        "Debug Console: Trigger Suggest",
        "Ctrl+Space",
    ),
    ("debugConsoleFind", "Debug Console: Find", "Ctrl+F"),
    (
        "debugConsoleFilter",
        "Debug Console: Filter Output",
        "Ctrl+Alt+F",
    ),
    (
        "debugConsoleClearFilterHistory",
        "Debug Console: Clear Output Filter History",
        "",
    ),
    (
        "debugConsoleFuzzy",
        "Debug Console: Toggle Fuzzy Find",
        "Alt+F",
    ),
    (
        "debugConsoleFindFiles",
        "Debug Console: Include Source File Names",
        "Alt+S",
    ),
    ("debugConsoleClear", "Debug Console: Clear Output", ""),
    ("debugConsoleCopy", "Debug Console: Copy Visible Output", ""),
    ("debugPickProcess", "Debug: Attach to Process…", ""),
    ("debugAttach", "Debug: Attach to Process by PID…", ""),
    ("processExplorer", "Developer: Open Process Explorer", ""),
    (
        "debugMemory",
        "Debug: Inspect Variable or Watch Memory…",
        "",
    ),
    (
        "debugDisassemble",
        "Debug: Show Current Frame Instructions",
        "",
    ),
    ("debugDataBreak", "Debug: Add Data Breakpoint…", ""),
    ("debugDataClear", "Debug: Clear Data Breakpoints", ""),
    (
        "debugInstructions",
        "Debug: Manage Instruction Breakpoints…",
        "",
    ),
    (
        "debugInstructionsClear",
        "Debug: Clear Instruction Breakpoints",
        "",
    ),
    (
        "debugExceptions",
        "Debug: Configure Exception Breakpoints…",
        "",
    ),
    ("debugExceptionInfo", "Debug: Show Exception Details", ""),
    ("debugInspectShow", "Debug: Show Inspector", ""),
    ("debugInspectClose", "Debug: Close Inspector", ""),
    ("mergeOpen", "Git: Open Merge Editor", ""),
    ("mergeDrafts", "Merge: Move Draft to Untitled Editor", ""),
    ("mergeActions", "Merge: Show Merge Actions", ""),
    ("mergeOpenResult", "Merge: Open Result Preview", ""),
    ("mergeOpenBase", "Merge: Open Base Preview", ""),
    ("mergeOpenCurrent", "Merge: Open Current Preview", ""),
    ("mergeOpenIncoming", "Merge: Open Incoming Preview", ""),
    ("mergeToggleInput", "Merge: Toggle Between Inputs", "Alt+F6"),
    (
        "mergeToggleAutomatic",
        "Merge: Show Non-Conflicting Changes",
        "",
    ),
    (
        "mergeListAutomatic",
        "Merge: Browse Non-Conflicting Changes",
        "",
    ),
    (
        "mergeNextUnresolved",
        "Merge: Next Unresolved Conflict",
        "F7",
    ),
    (
        "mergePrevUnresolved",
        "Merge: Previous Unresolved Conflict",
        "Shift+F7",
    ),
    (
        "mergeListUnresolved",
        "Merge: Go to Unresolved Conflict…",
        "",
    ),
    (
        "mergePendingCurrent",
        "Merge: Accept Current for Unresolved Conflicts",
        "",
    ),
    (
        "mergePendingIncoming",
        "Merge: Accept Incoming for Unresolved Conflicts",
        "",
    ),
    ("mergeAllCurrent", "Merge: Accept All Current Changes", ""),
    ("mergeAllIncoming", "Merge: Accept All Incoming Changes", ""),
    ("mergeToggleCurrent", "Merge: Toggle Current Change", ""),
    ("mergeToggleIncoming", "Merge: Toggle Incoming Change", ""),
    ("mergeIgnoreCurrent", "Merge: Ignore Current Change", ""),
    ("mergeIgnoreIncoming", "Merge: Ignore Incoming Change", ""),
    ("mergeRemoveCurrent", "Merge: Remove Current Change", ""),
    ("mergeRemoveIncoming", "Merge: Remove Incoming Change", ""),
    (
        "mergeRestoreBase",
        "Merge: Restore This Conflict to Base",
        "",
    ),
    ("mergeSmart", "Merge: Smart Merge Current Conflict", ""),
    (
        "mergeSmartIncoming",
        "Merge: Smart Merge Incoming First",
        "",
    ),
    ("mergeSmartAll", "Merge: Smart Merge All Unresolved", ""),
    (
        "mergeSmartAllIncoming",
        "Merge: Smart Merge All Incoming First",
        "",
    ),
    (
        "mergeCompareCurrent",
        "Merge: Compare Current with Base",
        "",
    ),
    (
        "mergeCompareIncoming",
        "Merge: Compare Incoming with Base",
        "",
    ),
    (
        "mergeResetResult",
        "Merge: Reset Result to Base and Auto-Merge",
        "",
    ),
    ("mergeMixed", "Merge: Use Mixed Layout", ""),
    ("mergeColumns", "Merge: Use Column Layout", ""),
    ("mergeToggleLayout", "Merge: Switch Layout", ""),
    ("mergeToggleBase", "Merge: Toggle Base", ""),
    ("mergeBaseTop", "Merge: Show Base at Top", ""),
    ("mergeBaseCenter", "Merge: Show Base in Center", ""),
    ("mergeNext", "Merge: Next Conflict", "Alt+PageDown"),
    ("mergePrev", "Merge: Previous Conflict", "Alt+PageUp"),
    ("mergeCurrent", "Merge: Accept Current Change", ""),
    ("mergeIncoming", "Merge: Accept Incoming Change", ""),
    ("mergeBoth", "Merge: Accept Both Changes", ""),
    ("mergeReverse", "Merge: Accept Incoming then Current", ""),
    ("mergeBase", "Merge: Accept Base", ""),
    ("mergeReset", "Merge: Reset Conflict", ""),
    ("mergeEdit", "Merge: Toggle Result Editing", "F2"),
    (
        "mergeSelect",
        "Merge: Select Active Conflict in Result",
        "Ctrl+L",
    ),
    ("mergeUndo", "Merge: Undo Edit or Choice", "Ctrl+Z"),
    ("mergeRedo", "Merge: Redo Edit or Choice", "Ctrl+Y"),
    ("mergeApply", "Merge: Apply Result to Editor", "Ctrl+Enter"),
    ("debugDetach", "Debug: Detach from Process", ""),
    ("debugAddFunction", "Debug: Add Function Breakpoint…", ""),
    ("debugFunctions", "Debug: Manage Function Breakpoints…", ""),
    ("gitDiffAll", "Git: Compare Working Tree Changes", ""),
    ("gitDiffStaged", "Git: Compare Staged Changes", ""),
    ("gitTree", "Git: View Changes as Tree", ""),
    ("gitList", "Git: View Changes as List", ""),
    ("gitToggleTree", "Git: Toggle List and Tree", ""),
    ("gitCompactFolders", "Git: Toggle Compact Folders", ""),
    ("gitCollapseFolders", "Git: Collapse All Change Folders", ""),
    ("gitExpandFolders", "Git: Expand All Change Folders", ""),
    ("gitSortName", "Git: Sort Changes by Name", ""),
    ("gitSortPath", "Git: Sort Changes by Path", ""),
    ("gitSortStatus", "Git: Sort Changes by Status", ""),
    ("gitRevealChange", "Git: Reveal Active File in Changes", ""),
    ("gitDiffNext", "Git: Next File in Diff", "Alt+PageDown"),
    ("gitDiffPrev", "Git: Previous File in Diff", "Alt+PageUp"),
    ("multiAbove", "Add Cursor Above", "Ctrl+Alt+Up"),
    ("multiBelow", "Add Cursor Below", "Ctrl+Alt+Down"),
    ("multiNext", "Add Selection to Next Match", "Ctrl+D"),
    ("multiAll", "Select All Occurrences", "Ctrl+Shift+L"),
    ("multiClear", "Remove Secondary Cursors", "Esc"),
    ("keys", "Preferences: Open Keyboard Shortcuts (JSON)", ""),
    ("reloadKeys", "Preferences: Reload Keyboard Shortcuts", ""),
    ("launchProfiles", "Debug: Select Launch Configuration…", ""),
    ("debugWatch", "Debug: Watch Selection or Word", ""),
    ("debugWatchFocus", "Debug: Focus Watch", "Alt+W"),
    ("debugAddWatch", "Debug: Add Watch Expression", ""),
    ("debugRenameWatch", "Debug: Rename Watch Expression", ""),
    ("debugRemoveWatch", "Debug: Remove Watch Expression", ""),
    ("debugCopyWatch", "Debug: Copy Watch Expression", ""),
    ("debugCopyWatches", "Debug: Copy All Watch Values", ""),
    ("debugWatchUp", "Debug: Move Watch Up", ""),
    ("debugWatchDown", "Debug: Move Watch Down", ""),
    ("debugFindWatch", "Debug: Find Watch Value", ""),
    ("debugWatchActions", "Debug: Watch Row Actions", ""),
    ("debugCopyWatchValue", "Debug: Copy Watch Value", ""),
    (
        "debugCopyWatchPath",
        "Debug: Copy Watch Child Expression",
        "",
    ),
    ("debugPinWatch", "Debug: Add Watch Child to Watch", ""),
    ("debugEditWatchChild", "Debug: Edit Watch Child Value", ""),
    ("debugWatchMemory", "Debug: Inspect Watch Memory…", ""),
    (
        "debugWatchDataBreak",
        "Debug: Add Watch Data Breakpoint…",
        "",
    ),
    (
        "debugToggleWatchNode",
        "Debug: Expand or Collapse Watch Value",
        "",
    ),
    (
        "debugEvaluateWatchNode",
        "Debug: Evaluate Lazy Watch Value",
        "",
    ),
    ("debugMoreWatch", "Debug: Load More Watch Children", ""),
    ("debugRetryWatch", "Debug: Retry Loading Watch Children", ""),
    ("debugSetValue", "Debug: Set Variable or Watch Value", ""),
    ("debugVariables", "Debug: Show Variables", ""),
    (
        "debugLazyMode",
        "Debug: Configure Lazy Variable Evaluation…",
        "",
    ),
    (
        "debugLazyOn",
        "Debug: Enable Automatic Lazy Variable Evaluation",
        "",
    ),
    (
        "debugLazyOff",
        "Debug: Disable Automatic Lazy Variable Evaluation",
        "",
    ),
    (
        "debugLazyAuto",
        "Debug: Follow Screen Reader for Lazy Variables",
        "",
    ),
    (
        "debugLazyReload",
        "Debug: Reload Lazy Variable Settings",
        "",
    ),
    ("debugVariablesPick", "Debug: Find Variable", ""),
    ("debugVariableActions", "Debug: Variable Actions", ""),
    ("debugEvaluateVariable", "Debug: Evaluate Lazy Variable", ""),
    ("debugLoadVariables", "Debug: Load More Variables", ""),
    ("debugRetryVariables", "Debug: Retry Loading Variables", ""),
    ("debugCopyVariable", "Debug: Copy Variable Value", ""),
    ("debugCopyExpression", "Debug: Copy Variable Expression", ""),
    ("debugWatchVariable", "Debug: Add Variable to Watch", ""),
    ("debugCopyStack", "Debug: Copy Call Stack", ""),
    ("debugStackPick", "Debug: Go to Stack Frame", ""),
    ("debugScriptPick", "Debug: Open Loaded Script", ""),
    ("debugScripts", "Debug: Show Loaded Scripts", ""),
    ("debugScriptsRefresh", "Debug: Refresh Loaded Scripts", ""),
    ("debugStackNext", "Debug: Next Stack Frame", ""),
    ("debugStackPrevious", "Debug: Previous Stack Frame", ""),
    ("debugStackTop", "Debug: Go to Top Stack Frame", ""),
    ("debugStackMore", "Debug: Load More Stack Frames", ""),
    ("debugShowValue", "Debug: Show Value at Cursor", ""),
    ("debugToggleInline", "Debug: Toggle Inline Values", ""),
    ("debugClearWatch", "Debug: Clear Watches", ""),
    ("gitHistory", "Git: View Commit History", ""),
    (
        "gitPreviousCommitMessage",
        "Git: Previous Commit Message",
        "Alt+Up",
    ),
    (
        "gitNextCommitMessage",
        "Git: Next Commit Message",
        "Alt+Down",
    ),
    (
        "gitClearCommitMessages",
        "Git: Clear Commit Message History for Repository",
        "",
    ),
    (
        "gitSaveCommitMessages",
        "Git: Toggle Saving Commit Messages and Drafts in Workspace",
        "",
    ),
    ("gitCompareCommits", "Git: Compare Two Commits…", ""),
    ("gitSwapCommits", "Git: Swap Compared Commits", ""),
    ("gitClearComparison", "Git: Clear Comparison Base", ""),
    ("gitHistoryTree", "Git: View History Changes as Tree", ""),
    ("gitHistoryList", "Git: View History Changes as List", ""),
    ("gitHistoryCollapse", "Git: Collapse History Folders", ""),
    (
        "gitCollapseCommits",
        "Git: Collapse All History Commits",
        "",
    ),
    ("gitHistoryExpand", "Git: Expand History Folders", ""),
    (
        "gitHistoryPageOnScroll",
        "Git: Toggle Loading History on Scroll",
        "",
    ),
    ("gitHistoryReveal", "Git: Reveal Selected History File", ""),
    ("gitHistoryHead", "Git: Go to Current History Item", ""),
    ("gitHistoryOpen", "Git: Open Selected History File", ""),
    ("gitIncoming", "Git: Show Incoming Changes", ""),
    ("gitOutgoing", "Git: Show Outgoing Changes", ""),
    ("gitIncomingDiff", "Git: Compare All Incoming Changes", ""),
    ("gitOutgoingDiff", "Git: Compare All Outgoing Changes", ""),
    (
        "gitToggleIncoming",
        "Git: Toggle Incoming Changes in History",
        "",
    ),
    (
        "gitToggleOutgoing",
        "Git: Toggle Outgoing Changes in History",
        "",
    ),
    ("gitRefs", "Git: Browse Branches and Tags", ""),
    ("gitRefsReveal", "Git: Reveal Current Branch", ""),
    ("gitRefsCollapse", "Git: Collapse Branches and Tags", ""),
    (
        "gitHistoryFilter",
        "Git: Filter History by Branch or Tag…",
        "",
    ),
    ("gitHistoryCurrent", "Git: Show Current Branch History", ""),
    ("gitHistoryAll", "Git: Show History of All References", ""),
    ("format", "Format Document", "Shift+Alt+F"),
    ("symbols", "Go to Symbol in Editor…", "Ctrl+Shift+."),
    ("recent", "Open Recent Folder…", "Ctrl+R"),
    ("lineUp", "Move Line Up", "Alt+Up"),
    ("lineDown", "Move Line Down", "Alt+Down"),
    ("copyUp", "Copy Line Up", "Shift+Alt+Up"),
    ("copyDown", "Copy Line Down", "Shift+Alt+Down"),
    ("deleteLine", "Delete Line", "Ctrl+Shift+K"),
    ("comment", "Toggle Line Comment", "Ctrl+/"),
    ("joinLines", "Join Lines", ""),
    ("matchBracket", "Go to Bracket", "Ctrl+M"),
    ("selectLine", "Select Line", "Ctrl+L"),
    ("trimTrailing", "Trim Trailing Whitespace", ""),
    (
        "workbench.action.terminal.openNativeConsole",
        "Terminal: Open New External Terminal",
        "",
    ),
    ("termQuick", "Terminal: Switch Active Terminal…", ""),
    ("newTerm", "Terminal: New Session", "Ctrl+Shift+`"),
    ("newPanelTerm", "Terminal: New Terminal in Panel", ""),
    (
        "termProfilePanel",
        "Terminal: New Terminal in Panel With Profile…",
        "",
    ),
    ("termNewWindow", "Terminal: New Terminal in New Window", ""),
    (
        "termToWindow",
        "Terminal: Move Terminal into New Window",
        "",
    ),
    ("termNewEditor", "Terminal: New Terminal in Editor", ""),
    (
        "termNewEditorSide",
        "Terminal: New Terminal in Editor to the Side",
        "",
    ),
    (
        "termToEditorSide",
        "Terminal: Move Terminal into Side Editor",
        "",
    ),
    (
        "termProfileEditor",
        "Terminal: New Terminal in Editor With Profile…",
        "",
    ),
    (
        "termToEditor",
        "Terminal: Move Terminal into Editor Area",
        "",
    ),
    ("termToPanel", "Terminal: Move Terminal into Panel", ""),
    (
        "termRunSelected",
        "Terminal: Run Selected Text in Active Terminal",
        "",
    ),
    (
        "termRunFile",
        "Terminal: Run Active File in Active Terminal",
        "",
    ),
    ("termSendSequence", "Terminal: Send Sequence…", ""),
    ("termProfileNew", "Terminal: New Terminal With Profile…", ""),
    (
        "termProfileSplit",
        "Terminal: Split Terminal With Profile…",
        "",
    ),
    (
        "termProfileDefault",
        "Terminal: Select Default Profile…",
        "",
    ),
    ("nextTerm", "Terminal: Next Session", "Ctrl+PageDown"),
    ("splitTerm", "Terminal: Split Right", "Ctrl+Shift+5"),
    ("joinTerm", "Terminal: Unsplit Sessions", ""),
    ("leftTerm", "Terminal: Focus Left Pane", "Alt+Left"),
    ("rightTerm", "Terminal: Focus Right Pane", "Alt+Right"),
    ("prevTerm", "Terminal: Previous Session", "Ctrl+PageUp"),
    ("debug", "Show Run and Debug", "Ctrl+Shift+D"),
    ("debugStart", "Debug: Start or Continue", "F5"),
    ("debugChoose", "Debug: Choose Executable…", ""),
    ("debugStop", "Debug: Stop", "Shift+F5"),
    ("debugRestart", "Debug: Restart Session", "Ctrl+Shift+F5"),
    ("debugPause", "Debug: Pause", "F6"),
    ("debugNext", "Debug: Step Over", "F10"),
    ("debugRunToCursor", "Debug: Run to Cursor", "Ctrl+F10"),
    ("debugCancelRunTo", "Debug: Cancel Run to Cursor", ""),
    ("debugStepBack", "Debug: Step Back", ""),
    ("debugReverseContinue", "Debug: Reverse Continue", ""),
    ("debugRestartFrame", "Debug: Restart Frame", ""),
    ("debugIn", "Debug: Step Into", "F11"),
    (
        "debugStepIntoTarget",
        "Debug: Step Into Target…",
        "Ctrl+F11",
    ),
    ("debugOut", "Debug: Step Out", "Shift+F11"),
    ("debugBreak", "Debug: Toggle Breakpoint", "F9"),
    ("debugInline", "Debug: Toggle Inline Breakpoint", "Shift+F9"),
    (
        "debugInlineCandidates",
        "Debug: Toggle Inline Breakpoint Candidates",
        "",
    ),
    ("debugClear", "Debug: Clear All Breakpoints", ""),
    ("debugEnableAll", "Debug: Enable All Breakpoints", ""),
    ("debugDisableAll", "Debug: Disable All Breakpoints", ""),
    ("debugMute", "Debug: Toggle Breakpoint Activation", ""),
    ("gitBranches", "Git: Switch Branch…", ""),
    ("gitRepositories", "Git: Switch Repository…", ""),
    (
        "scm.openInIntegratedTerminal",
        "Git: Open Repository in Integrated Terminal",
        "",
    ),
    (
        "scm.openInTerminal",
        "Git: Open Repository in External Terminal",
        "",
    ),
    ("gitOverview", "Git: Show Repository Overview", ""),
    ("gitOverviewAll", "Git: Show All Repositories", ""),
    ("gitOverviewOnly", "Git: Show Only Active Repository", ""),
    (
        "gitOverviewFile",
        "Git: Reveal Active File in Repository Overview",
        "",
    ),
    ("gitRescan", "Git: Rescan Repositories", ""),
    (
        "gitSortRepositories",
        "Git: Toggle Repository Sort by Name or Path",
        "",
    ),
    (
        "gitFileRepository",
        "Git: Select Repository of Active File",
        "",
    ),
    ("gitCreate", "Git: Create Branch…", ""),
    ("gitBranchFrom", "Git: Create Branch From…", ""),
    ("gitCheckoutDetached", "Git: Checkout Detached…", ""),
    ("gitMerge", "Git: Merge into Current Branch…", ""),
    ("gitRebase", "Git: Rebase Current Branch onto…", ""),
    ("gitRebaseContinue", "Git: Continue Rebase", ""),
    ("gitRebaseSkip", "Git: Skip Current Rebase Commit…", ""),
    ("gitRebaseAbort", "Git: Abort Rebase…", ""),
    ("gitCherryPick", "Git: Cherry-pick Commit…", ""),
    ("gitMergeContinue", "Git: Continue Merge", ""),
    ("gitMergeAbort", "Git: Abort Merge…", ""),
    ("gitCherryPickContinue", "Git: Continue Cherry-pick", ""),
    ("gitCherryPickAbort", "Git: Abort Cherry-pick…", ""),
    ("gitResolveConflict", "Git: Open Next Conflict", ""),
    ("gitStashMenu", "Git: Stash Actions…", ""),
    ("gitStash", "Git: Stash Changes…", ""),
    (
        "gitStashIncludeUntracked",
        "Git: Stash Including Untracked…",
        "",
    ),
    ("gitStashStaged", "Git: Stash Staged Changes…", ""),
    ("gitStashView", "Git: View Stash…", ""),
    ("gitStashApply", "Git: Apply Stash…", ""),
    ("gitStashPop", "Git: Pop Stash…", ""),
    ("gitStashDrop", "Git: Drop Stash…", ""),
    ("gitStashApplyLatest", "Git: Apply Latest Stash", ""),
    ("gitStashPopLatest", "Git: Pop Latest Stash", ""),
    ("gitStashDropAll", "Git: Drop All Stashes…", ""),
    ("gitStashApplyEditor", "Git: Apply Previewed Stash", ""),
    ("gitStashPopEditor", "Git: Pop Previewed Stash", ""),
    ("gitStashDropEditor", "Git: Drop Previewed Stash…", ""),
    ("gitReturnBranch", "Git: Return to Previous Branch", ""),
    ("gitRenameBranch", "Git: Rename Branch…", ""),
    ("gitCreateTag", "Git: Create Tag…", ""),
    ("gitDeleteTag", "Git: Delete Tag…", ""),
    ("gitDelete", "Git: Delete Merged Branch…", ""),
    ("gitPush", "Git: Push", ""),
    ("gitPull", "Git: Pull (Fast-forward Only)", ""),
    ("gitPullRebase", "Git: Pull with Rebase", ""),
    ("gitSync", "Git: Sync (Pull and Push)", ""),
    ("gitSyncRebase", "Git: Sync with Rebase (Pull and Push)", ""),
    ("gitFetch", "Git: Fetch", ""),
    ("gitFetchAll", "Git: Fetch All…", ""),
    ("gitFetchPrune", "Git: Fetch and Prune…", ""),
    ("gitFetchRef", "Git: Fetch Branch…", ""),
    ("gitFetchResults", "Git: Show Fetch Results", ""),
    (
        "gitCancelFetch",
        "Git: Stop Fetch After Current Operation",
        "",
    ),
    ("gitReviewPrune", "Git: Review Stale Tracking Branches…", ""),
    ("gitRemotes", "Git: Remote Actions…", ""),
    ("gitAddRemote", "Git: Add Remote…", ""),
    ("gitRenameRemote", "Git: Rename Remote…", ""),
    ("gitRemoveRemote", "Git: Remove Remote…", ""),
    ("gitFetchFrom", "Git: Fetch From…", ""),
    ("gitPushTo", "Git: Push To…", ""),
    ("gitPublish", "Git: Publish Branch…", ""),
    ("gitPullFrom", "Git: Pull From (Fast-forward Only)…", ""),
    ("scm", "Source Control", "Ctrl+Shift+G"),
    ("gitRefresh", "Git: Refresh", ""),
    ("split", "Split Editor Right", "Ctrl+\\"),
    ("join", "Join Editor Groups", "Ctrl+Shift+\\"),
    ("compare", "Compare Left and Right Editors", ""),
    ("compareDisk", "Compare Active File with Disk", ""),
    ("leftPane", "Focus Left Editor", "Ctrl+1"),
    ("rightPane", "Focus Right Editor", "Ctrl+2"),
    ("rename", "Rename Symbol", "F2"),
    ("references", "Find All References", ""),
    (
        "editor.action.goToReferences",
        "Go to References",
        "Shift+F12",
    ),
    (
        "editor.action.referenceSearch.trigger",
        "Peek References",
        "",
    ),
    ("editor.action.peekDefinition", "Peek Definition", "Alt+F12"),
    (
        "editor.action.revealDefinitionAside",
        "Open Definition to the Side",
        "Ctrl+K F12",
    ),
    ("editor.action.revealDeclaration", "Go to Declaration", ""),
    ("editor.action.peekDeclaration", "Peek Declaration", ""),
    (
        "editor.action.goToImplementation",
        "Go to Implementations",
        "Ctrl+F12",
    ),
    (
        "editor.action.peekImplementation",
        "Peek Implementations",
        "Ctrl+Shift+F12",
    ),
    (
        "editor.action.goToTypeDefinition",
        "Go to Type Definition",
        "",
    ),
    (
        "editor.action.peekTypeDefinition",
        "Peek Type Definition",
        "",
    ),
    (
        "editor.gotoNextSymbolFromResult",
        "Go to Next Symbol from Result",
        "F12",
    ),
    (
        "editor.gotoNextSymbolFromResult.cancel",
        "Cancel Symbol Navigation",
        "Esc",
    ),
    ("goToNextReference", "Go to Next Reference", "F4"),
    (
        "goToPreviousReference",
        "Go to Previous Reference",
        "Shift+F4",
    ),
    (
        "togglePeekWidgetFocus",
        "Toggle Peek Window Focus",
        "Ctrl+K F2",
    ),
    ("closeReferenceSearch", "Close References Peek", "Esc"),
    ("fold", "Toggle Fold", "Ctrl+Shift+["),
    ("unfold", "Unfold", "Ctrl+Shift+]"),
    ("foldAll", "Fold All", ""),
    ("unfoldAll", "Unfold All", ""),
    ("new", "New File", "Ctrl+N"),
    ("open", "Open File…", "Ctrl+O"),
    ("folder", "Open Folder…", "Ctrl+Shift+O"),
    ("save", "Save", "Ctrl+S"),
    ("saveAs", "Save As…", "Ctrl+Shift+S"),
    ("close", "Close Editor", "Ctrl+W"),
    ("quick", "Go to File…", "Ctrl+P"),
    ("search", "Search in Files", "Ctrl+Shift+F"),
    ("find", "Find", "Ctrl+F"),
    ("replace", "Replace", "Ctrl+H"),
    ("goto", "Go to Line…", "Ctrl+G"),
    ("explorer.undo", "Explorer: Undo File Operation", "Ctrl+Z"),
    ("explorer.redo", "Explorer: Redo File Operation", "Ctrl+Y"),
    ("toggleFindInSelection", "Find: Find in Selection", "Alt+L"),
    ("undo", "Undo", "Ctrl+Z"),
    ("redo", "Redo", "Ctrl+Y"),
    ("sidebar", "Toggle Sidebar", "Ctrl+B"),
    ("explorer", "Show Explorer", "Ctrl+Shift+E"),
    ("outlineFocus", "Outline: Focus and Find", "Ctrl+Shift+Y"),
    ("outlineToggle", "Outline: Toggle View", ""),
    ("outlineReveal", "Outline: Reveal Current Symbol", ""),
    ("outlineFollow", "Outline: Toggle Follow Cursor", ""),
    ("outlineSort", "Outline: Cycle Sort Order", ""),
    ("outlinePosition", "Outline: Sort by Position", ""),
    ("outlineName", "Outline: Sort by Name", ""),
    ("outlineKind", "Outline: Sort by Kind", ""),
    ("outlineFilter", "Outline: Toggle Filter on Type", ""),
    ("outlineFuzzy", "Outline: Toggle Fuzzy Match", ""),
    ("outlineCollapse", "Outline: Collapse or Expand All", ""),
    ("outlineRefresh", "Outline: Refresh Document Symbols", ""),
    ("refresh", "Refresh Explorer", ""),
    ("complete", "Trigger Completion", "Ctrl+Space / Ctrl+J"),
    ("definition", "Go to Definition", "F12"),
    ("callHierarchy", "Show Call Hierarchy", "Shift+Alt+H"),
    ("typeHierarchy", "Show Type Hierarchy", "Shift+Alt+T"),
    ("highlightNext", "Go to Next Symbol Occurrence", "F7"),
    (
        "highlightPrev",
        "Go to Previous Symbol Occurrence",
        "Shift+F7",
    ),
    ("back", "Go Back", "Alt+Left"),
    ("problems", "Toggle Problems", "Ctrl+Shift+M"),
    ("problemFocus", "Problems: Focus Filter", ""),
    ("problemRefresh", "Problems: Refresh Diagnostics", ""),
    ("problemActive", "Problems: Toggle Active File Only", ""),
    ("problemTable", "Problems: Toggle Table View", ""),
    ("problemSort", "Problems: Toggle Sort by Position", ""),
    ("problemCollapse", "Problems: Collapse or Expand All", ""),
    ("problemClear", "Problems: Clear Filters", ""),
    ("nextProblem", "Next Problem", "F8"),
    (
        "problemPreview",
        "Problems: View Selected Problem in Editor",
        "",
    ),
    (
        "editor.action.marker.next",
        "Go to Next Problem in Editor",
        "Alt+F8",
    ),
    (
        "editor.action.marker.prev",
        "Go to Previous Problem in Editor",
        "Shift+Alt+F8",
    ),
    (
        "editor.action.marker.nextInFiles",
        "Go to Next Problem in Files",
        "",
    ),
    (
        "editor.action.marker.prevInFiles",
        "Go to Previous Problem in Files",
        "",
    ),
    ("editor.action.marker.show", "View Problem at Cursor", ""),
    ("closeMarkersNavigation", "Close Problem Preview", "Esc"),
    ("prevProblem", "Previous Problem", "Shift+F8"),
    ("restartLsp", "Restart Language Servers", ""),
    ("terminal", "Toggle Terminal", "Ctrl+`"),
    ("focusTerminal", "Terminal: Focus Terminal", ""),
    ("clearTerm", "Clear Terminal", ""),
    ("termRename", "Terminal: Rename", ""),
    ("termResetName", "Terminal: Reset Name", ""),
    (
        "termSizeToContentWidth",
        "Terminal: Toggle Size to Content Width",
        "",
    ),
    ("termChangeIcon", "Terminal: Change Icon", ""),
    (
        "termToggleVisibility",
        "Terminal: Toggle Command Decorations Visibility…",
        "",
    ),
    (
        "termShowQuickFixes",
        "Terminal: Show Quick Fixes…",
        "Ctrl+.",
    ),
    (
        "termToggleCommandGuide",
        "Terminal: Toggle Command Guide",
        "",
    ),
    ("termChangeColor", "Terminal: Change Color", ""),
    ("termSelectAll", "Terminal: Select All", "Ctrl+Shift+L"),
    (
        "termCopySelectionAsHtml",
        "Terminal: Copy Selection as HTML",
        "",
    ),
    ("termPaste", "Terminal: Paste", "Ctrl+Shift+V"),
    ("termFontZoomIn", "Terminal: Increase Font Size", ""),
    ("termFontZoomOut", "Terminal: Decrease Font Size", ""),
    ("termFontZoomReset", "Terminal: Reset Font Size", ""),
    (
        "termScrollUp",
        "Terminal: Scroll Up (Line)",
        if cfg!(target_os = "macos") {
            "Cmd+Alt+PageUp"
        } else if cfg!(windows) {
            "Ctrl+Alt+PageUp"
        } else {
            "Ctrl+Shift+Up"
        },
    ),
    (
        "termScrollDown",
        "Terminal: Scroll Down (Line)",
        if cfg!(target_os = "macos") {
            "Cmd+Alt+PageDown"
        } else if cfg!(windows) {
            "Ctrl+Alt+PageDown"
        } else {
            "Ctrl+Shift+Down"
        },
    ),
    (
        "termScrollUpPage",
        "Terminal: Scroll Up (Page)",
        "Shift+PageUp",
    ),
    (
        "termScrollDownPage",
        "Terminal: Scroll Down (Page)",
        "Shift+PageDown",
    ),
    (
        "termScrollToTop",
        "Terminal: Scroll to Top",
        if cfg!(target_os = "macos") {
            "Cmd+Home"
        } else if cfg!(windows) {
            "Ctrl+Home"
        } else {
            "Shift+Home"
        },
    ),
    (
        "termScrollToBottom",
        "Terminal: Scroll to Bottom",
        if cfg!(target_os = "macos") {
            "Cmd+End"
        } else if cfg!(windows) {
            "Ctrl+End"
        } else {
            "Shift+End"
        },
    ),
    #[cfg(target_os = "linux")]
    ("termPasteSelection", "Terminal: Paste Selection", ""),
    (
        "termResetPasteWarning",
        "Terminal: Reset Multiline Paste Warning",
        "",
    ),
    (
        "termCopySelection",
        "Terminal: Copy Selection",
        "Ctrl+Shift+C",
    ),
    (
        "termCopyAndClear",
        "Terminal: Copy and Clear Selection",
        if cfg!(windows) {
            "Ctrl+C with selection"
        } else {
            ""
        },
    ),
    ("termClearSelection", "Terminal: Clear Selection", "Esc"),
    ("termFind", "Terminal: Find in Scrollback", "Ctrl+F"),
    ("termNext", "Terminal: Find Next", "F3"),
    (
        "termOpenMatch",
        "Terminal: Open Link at Find Match",
        "Ctrl+Enter in Terminal Find",
    ),
    ("termPrev", "Terminal: Find Previous", "Shift+F3"),
    ("termMarkPrev", "Terminal: Previous Command", "Ctrl+Up"),
    ("termMarkNext", "Terminal: Next Command", "Ctrl+Down"),
    ("termHistory", "Terminal: Recent Commands", "Ctrl+Shift+R"),
    (
        "termApplyAutoReplies",
        "Terminal: Review and Apply Auto Replies…",
        "",
    ),
    (
        "termDisableAutoReplies",
        "Terminal: Disable Auto Replies",
        "",
    ),
    ("termRecentCommand", "Terminal: Run Recent Command…", ""),
    (
        "termEnableNotifications",
        "Terminal: Enable Terminal Notifications",
        "",
    ),
    (
        "termDisableNotifications",
        "Terminal: Disable Terminal Notifications",
        "",
    ),
    (
        "termDisableInitialHint",
        "Terminal: Disable Initial Hint",
        "",
    ),
    (
        "termTriggerSuggest",
        "Terminal: Trigger Suggest",
        "Ctrl+Space",
    ),
    (
        "termToggleStickyScroll",
        "Terminal: Toggle Sticky Scroll",
        "",
    ),
    (
        "termRecentDirectory",
        "Terminal: Go to Recent Directory…",
        "",
    ),
    (
        "termClearPrevious",
        "Terminal: Clear Previous Session History",
        "",
    ),
    ("restartTerm", "Restart Terminal", ""),
    ("killTerm", "Kill Terminal", ""),
    ("next", "Next Editor", "Ctrl+Tab"),
    ("prev", "Previous Editor", "Ctrl+Shift+Tab"),
];

#[derive(Clone, Copy, Eq, PartialEq, Hash)]
pub enum RefPick {
    Waiting,
    All,
    Current,
    Toggle(usize),
    Apply,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum TerminalCopy {
    Command,
    Output,
    CommandAndOutput,
    OutputAsHtml,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum RecentOp {
    ShellFile,
    ChooseFile,
    EditCopy,
    Reload,
    Output,
    Open,
    Copy(TerminalCopy),
    Edit,
    Run,
    Insert,
    Pin,
    Remove,
    Back,
    Fuzzy,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RecentInfo {
    pub file: bool,
    pub output: bool,
    pub exit: Option<i32>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum QuickTarget {
    Panel(u64),
    Editor(u64),
    New,
    Profile,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum QuickOp {
    Open,
    Background,
    Rename,
    Kill,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct QuickPick {
    pub serial: u64,
    pub target: QuickTarget,
    /// Unicode scalar indices into the displayed label, in display order.
    pub highlights: Vec<usize>,
    pub color: Option<&'static str>,
}

#[derive(Clone, Eq, PartialEq, Hash)]
pub enum Action {
    TerminalQuick(QuickPick, QuickOp),
    TerminalProfile(u64, usize),
    TerminalSend(u64),
    TermSuggest(u64, usize),
    TermSuggestDetails(u64),
    TermRecent(u64, usize, RecentOp),
    TerminalMenu(u64, &'static str),
    TerminalTabMenu(u64, i32, i32),
    TerminalAppearance(u64, usize),
    EditorTheme(u64, usize),
    Extension(u64, usize),
    TerminalDecoration(u64, bool),
    TerminalFix(u64, usize),
    TerminalNotice(u64, ui::NoticeOp),
    TerminalHistoryCopy(u64, usize, TerminalCopy),
    TerminalHistory(u64, usize),
    TerminalHistoryBack(u64),
    TerminalHistoryNotice,
    GitStash(u64, usize),
    GitRefEdit(u64, usize),
    GitRefNotice,
    GitRemote(u64, usize),
    GitRemoteEdit(u64, usize),
    GitStopFetch(u64),
    GitFetchDetail(String, String),
    GitRemoteNotice,
    Overview(u64, usize, &'static str),
    Artifact(u64, String, &'static str),
    Console(u64, Option<u64>, &'static str),
    ConsoleSuggest(u64, usize),
    ConsoleCaret(u64, Option<(usize, usize)>),
    Process(u64, Option<devet_processes::Identity>, &'static str),
    ScmTree(u64, crate::git::Group, PathBuf, &'static str),
    Repository(u64, PathBuf),
    RepositoryTerminal(u64, PathBuf, Option<bool>),
    DebugHover(u64, u64, &'static str),
    DebugHoverTree(u64, u64, crate::dap::VariableAction),
    Gutter(u64, GutterAction),
    Problem(u64, usize, &'static str),
    Outline(u64, usize, &'static str),
    Lens(u64),
    LensMenu(u64),
    DocumentLink(u64, usize),
    Hierarchy(u64, usize, bool),
    Inlay(u64, usize, &'static str),
    HistoryRef(u64, RefPick),
    HistoryEnd(u64, usize),
    HistoryMenu(crate::git::Action, HistoryCommand),
    CommitCaret(u64, bool, String, usize, usize),
    File(FileAction),
    LocalPick(local_history::Pick),
    Timeline(u64, devet_storage::local_history::Entry),
    Review(u64, bool),
    ReviewProblems(u64),
    PasteOneLine(u64),
    PasteRemember(u64),
    ReviewEdit(u64, usize),
    ReviewGroup(u64, bool),
    ReviewFold(u64, usize, bool),
    ReviewDiff(u64, usize),
    ReviewTab(u64, usize, bool),
    ReviewHunk(u64, i8),
    ReviewBack(u64),
    ReviewSingle(u64),
    Launch(u64, usize),
    Folder(PathBuf),
    EditDebugValue(u64, crate::dap::PausedAt, crate::dap::ValueTarget),
    SubmitDebugValue(u64),
    DebugValuePage(u64, String, usize),
    WatchAction(u64, u64, String, &'static str),
    WatchDrop(u64, u64, String, String, bool),
    WatchScroll,
    WatchMenu(u64, Option<crate::dap::PausedAt>, u64, usize, u64),
    WatchCommand(u64, &'static str),
    WatchPick(u64, usize, Option<usize>, u64),
    WatchPage(u64, String, usize),
    InspectPage(u64, String, usize),
    WatchTree(
        u64,
        crate::dap::PausedAt,
        u64,
        u64,
        u64,
        crate::dap::VariableAction,
    ),
    DebugVariable(u64, crate::dap::PausedAt, u64, crate::dap::VariableAction),
    DebugVariableMenu(u64, crate::dap::PausedAt, u64),
    VariableCommand(u64, crate::dap::PausedAt, u64, &'static str),
    VariablePage(u64, crate::dap::PausedAt, String, usize),
    SubmitWatch(u64),
    CopyStack(u64, crate::dap::StackKey),
    DebugStack(u64, crate::dap::StackKey, crate::dap::StackAction),
    DebugScript(u64, u64, Option<usize>),
    ScriptPage(u64, u64, String, usize),
    DebugMotion(u64, Option<crate::dap::PausedAt>, &'static str),
    DebugStepTarget(u64, crate::dap::PausedAt, u64, i64),
    DebugStepNotice,
    DebugLazy(u64, &'static str),
    TriggerPoint(u64, usize),
    SourcePoint(u64, PathBuf, usize, crate::dap::PointOptions, Option<bool>),
    InlinePoint(
        u64,
        PathBuf,
        usize,
        usize,
        crate::dap::PointOptions,
        Option<bool>,
    ),
    Scm(crate::git::Action),
    Merge(u64, &'static str),
    MergeBlock(u64, usize, &'static str),
    MergePoint(u64, usize, bool),
    MergeDraft(u64, PathBuf),
    MergeJump(u64, usize),
    MergeAutomatic(u64, usize),
    MergeMenu(u64, &'static str),
    MergeMore(u64, usize),
    Cmd(String),
    Resize,
    MeasureTerminal,
    Pick(u64, usize),
    SignatureCycle(u64, bool),
    Focused(Focus),
    FieldChanged(Focus),
    Needle(String),
    Replacement(String),
    Toggle(PathBuf),
    Open(PathBuf, Option<(usize, usize)>),
    TerminalDocument {
        title: Option<String>,
        text: String,
    },
    Navigate(crate::language::Location),
    Select(u64),
    Close(u64),
    Search(String),
    SearchField(Focus, String),
    PreviewRow(u64, usize, bool),
    PreviewMatch(u64, usize, usize, bool),
    PreviewPage(u64, usize, usize),
    Filter(String),
}
enum Message {
    Extensions(extension_manager::Complete),
    ThemeLibrary(theme_library::Library, theme_library::Library),
    SearchEditor(search_editor::Complete),
    ExternalTerminal(PathBuf, Result<usize, String>),
    FieldFocus(Focus, std::sync::Weak<()>),
    Overview(u64, crate::git::overview::Batch),
    ScmCounts(Arc<()>, Vec<(PathBuf, usize)>),
    Processes(u64, Result<Vec<devet_processes::Process>, String>),
    Repositories(u64, Result<crate::git::Discovery, String>),
    LinksScanned(u64, Vec<devet_editor::links::Link>),
    HoverDue(u64),
    EmbeddedHoverDue(u64),
    SignatureDue(u64),
    DefinitionSource(u64, Result<String, String>),
    WatchScrollDue(u64),
    ConsoleDue(u64),
    ConsoleFilterDue(u64),
    Job(u64),
    Cases(u64, Result<tasks::SourceScan, String>),
    ContinuousScan(Box<tasks::ScanResult>),
    Preview(u64, Result<Vec<workspace::FileReplacement>, String>),
    Checked(u64, Result<Vec<(usize, String)>, String>),
    Quick(quick_diff::ResultSet),
    Disk(u64, workspace::DiskEvents),
    LanguageSettings,
    Loaded(u64, Vec<disk::Reading>),
    Local(local_history::Update),
    FileDone(Box<explorer::Completed>),
    FileParticipantTimeout(u64),
    Debug(u64, Box<crate::dap::Snapshot>),
    RestartReady(u64),
    FileComparison(Box<file_compare::Completed>),
    Comparison(u64, Result<(String, crate::git::Patch), String>),
    Scm(crate::git::Event),
    FetchProgress(u64, String),
    HistoryChildren(PathBuf, crate::git::Event),
    MergeLoaded(u64, Result<crate::git::merge::Merge, String>),
    MergeChecked(u64, Result<(), String>),
    MergeCompared(u64, Result<crate::git::merge_compare::Comparison, String>),
    Action(Action),
    Bounds(bool, Rect),
    HierarchyBounds(u64, Rect),
    Language(u64, crate::lsp::Event),
    AutoLink(u64),
    ReferenceSource(u64, usize, Result<String, String>),
    SymbolFlash(u64),
    HierarchyPreview(u64, u64, crate::language::Location, Result<String, String>),
    Term(u64, crate::terminal::Event),
    TermRunTimeout(u64),
    ShellHistory(
        u64,
        u64,
        Result<crate::terminal::shell_history::FileHistory, String>,
    ),
    TermHits(panel::SearchDone),
    TermSuggestions(u64, Vec<crate::terminal::completion::Item>),
    TermFlash(u64, u64),
    TermBlink(u64),
    TermDimensions(std::time::Instant),
    TerminalTimeout(std::time::Instant),
    TerminalListener(u64, u16, Result<devet_processes::ports::Listener, String>),
    ListenerStopped(u64, u64, Result<String, String>),
    TermDrag(std::sync::Weak<()>),
    TermBounds(usize, u64, bool, Rect),
    Results(u64, Result<Vec<Hit>, String>),
    Index(u64, Vec<PathBuf>),
}

#[derive(Clone)]
pub struct Bus {
    tx: mpsc::Sender<Message>,
    wake: Arc<OnceLock<EventLoopProxy>>,
}
impl Bus {
    #[cfg(test)]
    pub(crate) fn for_ui_tests() -> Self {
        let (tx, _) = mpsc::channel();
        Self {
            tx,
            wake: Arc::default(),
        }
    }
    pub fn field_focus(&self, target: Focus, owner: &Arc<()>) {
        self.post(Message::FieldFocus(target, Arc::downgrade(owner)));
    }
    pub fn send(&self, action: Action) {
        self.post(Message::Action(action));
    }
    fn post(&self, message: Message) {
        if self.tx.send(message).is_ok()
            && let Some(w) = self.wake.get()
        {
            w.wake_up();
        }
    }
}

#[derive(Copy, Clone, Debug, Hash, PartialEq, Eq)]
pub enum Focus {
    Explorer,
    Watch,
    Overview,
    Refs,
    Console,
    ConsoleFind,
    ConsoleFilter,
    Processes,
    Outline,
    Problems,
    Inlay,
    Hierarchy,
    Commit,
    Diff,
    SnapshotFind,
    Code,
    Search,
    SearchReplace,
    EditorQuery,
    EditorInclude,
    EditorExclude,
    EditorContext,
    Include,
    Exclude,
    Palette,
    Find,
    Replace,
    Terminal,
    TermFind,
}

struct App {
    auxiliary: bool,
    main_bus: Option<Bus>,
    has_terminal_windows: bool,
    window_action: Option<WindowAction>,
    problems: problem_panel::Panel,
    outline: outline_pane::Pane,
    hover: pointer_hover::State,
    minimap_hidden: bool,
    inlays_hidden: bool,
    lenses_hidden: bool,
    links_hidden: bool,
    sticky_hidden: bool,
    debug_values_hidden: bool,
    crumbs: breadcrumbs::Navigation,
    rectangles: [crate::kernel::Rectangle; 2],
    snippets: snippets::Picker,
    merge: merge::State,
    jobs: tasks::Jobs,
    batch: replace_files::Batch,
    quick: quick_diff::QuickDiff,
    files: explorer::Explorer,
    compare_source: Option<PathBuf>,
    editor_options: editor_options::Settings,
    theme_picker: editor_theme::Picker,
    extensions: extension_manager::State,
    extension_home: Option<PathBuf>,
    theme_monitor: Option<theme_library::Monitor>,
    workbench_theme: workbench_theme::Sheet,
    host_theme: host_theme::Host,
    theme_library: theme_library::Library,
    search_editors: search_editor::State,
    search_history: search_history::History,
    find_scope: std::cell::RefCell<find::ScopeState>,
    disk: disk::Monitor,
    review: Option<Review>,
    server_edit: Option<services::ServerEdit>,
    review_id: u64,
    refactor_view: review::RefactorView,
    key_file: Option<PathBuf>,
    user_settings: Option<PathBuf>,
    bindings: devet_config::keys::Bindings,
    store: Option<devet_storage::Store>,
    local: local_history::LocalHistory,
    recent: Vec<PathBuf>,
    profiles: debugger::Profiles,
    debug: debugger::Debugger,
    gutter: debugger::Gutter,
    console: debugger::ConsolePanel,
    processes: debugger::Explorer,
    comparison: u64,
    scm: scm::Scm,
    panes: panes::Panes,
    ui: Ui,
    services: services::Services,
    bottom: panel::Panel,
    bus: Bus,
    rx: mpsc::Receiver<Message>,
    root: PathBuf,
    tabs: Tabs,
    expanded: HashSet<PathBuf>,
    listing: HashMap<PathBuf, Vec<Entry>>,
    panel: &'static str,
    index: Vec<PathBuf>,
    index_version: u64,
    search_version: u64,
    searching: bool,
    scope: Scope,
    bounds: Rect,
    editors: HashMap<u64, Editor>,
    closed_history: closed_history::Cache,
    focus: Focus,
    command_origin: Focus,
    choice: usize,
    quit: bool,
}

fn name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

pub(crate) fn file_language(path: &Path) -> String {
    services::language_id(crate::model::language(path))
}

fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

impl App {
    fn status(&self, message: impl Into<String>) {
        set(self.ui.status, message.into());
    }
    fn focus(&mut self, focus: Focus) {
        self.set_workbench_focus(focus, true);
    }

    fn set_workbench_focus(&mut self, focus: Focus, request_native: bool) {
        let focus = if focus == Focus::Code && self.terminal_editor_id().is_some() {
            Focus::Terminal
        } else {
            focus
        };
        if focus != Focus::Terminal {
            self.hide_term_suggest();
        }
        if self.process_open() && focus != Focus::Processes {
            return;
        }
        if focus != Focus::Console {
            self.dismiss_console_suggestions();
        }
        if focus != Focus::Code {
            self.cancel_definition();
            self.cancel_link_request();
            self.dismiss_hover();
            self.dismiss_embedded_help();
            self.bindings.cancel();
        }
        let terminal = self.focus == Focus::Terminal || focus == Focus::Terminal;
        let tree = self.focus == Focus::Explorer || focus == Focus::Explorer;
        self.focus = focus;
        if tree {
            self.tree_focus_marker();
        }
        self.ui.debug.watch_focused(focus == Focus::Watch);
        if terminal {
            self.term_frame();
        }
        if !request_native {
            return;
        }
        let node = match focus {
            Focus::Watch => self.ui.debug.watch_node(),
            Focus::Console => self.ui.debug.console.input,
            Focus::ConsoleFind => self.ui.debug.console.find,
            Focus::ConsoleFilter => self.ui.debug.console.filter_node,
            Focus::Processes => self.ui.processes.input,
            Focus::Outline => self.ui.outline.node,
            Focus::Explorer => self.ui.tree_node,
            Focus::Problems => self.ui.tools.problems.node,
            Focus::Commit => self.ui.scm.commit_node,
            Focus::Refs => self.ui.scm.artifacts.node,
            Focus::Overview => self.ui.scm.overview.node,
            Focus::SnapshotFind => self.ui.snapshot.input,
            Focus::Diff if self.snapshot_open() => self.ui.snapshot.code,
            Focus::Diff if self.merge_editing() => self.ui.merge.ime,
            Focus::Diff => return,
            Focus::Code => self.ui.input,
            Focus::EditorQuery
            | Focus::EditorInclude
            | Focus::EditorExclude
            | Focus::EditorContext => self.ui.search_editor.node(focus),
            Focus::Search => self.ui.search_node,
            Focus::SearchReplace => self.ui.batch.replace_node,
            Focus::Include => self.ui.batch.include_node,
            Focus::Exclude => self.ui.batch.exclude_node,
            Focus::Palette => self.ui.picker_node,
            Focus::Find => self.ui.find_node,
            Focus::Replace => self.ui.replace_node,
            Focus::Terminal => self.ui.tools.panes[self.bottom.side()].ime,
            Focus::Hierarchy => self.ui.peek.focus,
            Focus::Inlay => self.ui.hint_view.focus,
            Focus::TermFind => self.ui.tools.find.node,
        };
        if let Some(id) = node.get_untracked() {
            let _ = self.scope.action(glory::render::Action::Focus(id));
        }
    }
    fn measure(&self) {
        self.measure_hierarchy();
        // Request the mounted scrollport on the same post-layout pass as the
        // editor panes. A query issued while creating widgets can miss it.
        let ui = self.ui;
        if let Some(id) = ui.tree_node.get_untracked() {
            let _ = self.scope.request(Query::Bounds(id), move |result| {
                if ui.tree_node.get_untracked() == Some(id) {
                    let bounds = match result {
                        Ok(QueryValue::Bounds(r)) if r.width > 0. && r.height > 0. => Some(r),
                        _ => None,
                    };
                    set(ui.tree_bounds, bounds);
                }
            });
        }
        let bus = self.bus.clone();
        for (right, node) in [(false, self.ui.code), (true, self.ui.peer_code)] {
            let Some(id) = node.get_untracked() else {
                continue;
            };
            let bus = bus.clone();
            let _ = self.scope.request(Query::Bounds(id), move |result| {
                if let Ok(QueryValue::Bounds(r)) = result
                    && r.width > 0.
                    && r.height > 0.
                {
                    bus.post(Message::Bounds(right, r));
                }
            });
        }
    }
    fn active(&mut self) -> Option<(&mut Document, &mut Editor)> {
        if self.terminal_editor_id().is_some() {
            return None;
        }
        let id = self.tabs.active?;
        let doc = self.tabs.docs.iter_mut().find(|d| d.id == id)?;
        Some((doc, self.editors.entry(id).or_default()))
    }
    fn sync_inlays(&mut self, peer: bool, reveal: bool) {
        let r = if peer { self.panes.bounds } else { self.bounds };
        let cols = viewport::columns(r.width, !self.minimap_hidden);
        let rows = viewport::rows(r.height);
        let hidden = self.inlays_hidden;
        let options = self.pane_options(peer);
        let range = {
            let current = if peer {
                self.peer_editor()
            } else {
                self.active().map(|(doc, ed)| (&*doc, ed))
            };
            let Some((doc, ed)) = current else {
                return;
            };
            options.apply(ed, doc, cols);
            if hidden {
                ed.set_inlays(doc, None);
                return;
            }
            let count = ed.row_count(doc);
            let top = ed.top.min(count.saturating_sub(rows));
            let top = if reveal {
                let cursor = ed.row_at(doc, ed.head);
                top.min(cursor).max(cursor.saturating_sub(rows - 1))
            } else {
                top
            };
            let Some(first) = ed.screen_row(doc, top) else {
                return;
            };
            let Some(last) = ed.screen_row(doc, (top + rows - 1).min(count - 1)) else {
                return;
            };
            (doc.id, first.line, last.line + 1)
        };
        let hints = self.inlays_for(range.0, range.1, range.2);
        if peer {
            if let Some((doc, ed)) = self.peer_editor() {
                ed.set_inlays(doc, hints);
            }
        } else if let Some((doc, ed)) = self.active() {
            ed.set_inlays(doc, hints);
        }
    }

    fn render(&mut self, reveal: bool) {
        self.sync_editor_tab_visibility();
        self.sync_search_editor();
        self.prepare_marker();
        self.prepare_test_peek();
        self.prepare_reference();
        self.sync_symbol_flash();
        self.validate_definition();
        self.sync_problem_file();
        self.validate_hierarchy();
        self.update_selection();
        self.update_highlights();
        self.validate_link_request();
        self.sync_links(false);
        self.sync_lenses(false);
        self.sync_inlays(false, reveal);
        self.update_inlay_actions();
        self.sync_crumbs(false);
        self.sync_debug_values(false);
        self.sync_test_marks(false);
        self.sync_outline();
        let minimap = !self.minimap_hidden;
        self.sync_quick();
        self.sync_inline_points();
        self.debug_marks();
        let (ui, r, focused) = (
            self.ui,
            self.bounds,
            self.focus == Focus::Code
                && !self.diff_open()
                && !self.reference_editing()
                && !self.hierarchy_editing(),
        );
        let find_ranges = self.find_ranges();
        let search_ranges = self.search_decorations(self.tabs.active);
        let theme = self.editor_options.theme.clone();
        if let Some((doc, ed)) = self.active() {
            let (line, column) = ed.cursor(doc);
            let selected = ed.selected(doc).chars().count();
            let suffix = if !ed.linked_ranges(doc).is_empty() {
                format!("  ·  Linked ×{}   Esc", ed.linked_ranges(doc).len())
            } else if ed.snippet_active(doc) {
                "  ·  Snippet   Tab / Shift+Tab".to_owned()
            } else if ed.selection_count() > 1 {
                format!("  ({} cursors)", ed.selection_count())
            } else if selected == 0 {
                String::new()
            } else {
                format!("  ({selected} selected)")
            };
            set(ui.cursor, format!("Ln {line}, Col {column}{suffix}"));
            ui.viewport
                .set_theme(&theme, services::language_id(&doc.language));
            ui.viewport.render_scoped(
                doc,
                ed,
                r.width,
                r.height,
                reveal,
                focused,
                minimap,
                find_ranges.as_deref().unwrap_or_default(),
                &search_ranges,
            );
        } else {
            ui.viewport.clear();
        }
        self.render_peer();
        self.resolve_lenses(false);
        self.sync_test_peek();
        self.sync_reference();
        self.render_hierarchy_editor();
        self.sync_marker();
        self.validate_hover();
        self.validate_embedded_help();
    }
    fn edited(&mut self) {
        self.document_edited(self.tabs.active.unwrap_or_default(), true);
    }
    fn document_edited(&mut self, id: u64, reveal: bool) {
        self.track_find_scope();
        self.track_points();
        if self.panel == "searching" {
            self.update_hits();
        }
        self.comparison += 1;
        self.hide_suggestions();
        self.sync_documents();
        self.mark_active();
        self.labels();
        if let Some(d) = self.tabs.docs.iter().find(|d| d.id == id) {
            self.status(if d.dirty() { "Modified" } else { "Ready" });
        }
        self.render(reveal);
    }
    fn layout(&self) {
        if self.panel != "debugging" {
            self.ui.debug.watch_focused(false);
        }
        let closed = if self.expanded.contains(&self.root) {
            ""
        } else {
            "folded"
        };
        let blank = if self.tabs.active.is_some() {
            ""
        } else {
            "blank"
        };
        let split = match (self.panes.other, self.panes.right) {
            (None, _) => "",
            (_, true) => "split active-right",
            (_, false) => "split active-left",
        };
        let diff = if self.snapshot_open() {
            "diffing snapshot-open"
        } else if self.merge_visible() {
            "diffing merging"
        } else if self.diff_open() {
            "diffing"
        } else {
            ""
        };
        set(
            self.ui.layout,
            format!("workbench {} {closed} {blank} {split} {diff}", self.panel),
        );
    }
    fn folder(&mut self, root: PathBuf) {
        let root = dunce::canonicalize(&root).unwrap_or(root);
        self.dismiss_extensions();
        self.dismiss_editor_theme();
        let changed = self.root != root;
        if changed {
            self.closed_history.clear();
            self.save_terminal_state();
            self.bottom.preserve_saved = false;
            self.remember();
            self.bottom.paste_never = false;
            self.merge.layout = Default::default();
        }
        self.profiles.reset();
        self.reset_jobs();
        self.reset_debugger();
        self.reset_scm();
        self.quick.invalidate();
        self.reset_services();
        self.lenses_hidden = false;
        self.links_hidden = false;
        self.services.linked_auto = false;
        self.services.skip_subwords = false;
        self.services.skip_whitespace = false;
        self.root = root;
        if changed {
            self.open_terminal_settings();
        } else {
            self.reload_terminal_settings();
        }
        self.load_workspace_lazy();
        self.reset_problem_panel();
        self.reset_outline();
        self.files = Default::default();
        self.compare_source = None;
        self.search_history = Default::default();
        let (options, search, icons, products) =
            editor_options::Settings::load(&self.root, self.host_theme, &self.theme_library);
        self.editor_options = options;
        self.problems.filter.by_position = self.editor_options.problem_position;
        self.search_editors = search;
        set(self.ui.file_icons, icons);
        set(self.ui.product_icons, products);
        self.workbench_theme.apply(&self.editor_options.theme);
        self.start_monitor();
        self.reset_local_history();
        self.expanded.clear();
        self.expanded.insert(self.root.clone());
        self.panel = "explorer";
        set(self.ui.root, name(&self.root));
        set(self.ui.tree_root, self.root.clone());
        self.search_version += 1;
        set(self.ui.query, String::new());
        self.reset_batch();
        set(self.ui.summary, "Search workspace files".into());
        set(self.ui.hits, vec![]);
        self.refresh();
        self.show(None);
    }
    fn refresh(&mut self) {
        self.refresh_index();
        let _ = self.scm_cmd("gitRescan");
    }
    fn refresh_index(&mut self) {
        self.listing.clear();
        self.index.clear();
        self.index_version += 1;
        let (version, root, bus) = (self.index_version, self.root.clone(), self.bus.clone());
        thread::spawn(move || bus.post(Message::Index(version, workspace::files(&root, 20_000))));
        self.tree();
    }
    fn tree(&mut self) {
        self.layout();
        let mut rows = Vec::new();
        let mut stack = vec![(self.root.clone(), 0, true)];
        while let Some((path, depth, dir)) = stack.pop() {
            let open = dir && self.expanded.contains(&path);
            if depth > 0 {
                let label = name(&path);
                let icon = if open {
                    "expanded"
                } else if dir {
                    "folder"
                } else {
                    ui::icon(&label)
                };
                rows.push(Item {
                    label,
                    detail: self.explorer_coverage(&path),
                    icon: icon.into(),
                    depth: depth - 1,
                    active: false,
                    action: if dir {
                        Action::Toggle(path.clone())
                    } else {
                        Action::Open(path.clone(), None)
                    },
                });
            }
            if !open {
                continue;
            }
            if !self.listing.contains_key(&path) {
                match workspace::list(&path) {
                    Ok(entries) => {
                        self.listing.insert(path.clone(), entries);
                    }
                    Err(e) => {
                        self.status(e);
                        continue;
                    }
                }
            }
            stack.extend(
                self.listing[&path]
                    .iter()
                    .rev()
                    .map(|e| (e.path.clone(), depth + 1, e.dir)),
            );
        }
        self.set_tree_rows(rows);
    }
    fn labels(&self) {
        let showing_file = self.terminal_editor_id().is_none();
        set(
            self.ui.tabs,
            self.tabs
                .docs
                .iter()
                .map(|d| Tab {
                    id: d.id,
                    title: self.disk.tab_title(d),
                    path: d.path.clone(),
                    language: services::language_id(&d.language),
                    active: showing_file && self.tabs.active == Some(d.id),
                    dirty: d.dirty(),
                })
                .collect(),
        );
    }
    fn show(&mut self, loc: Option<(usize, usize)>) {
        self.sync_disk_paths();
        self.sync_timeline(false);
        self.leave_terminal_editor();
        self.comparison += 1;
        if self.diff_open() {
            let _ = self.scm_cmd("closeDiff");
        }
        self.prepare_views();
        self.hide_suggestions();
        self.sync_documents();
        self.mark_active();
        self.labels();
        if self.tabs.active.is_none() {
            self.hide_find();
        } else if !self.ui.find_mode.get_untracked().is_empty() {
            self.sync_find_document();
        }
        if let Some(d) = self.tabs.current() {
            if let Some((line, col)) = loc {
                self.editors
                    .entry(d.id)
                    .or_default()
                    .jump(d, line, col, false);
            }
            set(self.ui.language, d.language.clone());
            set(
                self.ui.format,
                format!(
                    "UTF-8{}     {}",
                    if d.has_bom() { " BOM" } else { "" },
                    d.line_ending()
                ),
            );
            self.status(if d.dirty() { "Modified" } else { "Ready" });
        } else {
            for field in [self.ui.cursor, self.ui.language, self.ui.format] {
                set(field, String::new());
            }
            self.status("Ready");
        }
        self.reveal_tree_document();
        self.tree();
        self.focus(Focus::Code);
        self.render(loc.is_some());
    }
    fn open(&mut self, path: PathBuf, loc: Option<(usize, usize)>) -> Result<(), String> {
        if let Some(main) = &self.main_bus {
            main.send(Action::Open(path, loc));
            return Ok(());
        }
        if let Some(id) = self.tabs.find_path(&path) {
            self.tabs.select(id);
        } else {
            let raw = workspace::read(&path)?;
            self.open_buffer(path.clone(), raw);
        }
        self.expanded.extend(
            path.ancestors()
                .skip(1)
                .take_while(|p| p.starts_with(&self.root))
                .map(Path::to_owned),
        );
        self.show(loc);
        self.discover_editor_tests(false);
        Ok(())
    }
    fn save(&mut self, id: u64, save_as: bool) -> Result<bool, String> {
        if self.files.busy || self.git_writing() {
            return Err("Wait for Git to finish before saving".into());
        }
        let Some(doc) = self.tabs.docs.iter().find(|d| d.id == id) else {
            return Ok(false);
        };
        let target = if let Some(path) = &doc.path
            && !save_as
        {
            path.clone()
        } else {
            let Some(p) = FileDialog::new()
                .set_directory(&self.root)
                .set_file_name(match (doc.search_config(), &doc.path) {
                    (Some(cfg), None) => devet_search_document::suggest_name(&cfg.query),
                    _ => doc.title.clone(),
                })
                .save_file()
            else {
                return Ok(false);
            };
            dunce::canonicalize(&p).unwrap_or(p)
        };
        if doc.search_config().is_some() && !devet_search_document::is_search(&target) {
            return Err("Save search editors with the .code-search extension".into());
        }
        let owner = self.tabs.find_path(&target);
        if owner.is_some_and(|other| other != id) {
            return Err("File already open in another tab".into());
        }
        let renamed = owner != Some(id);
        let expected = if !renamed {
            Some(doc.original())
        } else if target.exists() {
            let existing = workspace::read(&target)?;
            if MessageDialog::new()
                .set_title("Devet")
                .set_description(format!("Replace {}?", target.display()))
                .set_buttons(MessageButtons::OkCancel)
                .show()
                != MessageDialogResult::Ok
            {
                return Ok(false);
            }
            Some(existing)
        } else {
            None
        };
        let written = doc.disk_text();
        if doc.search_config().is_some() && written.len() > workspace::MAX_BYTES as usize {
            return Err("Search file exceeds the 2 MiB reopen limit".into());
        }
        workspace::save(&target, &written, expected.as_deref())?;
        let previous = doc.path.clone();
        self.tabs.saved(id, target.clone());
        self.record_local_save(&target, written);
        self.disk.saved(id);
        if target == self.root.join(".vscode/settings.json") {
            self.reload_editor_settings();
            self.reload_terminal_settings();
        }
        if let Some(old) = previous.filter(|p| p != &target) {
            self.move_points(&old, &target);
        }
        self.did_save(id);
        self.discover_editor_tests(true);
        if !renamed && (self.panel == "scm" || self.diff_open()) {
            let _ = self.scm_cmd("gitRefresh");
        } else if !renamed {
            self.scm_badge_paths([target.as_path()]);
        }
        if renamed {
            self.refresh();
            self.show(None);
        } else {
            self.labels();
            self.render_peer();
        }
        self.status(format!("Saved {}", name(&target)));
        if self.key_file.as_ref() == Some(&target)
            && let Err(error) = self.reload_keys()
        {
            self.status(format!("Saved · keeping previous shortcuts · {error}"));
        }
        Ok(true)
    }
    fn finish_exit(&mut self) -> Result<(), String> {
        if self.extension_busy() {
            return Err("Wait for extension management to finish".into());
        }
        if self.files.busy {
            return Err("Wait for the file operation to finish".into());
        }
        if self.git_writing() {
            return Err("Wait for Git before closing Devet".into());
        }
        let ids: Vec<_> = self
            .tabs
            .docs
            .iter()
            .filter(|d| d.dirty() || self.disk.missing(d.id))
            .map(|d| d.id)
            .collect();
        for id in ids {
            if !self.confirm(id)? {
                return Ok(());
            }
        }
        // The desktop collects all live grids before retiring any window.
        if !self.has_terminal_windows {
            self.save_terminal_state();
            self.kill_term();
        }
        self.remember();
        self.reset_jobs();
        self.shutdown_debugger();
        self.dismiss_server_review();
        self.services.shutdown();
        self.quit = true;

        Ok(())
    }
    fn confirm(&mut self, id: u64) -> Result<bool, String> {
        let Some(doc) = self
            .tabs
            .docs
            .iter()
            .find(|d| d.id == id && (d.dirty() || self.disk.missing(id)))
        else {
            return Ok(true);
        };
        match MessageDialog::new()
            .set_title("Devet")
            .set_description(format!(
                "Save changes to {}?\nChoose No to discard your changes.",
                doc.title
            ))
            .set_buttons(MessageButtons::YesNoCancel)
            .show()
        {
            MessageDialogResult::Yes => self.save(id, self.disk.missing(id)),
            MessageDialogResult::No => Ok(true),
            _ => Ok(false),
        }
    }
    fn search(&mut self) {
        self.clear_preview();
        let options = self.ui.search_options.get_untracked();
        let query = self.ui.query.get_untracked();
        set(self.ui.hits, vec![]);
        if query.is_empty() {
            set(self.ui.summary, "Search workspace files".into());
            return;
        }
        set(self.ui.summary, "Searching…".into());
        // A single search worker at a time. Superseded queries never update the panel.
        if self.searching {
            return;
        }
        self.searching = true;
        let (scope, open) = self.search_inputs();
        let (bus, root, version) = (self.bus.clone(), self.root.clone(), self.search_version);
        thread::spawn(move || {
            thread::sleep(std::time::Duration::from_millis(120));
            bus.post(Message::Results(
                version,
                workspace::search_scoped(&root, &query, options, 201, &scope, &open),
            ));
        });
    }
    fn reveal_choice(&self) {
        let ui = self.ui;
        let mode = ui.palette.get_untracked();
        let Some(node) = ui.choices_node.get_untracked() else {
            return;
        };
        let index = self.choice;
        let scope = self.scope.clone();
        let _ = self
            .scope
            .request(Query::ScrollMetrics(node), move |reply| {
                let Ok(QueryValue::ScrollMetrics(m)) = reply else {
                    return;
                };
                if ui.palette.get_untracked() != mode
                    || !ui
                        .choices
                        .with_untracked(|v| v.get(index).is_some_and(|row| row.active))
                {
                    return;
                }
                let height = if mode == "gitFetchResults" { 48. } else { 32. };
                let top = index as f64 * height;
                let y = m.y.min(top).max(top + height - m.viewport_height);
                if y != m.y {
                    let _ = scope.action(glory::render::Action::ScrollTo { node, x: 0., y });
                }
            });
    }
    fn choices(&mut self) {
        if self.ui.palette.get_untracked() == "review" {
            let mut rows = self.ui.choices.get_untracked();
            for (index, row) in rows.iter_mut().enumerate() {
                row.active = index == self.choice;
            }
            set(self.ui.choices, rows);
            return;
        }
        if self.extension_choices()
            || self.editor_theme_choices()
            || self.terminal_quick_choices()
            || self.terminal_send_choices()
            || self.terminal_profile_choices()
            || self.terminal_appearance_choices()
            || self.terminal_decoration_choices()
            || self.terminal_fix_choices()
            || self.terminal_recent_choices()
            || self.terminal_history_choices()
            || self.link_choices()
            || self.lens_choices()
            || self.crumb_choices()
            || self.snippet_choices()
            || self.repository_terminal_choices()
            || self.local_choices()
            || self.file_choices()
            || self.debug_choices()
            || self.launch_choices()
            || self.job_choices()
        {
            return;
        }
        if self.recent_choices() {
            return;
        }
        if self.git_choices() {
            return;
        }
        if self.symbol_choices() {
            return;
        }
        let query = self.ui.filter.get_untracked().to_lowercase();
        let mut rows: Vec<Item> = if let Some(rows) = self.merge_menu_rows(&query) {
            rows
        } else if self.ui.palette.get_untracked() == "mergeDrafts" {
            self.merge_draft_rows(&query)
        } else if self.ui.palette.get_untracked() == "commands" {
            COMMANDS
                .iter()
                .filter(|(cmd, _, _)| !self.auxiliary || terminal_windows::palette_entry(cmd))
                .filter(|(_, label, _)| label.to_lowercase().contains(&query))
                .map(|(cmd, label, key)| Item {
                    label: label.to_string(),
                    detail: self.bindings.shortcut(cmd).unwrap_or(key).to_string(),
                    icon: "command".into(),
                    action: Action::Cmd(cmd.to_string()),
                    depth: 0,
                    active: false,
                })
                .collect()
        } else {
            let mut matches: Vec<_> = self
                .index
                .iter()
                .filter_map(|p| {
                    let rel = relative(&self.root, p);
                    let key = rel.to_lowercase();
                    let mut rest = key.chars();
                    if !query.chars().all(|ch| rest.any(|c| c == ch)) {
                        return None;
                    }
                    let rank = (
                        !name(p).to_lowercase().starts_with(&query),
                        !key.contains(&query),
                        rel.len(),
                    );
                    Some((rank, p, rel))
                })
                .collect();
            matches.sort_by_key(|r| r.0);
            matches
                .into_iter()
                .take(100)
                .map(|(_, p, detail)| Item {
                    label: name(p),
                    detail,
                    icon: ui::icon(&name(p)).into(),
                    action: Action::Open(p.clone(), None),
                    depth: 0,
                    active: false,
                })
                .collect()
        };
        self.choice = self.choice.min(rows.len().saturating_sub(1));
        if let Some(row) = rows.get_mut(self.choice) {
            row.active = true;
        }
        set(self.ui.choices, rows);
        if self.ui.palette.get_untracked().starts_with("merge") {
            self.reveal_choice();
        }
    }
    fn cmd(&mut self, cmd: &str) -> Result<(), String> {
        match cmd {
            "editor.action.triggerParameterHints" | "signature" => {
                return self.request_embedded_help(true);
            }
            "closeParameterHints" => {
                if self.signature_active() {
                    self.dismiss_embedded_help();
                }
                return Ok(());
            }
            "showPrevParameterHint" | "showNextParameterHint" => {
                self.cycle_embedded_signature(cmd == "showNextParameterHint");
                return Ok(());
            }
            "hover" if self.hierarchy_editing() || self.reference_editing() => {
                return self.request_embedded_help(false);
            }
            _ => {}
        }
        if self.hierarchy_editing() {
            match cmd {
                "save" => return self.save_hierarchy_editor(),
                "undo" | "redo" => {
                    let origin = self.hierarchy_editor_model().map(|(d, _)| d.id);
                    if self.offer_workspace_history(origin, cmd == "redo")? {
                        return Ok(());
                    }
                    self.hierarchy_edit(|d, e| if cmd == "undo" { e.undo(d) } else { e.redo(d) });
                    return Ok(());
                }
                _ => {}
            }
        }
        if self.reference_editing() {
            match cmd {
                "save" => return self.save_reference_editor(),
                "undo" | "redo" => {
                    let origin = self.reference_editor_model().map(|(d, _)| d.id);
                    if self.offer_workspace_history(origin, cmd == "redo")? {
                        return Ok(());
                    }
                    self.reference_edit(|doc, ed| {
                        if cmd == "undo" {
                            ed.undo(doc)
                        } else {
                            ed.redo(doc)
                        }
                    });
                    return Ok(());
                }
                _ => {}
            }
        }
        let cmd = if cmd == "editor.action.toggleWordWrap" {
            "toggleWordWrap"
        } else {
            cmd
        };
        if search_editor::handles(cmd) {
            return self.search_editor_command(cmd);
        }
        if let Some(token) = cmd.strip_prefix("problemHover:") {
            return self.preview_hover_problem(token);
        }
        self.dismiss_hover();
        if matches!(cmd, "toggleTimeline" | "refreshTimeline") {
            if cmd == "toggleTimeline" {
                let open = !self.ui.timeline.open.get_untracked();
                set(self.ui.timeline.open, open);
                if self.panel != "explorer"
                    || self.ui.layout.with_untracked(|s| s.contains("collapsed"))
                {
                    self.cmd("explorer")?;
                }
            }
            self.sync_timeline(true);
            return Ok(());
        }
        if let Some(action) = cmd.strip_prefix("workbench.action.localHistory.") {
            return self.local_command(action);
        }
        if let Some(action) = cmd.strip_prefix("termPanelAction:") {
            return self.terminal_toolbar(0, action);
        }
        if let Some(action) = cmd.strip_prefix("termEditorAction:") {
            return self.terminal_toolbar(panel::EDITOR_SIDE, action);
        }
        if let Some(action) = cmd.strip_prefix("termSideAction:") {
            return self.terminal_toolbar(panel::SIDE_EDITOR, action);
        }
        let cmd = match cmd {
            "workbench.action.createTerminalEditorSide" => "termNewEditorSide",
            "workbench.action.createTerminalEditor"
            | "workbench.action.createTerminalEditorSameGroup"
                if self.focused_editor_terminal().is_some()
                    && self.bottom.side() == panel::SIDE_EDITOR =>
            {
                "termNewEditorSide"
            }
            "workbench.action.createTerminalEditor"
            | "workbench.action.createTerminalEditorSameGroup" => "termNewEditor",
            "workbench.action.terminal.newInNewWindow" => "termNewWindow",
            "workbench.action.terminal.moveIntoNewWindow" => "termToWindow",
            "workbench.action.terminal.moveToEditor" => "termToEditor",
            "workbench.action.terminal.moveToTerminalPanel" => "termToPanel",
            "workbench.action.terminal.split" => "splitTerm",
            "workbench.action.terminal.toggleTerminal" => "terminal",
            "workbench.action.terminal.focus" => "focusTerminal",
            "workbench.action.terminal.new" => "newTerm",
            _ => cmd,
        };
        let cmd = if self.auxiliary {
            terminal_windows::auxiliary_command(cmd)?
        } else {
            cmd
        };
        if cmd == "dismiss" && self.ui.palette.with_untracked(|p| p == "fileActions") {
            return self.act(Action::Cmd(cmd.to_owned()));
        }
        if cmd == "dismiss"
            && (self.dismiss_extensions()
                || self.dismiss_editor_theme()
                || self.cancel_terminal_quick()
                || self.cancel_terminal_recent()
                || self.cancel_terminal_send()
                || self.cancel_terminal_profiles()
                || self.cancel_terminal_appearance()
                || self.cancel_terminal_decorations()
                || self.cancel_terminal_fixes()
                || self.cancel_terminal_history())
        {
            return Ok(());
        }
        if self.files.busy
            && matches!(
                cmd,
                "folder"
                    | "exit"
                    | "save"
                    | "saveAs"
                    | "saveAll"
                    | "gitCreate"
                    | "gitBranchFrom"
                    | "gitCheckoutDetached"
                    | "gitRebase"
                    | "gitMerge"
                    | "gitCherryPick"
                    | "gitRebaseContinue"
                    | "gitRebaseSkip"
                    | "gitRebaseAbort"
                    | "gitMergeContinue"
                    | "gitCherryPickContinue"
                    | "gitMergeAbort"
                    | "gitCherryPickAbort"
                    | "gitReturnBranch"
                    | "gitPull"
                    | "gitPullRebase"
                    | "gitSync"
                    | "gitSyncRebase"
                    | "gitPullFrom"
                    | "gitBranches"
                    | "gitCommit"
            )
        {
            return Err("Wait for the file operation to finish".into());
        }
        self.comparison += 1;
        if matches!(cmd, "explorer.undo" | "explorer.redo") {
            return self.explorer_history(cmd == "explorer.redo");
        }
        if matches!(cmd, "undo" | "redo")
            && self.focus == Focus::Explorer
            && self.panel == "explorer"
        {
            return self.explorer_shortcut(cmd == "redo");
        }
        if let Some(id) = self.focused_editor_terminal() {
            match cmd {
                "close" => return self.panel_command(&format!("termEditorClose:{id}")),
                "find" => return self.term_find_command("termFind"),
                "save" | "saveAs" | "undo" | "redo" | "replace" | "goto" | "format" | "rename"
                | "fold" | "unfold" | "foldAll" | "unfoldAll" | "split" | "compare" | "join"
                | "termRunSelected" | "termRunFile" | "insertSnippet" | "complete"
                | "signature" | "definition" | "references" | "codeActions" => {
                    return Err("Select a text editor first".into());
                }
                _ => {}
            }
        }
        if self.snapshot_open() && matches!(cmd, "find" | "goto" | "match" | "previousMatch") {
            return self.snapshot_cmd(cmd);
        }
        if self.standalone_snapshot_open() && cmd == "closeDiff" {
            self.close_standalone_snapshot();
            return Ok(());
        }
        if self.merge_open() {
            match cmd {
                "undo" => return self.merge_cmd("mergeUndo"),
                "redo" => return self.merge_cmd("mergeRedo"),
                "closeDiff" => return self.merge_cmd("mergeClose"),
                "save" | "saveAs" => {
                    return Err("Apply the result with Ctrl+Enter before saving".into());
                }
                _ => {}
            }
        }
        if self.diff_open()
            && matches!(
                cmd,
                "find"
                    | "toggleWordWrap"
                    | "hover"
                    | "signature"
                    | "codeActions"
                    | "format"
                    | "symbols"
                    | "replace"
                    | "goto"
                    | "complete"
                    | "definition"
                    | "rename"
                    | "references"
                    | "fold"
                    | "unfold"
                    | "foldAll"
                    | "unfoldAll"
                    | "undo"
                    | "redo"
                    | "save"
                    | "saveAs"
            )
        {
            return Err("Close the read-only diff to edit the file".into());
        }
        match cmd {
            "expandSelection"
            | "shrinkSelection"
            | "linkedEditing"
            | "cancelLinkedEditing"
            | "toggleLinkedEditing"
            | "toggleSelectSubwords"
            | "toggleSelectWhitespace" => self.selection_command(cmd)?,
            "boxLeft" | "boxRight" | "boxUp" | "boxDown" => self.rectangle_command(cmd)?,
            "toggleSticky" => {
                self.sticky_hidden = !self.sticky_hidden;
                self.render(true);
                self.status(if self.sticky_hidden {
                    "Sticky scroll off"
                } else {
                    "Sticky scroll on"
                });
            }
            "stickyJump" => {
                let line = self
                    .ui
                    .viewport
                    .deepest_header()
                    .ok_or("No pinned scope in this view")?;
                self.jump_to_line(line, 1);
            }
            "breadcrumbs" | "breadcrumbFiles" => self.start_crumbs(cmd == "breadcrumbFiles")?,
            cmd if cmd.starts_with("crumb:") => self.crumb_command(cmd)?,
            cmd if cmd == "insertSnippet" || cmd.starts_with("snippet") => {
                self.snippet_command(cmd)?
            }
            "workbench.action.selectTheme" => self.show_editor_theme()?,
            "workbench.action.selectIconTheme" => self.show_file_icon_theme()?,
            "workbench.action.selectProductIconTheme" => self.show_product_icon_theme()?,
            cmd if cmd.starts_with("workbench.extensions.action.")
                || matches!(
                    cmd,
                    "workbench.view.extensions" | "workbench.extensions.command.installFromVSIX"
                ) =>
            {
                self.extension_command(cmd)?
            }
            "toggleWordWrap" => self.toggle_word_wrap()?,
            cmd if cmd.starts_with("inlay") => self.inlay_command(cmd)?,
            "showCodeLens" => self.open_lenses(None)?,
            "openLink" => self.open_selected_links()?,
            "documentLinks" => self.show_links()?,
            "toggleLinks" => {
                self.links_hidden = !self.links_hidden;
                self.clear_document_links();
                self.render(false);
                self.status(if self.links_hidden {
                    "Document links off"
                } else {
                    "Document links on"
                });
            }
            "refreshCodeLens" => self.refresh_lenses(None),
            "toggleCodeLens" => {
                self.lenses_hidden = !self.lenses_hidden;
                self.refresh_lenses(None);
                self.status(if self.lenses_hidden {
                    "CodeLens off"
                } else {
                    "CodeLens on"
                });
            }
            "toggleInlayHints" => {
                self.inlays_hidden = !self.inlays_hidden;
                self.hide_suggestions();
                self.render(true);
                self.status(if self.inlays_hidden {
                    "Inlay hints off"
                } else {
                    "Inlay hints on · Requires a supported language server"
                });
            }
            "toggleMinimap" => {
                self.minimap_hidden = !self.minimap_hidden;
                self.hide_suggestions();
                self.render(true);
                self.status(if self.minimap_hidden {
                    "Minimap off"
                } else if self.bounds.width < 460. {
                    "Minimap on · Widen the pane to show it"
                } else {
                    "Minimap on"
                });
            }
            cmd if cmd.starts_with("merge") => self.merge_cmd(cmd)?,
            "workspaceSymbols" => self.workspace_symbols()?,
            s if s.starts_with("vscode.peekTestError:") => self.peek_failure_by_id(s)?,
            "editor.closeTestPeek"
            | "vscode.peekTestError"
            | "testing.openOutputPeek"
            | "testing.runAtCursor"
            | "testing.debugAtCursor"
            | "testing.coverageAtCursor"
            | "testing.goToNextMessage"
            | "testing.goToPreviousMessage"
            | "testing.toggleTestingPeekHistory"
            | "testing.nextTestFailure"
            | "testing.previousTestFailure"
            | "testing.toggleInlineTestOutput" => self.test_editor_command(cmd)?,
            s if s.starts_with("testing.editor.") || s.starts_with("testing.peek.") => {
                self.test_editor_command(cmd)?
            }
            cmd if cmd.starts_with("task")
                || cmd.starts_with("tests")
                || cmd.starts_with("testing.") =>
            {
                self.job_command(cmd)?
            }
            cmd if matches!(cmd, "hover" | "codeActions")
                || cmd.starts_with("applyCodeAction:")
                || cmd.starts_with("previewCodeAction:") =>
            {
                self.language_help(cmd)?
            }
            "compareSelected"
            | "selectForCompare"
            | "compareFiles"
            | "filesExplorer.findInFolder" => self.file_command(cmd, None)?,
            "search.action.clearHistory" => self.clear_search_history()?,
            "previewFiles" | "applyFiles" | "searchRefresh" | "searchScope" => {
                self.batch_command(cmd)?;
                if cmd == "previewFiles" {
                    self.record_search_history(true);
                }
                if cmd == "searchRefresh" {
                    self.record_search_history(false);
                }
            }
            "nextChange" | "prevChange" | "compareIndex" => self.quick_change(cmd)?,
            "list.selectAll" if self.focus == Focus::Explorer => {
                self.tree_key("all", false, false)?
            }
            "copyFilePath" => self.file_command("fileCopyPath", None)?,
            "copyRelativeFilePath" => self.file_command("fileCopyRelative", None)?,
            "workbench.action.files.copyPathOfActiveFile" => {
                if let Some(path) = self.tabs.current().and_then(|d| d.path.clone()) {
                    self.copy_tree_paths(vec![path], false)?;
                }
            }
            cmd if cmd.starts_with("file") => self.file_command(cmd, None)?,
            cmd if cmd.starts_with("multi") => self.multi_cmd(cmd)?,
            "saveAll" => {
                let ids: Vec<_> = self
                    .tabs
                    .docs
                    .iter()
                    .filter(|d| d.dirty())
                    .map(|d| d.id)
                    .collect();
                for id in ids {
                    if !self.save(id, false)? {
                        break;
                    }
                }
            }
            "launchProfiles" => self.launch_profiles()?,
            "keys" => self.edit_keys()?,
            "reloadKeys" => self.reload_keys()?,
            "format" => self.format_document()?,
            "symbols" => self.document_symbols()?,
            "recent" => self.recent_folders(),
            "lineUp" | "lineDown" | "copyUp" | "copyDown" | "deleteLine" | "comment"
            | "joinLines" | "matchBracket" | "selectLine" | "trimTrailing" => {
                if self.diff_open() {
                    return Err("Close the read-only diff first".into());
                }
                if let Some((doc, ed)) = self.active() {
                    let before = doc.revision;
                    let changed = ed.command(doc, cmd);
                    let edited = doc.revision != before;
                    self.focus(Focus::Code);
                    if edited {
                        self.edited();
                    } else {
                        self.render(true);
                        if !changed {
                            self.status("No change here");
                        }
                    }
                }
            }
            "workbench.action.terminal.openNativeConsole"
            | "openInIntegratedTerminal"
            | "openInTerminal"
            | "scm.openInTerminal"
            | "scm.openInIntegratedTerminal" => self.resource_terminal_command(cmd)?,
            "termNewWindow" | "termToWindow" => self.request_terminal_window(cmd)?,
            "termToPanel" if self.auxiliary => self.request_terminal_window(cmd)?,
            "newTerm" | "prevTerm" | "nextTerm" | "splitTerm" | "joinTerm" | "leftTerm"
            | "rightTerm" => self.panel_command(cmd)?,
            "termNewEditor" | "termNewEditorSide" | "newPanelTerm" | "termToEditor"
            | "termToEditorSide" | "termToPanel" => self.panel_command(cmd)?,
            cmd if cmd.starts_with("termSelect:")
                || cmd.starts_with("termEditorSelect:")
                || cmd.starts_with("termEditorClose:") =>
            {
                self.panel_command(cmd)?
            }
            "termRunSelected" | "termRunFile" => self.run_from_editor(cmd == "termRunFile")?,
            "termSendSequence" => self.show_terminal_send()?,
            "termProfileNew" | "termProfilePanel" | "termProfileEditor" | "termProfileSplit"
            | "termProfileDefault" => self.show_terminal_profiles(cmd)?,
            "termHistory" => self.show_terminal_history()?,
            "termSizeToContentWidth" | "workbench.action.terminal.sizeToContentWidth" => {
                self.toggle_terminal_width()?
            }
            "termToggleStickyScroll" => self.toggle_terminal_sticky(),
            "termToggleVisibility" | "terminal.toggleVisibility" => {
                self.show_terminal_decorations()?
            }
            "termToggleCommandGuide" => self.toggle_terminal_guide()?,
            "termShowQuickFixes" | "workbench.action.terminal.showQuickFixes" => {
                self.show_terminal_fixes(None)?
            }
            "termDisableInitialHint"
            | "workbench.action.disableTerminalInitialHint"
            | "workench.action.disableTerminalInitialHint" => {
                self.disable_terminal_initial_hint()?
            }
            "termTriggerSuggest" | "workbench.action.terminal.triggerSuggest" => {
                self.trigger_term_suggest()?
            }
            "termRecentCommand" | "termRecentDirectory" => self.show_terminal_recent(cmd)?,
            "termApplyAutoReplies" => self.review_auto_replies()?,
            "termDisableAutoReplies" => self.disable_auto_replies()?,
            "termEnableNotifications" | "termDisableNotifications" => {
                self.save_terminal_notifications(cmd == "termEnableNotifications")?
            }
            "termClearPrevious" => self.clear_terminal_previous()?,
            "termRename" | "termResetName" | "termChangeIcon" | "termChangeColor" => {
                self.show_terminal_appearance(cmd)?
            }
            "termPaste" => self.paste_terminal_clipboard()?,
            "termFontZoomIn" => self.zoom_terminal_font(1.),
            "termFontZoomOut" => self.zoom_terminal_font(-1.),
            "termFontZoomReset" => self.reset_terminal_font(),
            "termScrollUp" | "termScrollDown" | "termScrollUpPage" | "termScrollDownPage"
            | "termScrollToTop" | "termScrollToBottom" => self.term_scroll_command(cmd)?,
            #[cfg(target_os = "linux")]
            "termPasteSelection" => self.paste_terminal_selection()?,
            "termResetPasteWarning" => self.reset_terminal_paste_warning()?,
            "termSelectAll"
            | "termCopySelection"
            | "termCopySelectionAsHtml"
            | "termCopyAndClear"
            | "termClearSelection" => self.term_selection_command(cmd)?,
            "termHistoryOutput" => self.show_terminal_output()?,
            "termOpenMatch" => self.follow_terminal_match()?,
            "termFind" | "termFindClose" | "termNext" | "termPrev" | "termCase" | "termWord"
            | "termRegex" | "termMarkPrev" | "termMarkNext" => self.term_find_command(cmd)?,
            "findCase" | "findWord" | "findRegex" | "searchCase" | "searchWord" | "searchRegex" => {
                self.toggle_match_option(cmd)
            }
            "processExplorer" | "debugPickProcess" => {
                self.open_processes(cmd == "processExplorer")?
            }
            "debugConsoleShow"
            | "debugConsoleFilter"
            | "debugConsoleClearFilterHistory"
            | "debugConsoleFuzzy"
            | "debugConsoleFindFiles"
            | "debugConsoleFind"
            | "debugConsoleClear"
            | "debugConsoleCopy"
            | "debugConsoleSuggest" => self.console_command(cmd)?,
            cmd if cmd.starts_with("debug") => self.debug_cmd(cmd)?,
            cmd if cmd.starts_with("git") => self.scm_cmd(cmd)?,
            "compare" | "compareDisk" => self.compare(cmd == "compareDisk")?,
            "split" | "join" | "leftPane" | "rightPane" => self.pane_command(cmd),
            "fold" | "unfold" | "foldAll" | "unfoldAll" => {
                if let Some((doc, ed)) = self.active() {
                    let changed = ed.fold_command(doc, cmd);
                    self.focus(Focus::Code);
                    self.render(true);
                    self.status(if changed {
                        "Ready"
                    } else {
                        "No foldable region here"
                    });
                }
            }
            s if services::reference_command(s) => self.run_reference_command(s)?,
            "rename" | "references" | "applyRename" | "previewRename" => {
                self.symbol_command(cmd)?
            }
            "scm" | "closeDiff" => self.scm_cmd(cmd)?,
            "terminal" | "showTerminal" | "focusTerminal" | "problems" | "showProblems"
            | "clearTerm" | "restartTerm" | "killTerm" | "hidePanel" => self.panel_command(cmd)?,
            s if s.starts_with("editor.action.marker.")
                || s.starts_with("problemPeek:")
                || s == "closeMarkersNavigation" =>
            {
                self.marker_command(s)?
            }
            cmd if cmd.starts_with("problem") => self.problem_command(cmd)?,
            "complete" => self.suggest(false),
            "editor.action.showDefinitionPreviewHover" => self.show_definition_preview()?,
            "definition" => self.run_reference_command("editor.action.revealDefinition")?,
            "callHierarchy" | "typeHierarchy" => self.show_hierarchy(cmd == "typeHierarchy")?,
            "highlightNext" | "highlightPrev" => self.jump_highlight(cmd == "highlightPrev")?,
            action if action.starts_with("hierarchy") => self.hierarchy_command(action)?,
            "back" => self.back(),
            "nextProblem" | "prevProblem" => self.marker_command(cmd)?,
            "restartLsp" => {
                self.reset_services();
                self.sync_documents();
                self.mark_active();
                self.render(false);
            }
            "new" => {
                self.tabs.new_file();
                self.show(None);
            }
            "open" => {
                if let Some(p) = FileDialog::new().set_directory(&self.root).pick_file() {
                    self.open(dunce::canonicalize(&p).unwrap_or(p), None)?;
                }
            }
            "folder" => {
                if self.git_writing() {
                    return Err("Wait for Git before changing folders".into());
                }
                if let Some(p) = FileDialog::new().set_directory(&self.root).pick_folder() {
                    self.folder(dunce::canonicalize(&p).unwrap_or(p));
                    self.restore(false);
                    self.revive_terminals()?;
                }
            }
            "save" | "saveAs" => {
                if let Some(id) = self.tabs.active {
                    if cmd == "save" && self.disk.missing(id) {
                        self.file_command("fileRecreate", None)?;
                    } else {
                        self.save(id, cmd == "saveAs")?;
                    }
                }
            }
            "close" => {
                if let Some(id) = self.tabs.active {
                    self.act(Action::Close(id))?;
                }
            }
            "next" | "prev" => self.cycle_editors(cmd == "prev")?,
            "search" | "replaceFiles" => {
                self.panel = "searching";
                self.update_hits();
                self.layout();
                self.focus(
                    if cmd == "replaceFiles" && !self.ui.query.get_untracked().is_empty() {
                        Focus::SearchReplace
                    } else {
                        Focus::Search
                    },
                );
                self.render(false);
            }
            cmd if cmd.starts_with("outline") => self.outline_command(cmd)?,
            "explorer" | "workbench.files.action.focusFilesExplorer" => {
                self.panel = "explorer";
                self.layout();
                self.focus_tree();
                self.render(false);
            }
            "sidebar" => {
                self.panel = if self.panel == "collapsed" {
                    "explorer"
                } else {
                    "collapsed"
                };
                self.layout();
                self.focus(Focus::Code);
                self.render(false);
            }
            "root" => self.act(Action::Toggle(self.root.clone()))?,
            "refresh" => {
                self.refresh();
                self.check_disk();
            }
            "collapse" => {
                self.expanded.clear();
                self.expanded.insert(self.root.clone());
                self.tree();
            }
            "quick" | "termQuick" => self.begin_quick_access(cmd == "termQuick")?,
            "commands" => {
                self.command_origin = self.focus;
                set(self.ui.palette, cmd.to_string());
                set(self.ui.filter, String::new());
                self.choice = 0;
                self.choices();
                self.focus(Focus::Palette);
            }
            "dismiss" => {
                if self.cancel_watch_dialog() {
                    return Ok(());
                }
                self.hide_find();
                self.focus(if self.merge_open() {
                    Focus::Diff
                } else {
                    Focus::Code
                });
                self.render(true);
            }
            "exit" => {
                if !self.confirm_merge_close(true) {
                    self.finish_exit()?;
                }
            }
            "undo" | "redo" => {
                if self.offer_workspace_history(self.tabs.active, cmd == "redo")? {
                    return Ok(());
                }
                if let Some((doc, ed)) = self.active() {
                    if cmd == "undo" {
                        ed.undo(doc);
                    } else {
                        ed.redo(doc);
                    }
                    self.focus(Focus::Code);
                    self.edited();
                }
            }
            "find" | "replace" | "goto" => self.open_find(cmd),
            "toggleFindInSelection" => self.toggle_find_scope(),
            "match" | "previousMatch" | "replaceAll" | "replaceOne" => self.find(cmd),
            "choose" => {
                let selected = self
                    .ui
                    .choices
                    .with_untracked(|v| v.get(self.choice).map(|i| i.action.clone()));
                if let Some(a) = selected {
                    self.act(a)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
    fn hide_find(&self) {
        self.clear_find_scope();
        if self.ui.find_mode.get_untracked() == "goto" {
            set(self.ui.needle, String::new());
        }
        set(self.ui.find_mode, String::new());
    }
    fn act(&mut self, action: Action) -> Result<(), String> {
        if self.process_open() {
            match &action {
                Action::Process(..)
                | Action::Focused(Focus::Processes)
                | Action::FieldChanged(Focus::Processes)
                | Action::Resize
                | Action::MeasureTerminal => {}
                Action::Cmd(cmd) if cmd == "dismiss" || cmd == "exit" => {
                    self.close_processes();
                    return Ok(());
                }
                _ => return Ok(()),
            }
        } else if matches!(
            action,
            Action::Focused(Focus::Processes) | Action::FieldChanged(Focus::Processes)
        ) {
            return Ok(());
        }
        if matches!(
            action,
            Action::ReviewGroup(..)
                | Action::ReviewFold(..)
                | Action::ReviewTab(..)
                | Action::ReviewHunk(..)
                | Action::ReviewDiff(..)
                | Action::ReviewBack(_)
        ) {
            return self.refactor_action(action);
        }
        if let Action::ReviewEdit(id, key) = action {
            return self.review_edit(id, key);
        }
        if let Action::Review(id, approve) = action {
            return self.finish_review(id, approve);
        }
        if let Action::ReviewSingle(id) = action {
            return self.review_single(id);
        }
        if let Action::ReviewProblems(id) = action {
            return self.review_problems(id);
        }
        if let Action::PasteOneLine(id) = action {
            return self.review_paste_one_line(id);
        }
        if let Action::PasteRemember(id) = action {
            return self.review_paste_remember(id);
        }
        if self.terminal_quick_open()
            || self.terminal_appearance_open()
            || self.terminal_decorations_open()
            || self.terminal_fixes_open()
            || self.terminal_recent_open()
            || self.terminal_profiles_open()
            || self.terminal_send_open()
        {
            match &action {
                Action::Filter(_) | Action::FieldChanged(Focus::Palette)
                    if self.terminal_recent_readonly() =>
                {
                    return Ok(());
                }
                Action::Cmd(cmd) if matches!(cmd.as_str(), "choose" | "dismiss") => {
                    return self.cmd(cmd);
                }
                Action::Focused(focus) if *focus != Focus::Palette => return Ok(()),
                _ => {}
            }
        }
        if self
            .ui
            .palette
            .with_untracked(|m| m.starts_with("extension"))
        {
            match &action {
                Action::Cmd(cmd) if matches!(cmd.as_str(), "choose" | "dismiss") => {
                    return self.cmd(cmd);
                }
                Action::Focused(f) if *f != Focus::Palette => return Ok(()),
                _ => {}
            }
        }
        if self.ui.palette.get_untracked().starts_with("termHistory") {
            match &action {
                Action::Cmd(cmd)
                    if matches!(cmd.as_str(), "dismiss" | "choose" | "termHistoryOutput") =>
                {
                    return self.cmd(cmd);
                }
                Action::Filter(_) | Action::FieldChanged(Focus::Palette)
                    if self.ui.palette.get_untracked() == "termHistoryOutput" =>
                {
                    return Ok(());
                }
                Action::Focused(focus) if *focus != Focus::Palette => return Ok(()),
                _ => {}
            }
        }
        if matches!(&action, Action::Cmd(cmd) if cmd == "dismiss") && self.cancel_watch_dialog() {
            return Ok(());
        }
        // Keep the original focus when replacing the command list with a
        // terminal picker. Do not focus a hidden editor or PTY between lists.
        if self.ui.palette.with_untracked(|m| m == "commands")
            && let Action::Cmd(cmd) = &action
        {
            let switch = if cmd == "choose" {
                self.ui.choices.with_untracked(|items| {
                    items.get(self.choice).is_some_and(
                        |item| matches!(&item.action, Action::Cmd(id) if id == "termQuick"),
                    )
                })
            } else {
                cmd == "termQuick"
            };
            if switch {
                return self.begin_quick_access(true);
            }
        }
        // These pickers verify their own target before changing focus.
        if (self.ui.palette.get_untracked().starts_with("gitStash")
            || self.ui.palette.get_untracked().starts_with("localHistory")
            || matches!(
                self.ui.palette.get_untracked().as_str(),
                "gitHistoryRefs"
                    | "fileActions"
                    | "editorTheme"
                    | "fileIconTheme"
                    | "productIconTheme"
                    | "gitRepositoryTerminal"
                    | "gitBranchFrom"
                    | "gitCheckoutDetached"
                    | "gitRebase"
                    | "gitMerge"
                    | "gitCherryPick"
                    | "gitReturnBranch"
                    | "gitSyncCheck"
                    | "gitRenameBranch"
                    | "gitCreateTag"
                    | "gitDeleteTag"
                    | "gitBranchFromName"
                    | "gitRenameBranchName"
                    | "gitCreateTagName"
                    | "gitTagMessage"
                    | "gitRemotes"
                    | "gitAddRemote"
                    | "gitAddRemoteUrl"
                    | "gitRenameRemote"
                    | "gitRenameRemoteName"
                    | "gitRemoveRemote"
                    | "gitFetchFrom"
                    | "gitFetchAll"
                    | "gitFetchPrune"
                    | "gitFetchRef"
                    | "gitFetchBranch"
                    | "gitFetchResults"
                    | "gitPushTo"
                    | "gitPublish"
                    | "gitPullFrom"
                    | "gitPushTarget"
                    | "gitPublishTarget"
                    | "gitPullSource"
                    | "debugValue"
                    | "debugSetValue"
                    | "debugWatchEdit"
                    | "debugWatchPick"
                    | "debugWatchTree"
                    | "debugWatchMenu"
                    | "debugMemory"
                    | "debugDataBreak"
                    | "debugDataAccess"
                    | "debugStackPick"
                    | "debugScriptPick"
                    | "debugVariablesPick"
                    | "debugLazyMode"
                    | "debugVariableMenu"
                    | "debugStepIntoTarget"
                    | "debugTrigger"
                    | "gitCompareCommits"
                    | "mergeActions"
                    | "mergeListUnresolved"
                    | "mergeListAutomatic"
            ))
            && matches!(&action, Action::Cmd(cmd) if cmd=="choose")
        {
            return self.cmd("choose");
        }
        if self.ui.palette.get_untracked() == "review" {
            if matches!(&action,Action::Cmd(s) if s=="exit" || s=="dismiss") {
                self.finish_review(self.review_id, false)?;
                return Ok(());
            }
            if !matches!(action, Action::Resize | Action::MeasureTerminal) {
                return Ok(());
            }
        }
        self.validate_terminal_file_action(&action)?;
        // A keyboard choice dispatches the same bound action as a pointer.
        // Keep the command origin until that nested action sees it.
        if self.ui.palette.with_untracked(|p| p == "commands")
            && matches!(&action, Action::Cmd(c) if c=="choose")
        {
            return self.cmd("choose");
        }
        let back_to_tree = self.restore_tree_after_picker(&action);
        if matches!(
            action,
            Action::Open(..)
                | Action::TerminalDocument { .. }
                | Action::MergeDraft(..)
                | Action::Outline(..)
                | Action::Lens(_)
                | Action::LensMenu(_)
                | Action::DocumentLink(..)
                | Action::File(_)
                | Action::Launch(..)
                | Action::DebugMotion(..)
                | Action::Folder(_)
                | Action::Navigate(_)
                | Action::Cmd(_)
                | Action::Select(_)
                | Action::Close(_)
        ) {
            self.dismiss_extensions();
            self.dismiss_editor_theme();
            self.dismiss_quick_access();
            self.dismiss_local_picker();
            self.dismiss_terminal_appearance();
            self.dismiss_terminal_decorations();
            self.dismiss_terminal_fixes();
            self.dismiss_terminal_profiles();
            self.dismiss_terminal_send();
            self.dismiss_terminal_history();
            self.dismiss_history_filter();
            self.dismiss_remote_picker();
            self.dismiss_return_branch();
            self.dismiss_integration();
            self.dismiss_sync();
            self.dismiss_remote_edit();
            self.dismiss_fetch_results();
            self.dismiss_ref_edit();
            self.dismiss_stash();
            self.dismiss_assignment();
            self.dismiss_watch_prompt();
            self.dismiss_stack_picker();
            self.dismiss_script_picker();
            self.dismiss_variable_picker();
            self.dismiss_lazy_picker();
            set(self.ui.palette, String::new());
            if back_to_tree {
                self.focus(Focus::Explorer);
            } else if self.focus == Focus::Palette {
                self.focus(Focus::Code);
            }
        }
        if matches!(action, Action::Cmd(_) | Action::Focused(_)) {
            self.hide_suggestions();
        }
        match action {
            Action::TermRecent(token, index, op) => self.apply_terminal_recent(token, index, op)?,
            Action::TerminalHistory(token, index) => self.jump_terminal_history(token, index)?,
            Action::TerminalMenu(id, cmd) => self.terminal_menu_action(id, cmd)?,
            Action::TerminalQuick(pick, op) => self.apply_terminal_quick(pick, op)?,
            Action::TerminalProfile(token, index) => self.choose_terminal_profile(token, index)?,
            Action::TerminalSend(token) => self.apply_terminal_send(token)?,
            Action::TermSuggest(serial, index) => self.accept_term_suggest(serial, index),
            Action::TermSuggestDetails(serial) => self.term_suggest_details(serial),
            Action::TerminalTabMenu(session, x, y) => {
                self.terminal_tab_menu(session, (x as f64, y as f64))?
            }
            Action::TerminalFix(token, index) => self.apply_terminal_fix(token, index)?,
            Action::TerminalNotice(token, op) => self.terminal_notice_action(token, op)?,
            Action::TerminalDecoration(token, gutter) => {
                self.apply_terminal_decoration(token, gutter)?
            }
            Action::EditorTheme(token, index) => self.apply_editor_theme(token, index)?,
            Action::Extension(serial, index) => self.extension_action(serial, index)?,
            Action::TerminalAppearance(token, index) => {
                self.apply_terminal_appearance(token, index)
            }
            Action::TerminalHistoryCopy(token, index, kind) => {
                self.copy_terminal_history(token, index, kind)?
            }
            Action::TerminalHistoryBack(token) => self.back_terminal_history(token),
            Action::TerminalHistoryNotice => {}
            Action::Gutter(id, command) => self.gutter_action(id, command)?,
            Action::GitRemote(token, index) => self.choose_remote(token, index)?,
            Action::GitRemoteEdit(token, index) => self.choose_remote_edit(token, index)?,
            Action::GitStopFetch(id) => self.stop_fetch(id)?,
            Action::GitFetchDetail(label, detail) => {
                if self.ui.palette.get_untracked() == "gitFetchResults"
                    && let Some(index) = self.ui.choices.with_untracked(|rows| {
                        rows.iter().position(|row| {
                            matches!(row.action, Action::GitFetchDetail(..))
                                && row.label == label
                                && row.detail == detail
                        })
                    })
                {
                    self.choice = index;
                    self.choices();
                }
            }
            Action::GitRemoteNotice => {}
            Action::GitRefEdit(token, index) => self.choose_ref_edit(token, index)?,
            Action::GitStash(token, index) => self.choose_stash(token, index)?,
            Action::GitRefNotice => {}
            Action::Console(epoch, id, cmd) => self.console_action(epoch, id, cmd)?,
            Action::ConsoleSuggest(epoch, index) => self.accept_console_suggestion(epoch, index),
            Action::ConsoleCaret(token, range) => self.console_caret(token, range),
            Action::Process(epoch, id, cmd) => self.process_action(epoch, id, cmd),
            Action::FieldChanged(target) => {
                // A newer edit may already have arrived. Never replay an old
                // value from the queue into a live native input.
                let ui = self.ui;
                let next = match target {
                    Focus::EditorQuery
                    | Focus::EditorInclude
                    | Focus::EditorExclude
                    | Focus::EditorContext => return self.search_editor_input(target),
                    Focus::SnapshotFind => return self.snapshot_query(),
                    Focus::Console | Focus::ConsoleFind | Focus::ConsoleFilter => {
                        self.console_changed(target);
                        return Ok(());
                    }
                    Focus::Processes => {
                        self.filter_processes();
                        return Ok(());
                    }
                    Focus::Outline => {
                        self.outline_query();
                        return Ok(());
                    }
                    Focus::Problems => {
                        self.problem_filter_changed();
                        return Ok(());
                    }
                    Focus::Commit => {
                        Action::Scm(crate::git::Action::Message(ui.scm.message.get_untracked()))
                    }
                    Focus::Refs => return self.artifact_command("gitRefsFilter"),
                    Focus::Overview => return self.overview_command("gitOverviewFilter"),
                    Focus::Search => Action::Search(ui.query.get_untracked()),
                    Focus::Include => Action::SearchField(target, ui.batch.include.get_untracked()),
                    Focus::Exclude => Action::SearchField(target, ui.batch.exclude.get_untracked()),
                    Focus::SearchReplace => {
                        Action::SearchField(target, ui.batch.replace.get_untracked())
                    }
                    Focus::Palette => Action::Filter(ui.filter.get_untracked()),
                    Focus::TermFind => {
                        self.term_query_changed();
                        return Ok(());
                    }
                    Focus::Find => Action::Needle(ui.needle.get_untracked()),
                    Focus::Replace => Action::Replacement(ui.replacement.get_untracked()),
                    _ => return Ok(()),
                };
                self.act(next)?;
            }
            Action::File(action) => self.file_action(action)?,
            Action::LocalPick(pick) => self.local_pick(pick)?,
            Action::Timeline(id, entry) => self.timeline_entry(id, entry)?,
            Action::Problem(epoch, index, cmd) => self.problem_row(epoch, index, cmd)?,
            Action::Outline(epoch, index, cmd) => self.outline_row(epoch, index, cmd)?,
            Action::Review(..)
            | Action::ReviewSingle(_)
            | Action::ReviewProblems(_)
            | Action::PasteOneLine(_)
            | Action::ReviewGroup(..)
            | Action::ReviewFold(..)
            | Action::ReviewTab(..)
            | Action::ReviewHunk(..)
            | Action::ReviewDiff(..)
            | Action::ReviewBack(_)
            | Action::ReviewEdit(..)
            | Action::PasteRemember(_) => unreachable!(),
            Action::HistoryRef(id, choice) => self.pick_history_ref(id, choice)?,
            Action::HistoryEnd(view, loaded) => self.history_end(view, loaded)?,
            Action::HistoryMenu(target, command) => self.history_menu(target, command)?,
            Action::CommitCaret(epoch, previous, input, start, end) => {
                self.commit_caret(epoch, previous, input, start, end);
            }
            Action::Hierarchy(epoch, id, toggle) => self.hierarchy_row(epoch, id, toggle)?,
            Action::Inlay(id, part, cmd) => self.inlay_row((id, part), cmd)?,
            Action::Lens(id) => self.execute_lens(id)?,
            Action::LensMenu(id) => self.open_lenses(Some(id))?,
            Action::DocumentLink(serial, index) => self.open_link(serial, index)?,
            Action::Folder(p) => {
                if self.git_writing() || self.files.busy {
                    return Err("Wait for Git before changing folders".into());
                }
                if !p.is_dir() {
                    return Err("Recent folder is unavailable".into());
                }
                self.folder(p);
                self.restore(false);
                self.revive_terminals()?;
            }
            Action::DebugVariable(session, at, key, action) => {
                self.debug_variable(session, at, key, action)?
            }
            Action::DebugVariableMenu(session, at, key) => self.variable_menu(session, at, key)?,
            Action::VariableCommand(session, at, key, op) => {
                self.variable_command(session, at, key, op)?
            }
            Action::VariablePage(session, at, query, start) => {
                self.variable_page(session, at, query, start)?
            }
            Action::WatchMenu(session, at, version, root, key) => {
                self.watch_menu(session, at, version, root, key)?
            }
            Action::WatchCommand(token, op) => self.watch_menu_command(token, op)?,
            Action::WatchAction(session, version, id, op) => {
                self.watch_action(session, version, id, op)?
            }
            Action::WatchDrop(session, version, source, target, after) => {
                self.watch_drop(session, version, &source, &target, after)?
            }
            Action::WatchScroll => self.schedule_watch_scroll(),
            Action::WatchPick(token, root, child, key) => {
                self.pick_watch_row(token, root, child, key)?
            }
            Action::WatchPage(token, query, start) => self.watch_page(token, query, start)?,
            Action::InspectPage(token, query, start) => self.inspect_page(token, query, start)?,
            Action::WatchTree(session, at, version, target, key, action) => {
                self.watch_tree(session, at, version, target, key, action)?
            }
            Action::SubmitWatch(token) => self.submit_watch(token)?,
            Action::EditDebugValue(session, at, target) => {
                self.edit_debug_value(session, at, target)?
            }
            Action::SubmitDebugValue(token) => self.submit_debug_value(token)?,
            Action::DebugValuePage(token, query, start) => {
                self.assignment_page(token, query, start)?
            }
            Action::CopyStack(session, key) => self.copy_debug_stack(session, key)?,
            Action::DebugStack(session, key, action) => {
                self.debug_stack_action(session, key, action)?
            }
            Action::DebugScript(session, revision, index) => {
                self.debug_script(session, revision, index)?
            }
            Action::ScriptPage(session, revision, query, start) => {
                self.script_page(session, revision, query, start)?
            }
            Action::DebugHover(token, target, action) => {
                self.debug_hover_action(token, target, action)?
            }
            Action::DebugHoverTree(token, key, action) => {
                self.debug_hover_tree(token, key, action)?
            }
            Action::DebugMotion(serial, at, cmd) => self.debug_motion(serial, at, cmd)?,
            Action::DebugStepTarget(serial, at, token, id) => {
                self.choose_step_target(serial, at, token, id)?
            }
            Action::DebugStepNotice => {}
            Action::DebugLazy(ticket, command) => self.choose_lazy_mode(ticket, command)?,
            Action::TriggerPoint(token, index) => self.choose_trigger(token, index)?,
            Action::Merge(id, cmd) => self.merge_click(id, cmd)?,
            Action::MergeBlock(id, index, cmd) => self.merge_block(id, index, cmd)?,
            Action::MergePoint(id, at, extend) => self.merge_point(id, at, extend)?,
            Action::MergeAutomatic(id, index) => self.open_automatic(id, index)?,
            Action::MergeDraft(id, path) => self.take_merge_draft(id, &path)?,
            Action::MergeJump(id, index) => {
                if self.ui.palette.get_untracked() == "mergeListUnresolved" {
                    self.merge_jump(id, index)?;
                }
            }
            Action::MergeMenu(id, cmd) => {
                if self.ui.palette.get_untracked() == "mergeActions" {
                    self.merge_click(id, cmd)?;
                }
            }
            Action::MergeMore(id, limit) => self.more_merge_conflicts(id, limit),
            Action::Launch(id, idx) => self.select_launch(id, idx)?,
            Action::SourcePoint(serial, path, line, options, enable) => {
                self.source_point(serial, path, line, options, enable)?
            }
            Action::InlinePoint(serial, path, line, column, options, enable) => {
                self.inline_action(serial, path, line, column, options, enable)?
            }
            Action::Scm(action) => {
                self.comparison += 1;
                self.scm_action(action)?;
            }
            Action::Repository(epoch, root) => self.select_repository(epoch, &root)?,
            Action::RepositoryTerminal(epoch, root, integrated) => {
                self.repository_terminal_action(epoch, root, integrated)?
            }
            Action::Artifact(epoch, id, verb) => self.artifact_row(epoch, &id, verb)?,
            Action::Overview(epoch, index, verb) => self.overview_row(epoch, index, verb)?,
            Action::ScmTree(epoch, group, path, op) => {
                self.scm_tree_action(epoch, group, path, op)?
            }
            Action::SignatureCycle(token, forward) => self.signature_button(token, forward),
            Action::Pick(token, index) => self.choose_suggestion(Some((token, index))),
            Action::MeasureTerminal => self.term_bounds(),
            Action::Resize => self.measure(),
            Action::Focused(focus) => {
                if focus == Focus::Explorer
                    && (self.panel != "explorer"
                        || self.ui.palette.with_untracked(|p| !p.is_empty()))
                {
                    return Ok(());
                }
                if (focus == Focus::Code && self.terminal_editor_id().is_some())
                    || (matches!(focus, Focus::Terminal | Focus::TermFind)
                        && !self.active_terminal_visible())
                {
                    return Ok(());
                }
                if focus == Focus::Problems
                    && self.ui.tools.panel_kind.with_untracked(|k| k != "problems")
                {
                    return Ok(());
                }
                if focus == Focus::Watch && !self.watch_visible() {
                    return Ok(());
                }
                if focus == Focus::SnapshotFind && !self.snapshot_open() {
                    return Ok(());
                }
                if focus == Focus::Overview && !self.ui.scm.overview.open.get_untracked() {
                    return Ok(());
                }
                if focus == Focus::Refs && !self.ui.scm.artifacts.open.get_untracked() {
                    return Ok(());
                }
                if focus == Focus::ConsoleFilter
                    && !self.ui.debug.console.filter_open.get_untracked()
                {
                    return Ok(());
                }
                if matches!(
                    focus,
                    Focus::Console | Focus::ConsoleFind | Focus::ConsoleFilter
                ) && !self.console_visible()
                {
                    return Ok(());
                }
                self.ui.debug.watch_focused(focus == Focus::Watch);
                if self.focus != focus {
                    if focus != Focus::Console {
                        self.dismiss_console_suggestions();
                    }
                    let tree = self.focus == Focus::Explorer || focus == Focus::Explorer;
                    self.focus = focus;
                    if tree {
                        self.tree_focus_marker();
                    }
                    self.render(false);
                }
            }
            Action::Needle(s) => {
                set(self.ui.needle, s);
                self.count_matches();
            }
            Action::Replacement(s) => {
                set(self.ui.replacement, s);
            }
            Action::Cmd(cmd) if back_to_tree && cmd == "dismiss" => {}
            Action::Cmd(cmd) => self.cmd(&cmd)?,
            Action::Toggle(path) => {
                if !self.expanded.remove(&path) {
                    self.expanded.insert(path);
                }
                self.tree();
            }
            Action::Select(id) => {
                self.tabs.select(id);
                self.show(None);
            }
            Action::Close(id) => {
                if self.confirm(id)? {
                    if self.panes.other == Some(id) {
                        self.join_panes();
                    }
                    self.remember_editor_history(id);
                    self.tabs.close(id);
                    self.disk.saved(id);
                    self.show(None);
                }
            }
            Action::Open(path, loc) => self.open(path, loc)?,
            Action::TerminalDocument { title, text } => self.terminal_document(title, text),
            Action::Navigate(loc) => self.navigate(loc),
            Action::Filter(s) => {
                set(self.ui.filter, s);
                self.choice = usize::from(self.ui.palette.get_untracked() == "gitHistoryRefs");
                self.choices();
            }
            Action::Search(s) => {
                self.search_history.user_input(Focus::Search);
                set(self.ui.query, s);
                self.search_version += 1;
                self.search();
            }
            Action::SearchField(focus, value) => {
                self.search_history.user_input(focus);
                self.search_field(focus, value)
            }
            Action::PreviewRow(id, index, toggle) => self.preview_row(id, index, toggle)?,
            Action::PreviewMatch(id, file, hit, toggle) => {
                self.preview_match(id, file, hit, toggle)?
            }
            Action::PreviewPage(id, file, start) => self.preview_page(id, file, start)?,
        }
        if self.focus == Focus::Watch && !self.watch_visible() {
            self.focus(if self.diff_open() {
                Focus::Diff
            } else {
                Focus::Code
            });
        }
        Ok(())
    }
}

impl App {
    fn poll(&mut self) -> bool {
        // Process queued disk notifications, stops and workspace switches
        // before committing any proposed or automatic test launch.
        let mut test_scans = Vec::new();
        let mut overlay_updated = false;
        let mut update = false;
        while let Ok(message) = self.rx.try_recv() {
            // Passive overlays must not refresh pickers or invalidate menus.
            update |= !matches!(
                message,
                Message::TermBlink(_) | Message::ScmCounts(..) | Message::SymbolFlash(_)
            );
            match message {
                Message::Extensions(result) => self.extensions_complete(result),
                Message::ThemeLibrary(previous, library) => {
                    self.received_theme_library(previous, library)
                }
                Message::TermBlink(token) => overlay_updated |= self.terminal_blink(token),
                Message::TermDimensions(deadline) => self.refresh_terminal_dimensions(deadline),
                Message::TerminalTimeout(deadline) => self.terminal_timeout(deadline),
                Message::TerminalListener(token, port, result) => {
                    self.listener_ready(token, port, result)
                }
                Message::ListenerStopped(session, prompt, result) => {
                    self.listener_stopped(session, prompt, result)
                }
                Message::SearchEditor(result) => self.search_editor_ready(result),
                Message::HoverDue(token) => self.hover_due(token),
                Message::EmbeddedHoverDue(token) => self.embedded_hover_due(token),
                Message::SignatureDue(token) => self.signature_due(token),
                Message::DefinitionSource(token, result) => self.definition_source(token, result),
                Message::WatchScrollDue(session) => self.watch_scroll_due(session),
                Message::ConsoleDue(token) => self.query_console_caret(token),
                Message::ConsoleFilterDue(token) => self.console_filter_due(token),
                Message::LinksScanned(token, links) => self.links_scanned(token, links),
                Message::Job(id) => self.poll_job(id),
                Message::Cases(id, result) => self.test_cases(id, result),
                Message::ContinuousScan(result) => test_scans.push(result),
                Message::Preview(id, result) => self.preview_ready(id, result),
                Message::Checked(id, result) => self.checked_files(id, result),
                Message::Quick(result) => self.quick_result(result),
                Message::LanguageSettings => self.sync_language_settings(),
                Message::Disk(epoch, batch) => self.disk_changed(epoch, batch),
                Message::Loaded(epoch, readings) => self.disk_loaded(epoch, readings),
                Message::FileDone(done) => self.file_done(*done),
                Message::FileParticipantTimeout(id) => self.file_participant_timeout(id),
                Message::Local(update) => self.local_update(update),
                Message::Debug(id, snapshot) => self.debug_event(id, *snapshot),
                Message::RestartReady(ticket) => self.restart_ready(ticket),
                Message::Processes(epoch, result) => self.process_result(epoch, result),
                Message::FileComparison(done) => self.file_comparison_done(*done),
                Message::Comparison(id, outcome) => {
                    if id == self.comparison {
                        match outcome {
                            Ok((title, patch)) => {
                                self.text_diff(title, patch);
                                self.batch.showing = self.batch.owns(id);
                            }
                            Err(error) => self.status(error),
                        }
                    }
                }
                Message::Scm(event) => self.scm_event(event),
                Message::FetchProgress(id, label) => self.fetch_progress(id, label),
                Message::HistoryChildren(root, event) => self.history_children_ready(root, event),
                Message::Overview(id, batch) => self.overview_ready(id, batch),
                Message::Repositories(id, result) => self.repositories_ready(id, result),
                Message::ScmCounts(ticket, counts) => {
                    let previous = self.ui.activity.changes.get_untracked();
                    self.scm_counts_ready(ticket, counts);
                    overlay_updated |= self.ui.activity.changes.get_untracked() != previous;
                }
                Message::MergeLoaded(id, result) => self.merge_loaded(id, result),
                Message::MergeChecked(id, result) => self.merge_checked(id, result),
                Message::MergeCompared(id, result) => self.merge_compared(id, result),
                Message::TermBounds(side, id, editor, r) => {
                    if side < panel::TERM_SIDES
                        && self.bottom.session_id(side) == Some(id)
                        && (side >= panel::EDITOR_SIDE) == editor
                        && self.visible_terminal_index(side).is_some()
                    {
                        self.term_resize(side, r);
                    }
                }
                Message::ExternalTerminal(root, result) => {
                    if root == self.root {
                        self.status(match result {
                            Ok(1) => "Opened external terminal".into(),
                            Ok(count) => format!("Opened {count} external terminals"),
                            Err(error) => error,
                        });
                    }
                }
                Message::Term(id, event) => self.term_event(id, event),
                Message::TermRunTimeout(id) => self.terminal_run_timeout(id),
                Message::ShellHistory(session, request, result) => {
                    self.terminal_shell_history_done(session, request, result)
                }
                Message::TermHits(done) => self.term_search_done(done),
                Message::TermSuggestions(serial, items) => {
                    self.term_suggestions_ready(serial, items)
                }
                Message::TermFlash(id, token) => self.term_flash_done(id, token),
                Message::TermDrag(token) => self.term_drag_tick(token),
                Message::AutoLink(token) => self.auto_link_tick(token),
                Message::Language(id, event) => self.language_event(id, event),
                Message::SymbolFlash(token) => overlay_updated |= self.expire_symbol_flash(token),
                Message::ReferenceSource(token, index, source) => {
                    self.reference_source(token, index, source)
                }
                Message::HierarchyPreview(epoch, ticket, loc, source) => {
                    self.hierarchy_preview(epoch, ticket, loc, source)
                }
                Message::HierarchyBounds(epoch, r) => self.hierarchy_bounds(epoch, r),
                Message::Bounds(right, rect) => {
                    let current = if right == self.panes.right {
                        &mut self.bounds
                    } else {
                        &mut self.panes.bounds
                    };
                    if rect != *current {
                        *current = rect;
                        self.dismiss_hover();
                        self.render(false);
                    }
                }
                Message::FieldFocus(target, token) => {
                    if token.upgrade().is_some()
                        && let Err(error) = self.act(Action::Focused(target))
                    {
                        self.status(error);
                    }
                }
                Message::Action(a) => {
                    if let Err(e) = self.act(a) {
                        self.status(e);
                    }
                }
                Message::Index(v, files) => {
                    if v == self.index_version {
                        self.index = files;
                        if self.ui.palette.get_untracked() == "quick" {
                            self.choices();
                        }
                    }
                }
                Message::Results(v, hits) => {
                    self.searching = false;
                    if self.batch.active() {
                        continue;
                    }
                    if v != self.search_version {
                        self.search();
                        continue;
                    }
                    let hits = match hits {
                        Ok(hits) => hits,
                        Err(error) => {
                            set(self.ui.summary, error);
                            continue;
                        }
                    };
                    self.accept_search_history(v);
                    let count = hits.len();
                    set(
                        self.ui.summary,
                        match count {
                            0 => "No matches".into(),
                            1 => "1 match".into(),
                            201 => "First 200 matches".into(),
                            n => format!("{n} matches"),
                        },
                    );
                    set(
                        self.ui.hits,
                        hits.into_iter()
                            .take(200)
                            .map(|h| Item {
                                label: format!("{}:{}", relative(&self.root, &h.path), h.line),
                                detail: h.preview,
                                icon: ui::icon(&name(&h.path)).into(),
                                depth: 0,
                                active: false,
                                action: Action::Open(h.path, Some((h.line, h.column))),
                            })
                            .collect(),
                    );
                }
            }
            if self.quit {
                break;
            }
        }
        for scan in test_scans {
            self.continuous_ready(*scan);
        }
        if !self.quit && self.drive_launch() {
            update = true;
        }
        if update && !self.quit {
            self.check_gutter();
            self.check_terminal_menu();
            self.check_terminal_fixes();
            self.check_term_suggest();
            self.refresh_terminal_quick();
        }
        self.drive_continuous() || update || overlay_updated
    }
}

#[cfg(test)]
fn create(window: &WindowApp, root: &Path) -> App {
    create_with_themes(window, root, Default::default(), Default::default())
}
fn create_with_themes(
    window: &WindowApp,
    root: &Path,
    theme_library: theme_library::Library,
    host_theme: host_theme::Host,
) -> App {
    let root_buf = dunce::canonicalize(root).unwrap_or_else(|_| root.to_owned());
    let root = root_buf.as_path();
    let scope = window.app().scope().clone();
    let ui = Ui::new(&scope);
    let (tx, rx) = mpsc::channel();
    let bus = Bus {
        tx,
        wake: Arc::default(),
    };
    let (editor_options, search_editors, icons, products) =
        editor_options::Settings::load(root, host_theme, &theme_library);
    set(ui.file_icons, icons);
    set(ui.product_icons, products);
    set(ui.tree_root, root_buf.clone());
    let workbench_theme = workbench_theme::Sheet::new(window, &editor_options.theme);
    App {
        auxiliary: false,
        main_bus: None,
        has_terminal_windows: false,
        window_action: None,
        problems: problem_panel::Panel::new(editor_options.problem_position),
        outline: Default::default(),
        hover: Default::default(),
        minimap_hidden: false,
        inlays_hidden: false,
        lenses_hidden: false,
        links_hidden: false,
        sticky_hidden: false,
        debug_values_hidden: false,
        crumbs: Default::default(),
        rectangles: Default::default(),
        snippets: Default::default(),
        merge: Default::default(),
        jobs: Default::default(),
        quick: Default::default(),
        files: Default::default(),
        disk: Default::default(),
        review: None,
        server_edit: None,
        review_id: 0,
        refactor_view: Default::default(),
        key_file: None,
        user_settings: None,
        bindings: Default::default(),
        store: None,
        local: Default::default(),
        recent: vec![],
        profiles: debugger::Profiles::default(),
        debug: debugger::Debugger::default(),
        gutter: Default::default(),
        console: debugger::ConsolePanel::new(),
        processes: debugger::Explorer::default(),
        comparison: 0,
        scm: scm::Scm::default(),
        panes: panes::Panes::default(),
        ui,
        services: services::Services::new(),
        bottom: panel::Panel::default(),
        bus,
        rx,
        root: root_buf,
        tabs: Tabs::default(),
        expanded: HashSet::new(),
        listing: HashMap::new(),
        panel: "explorer",
        index: vec![],
        batch: Default::default(),
        compare_source: None,
        editor_options,
        theme_picker: Default::default(),
        extensions: Default::default(),
        extension_home: theme_library.home(),
        theme_monitor: None,
        workbench_theme,
        host_theme,
        theme_library,
        search_editors,
        search_history: Default::default(),
        find_scope: Default::default(),
        search_version: 0,
        index_version: 0,
        searching: false,
        scope,
        bounds: Rect {
            x: 302.,
            y: 114.,
            width: 1018.,
            height: 708.,
        },
        editors: HashMap::new(),
        closed_history: Default::default(),
        focus: Focus::Code,
        command_origin: Focus::Code,
        choice: 0,
        quit: false,
    }
}

fn desktop_window() -> WindowApp {
    WindowApp::with_config(glory::apace::Config {
        clipboard: glory::apace::clipboard::Clipboard::desktop().ok(),
        provider: Some(Arc::new(crate::file_icon_ui::Provider)),
        resources: crate::file_icon_ui::resource_limits(),
        ..Default::default()
    })
}

pub fn run(
    args: Vec<std::ffi::OsString>,
    extension_home: Option<PathBuf>,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut args = args.into_iter();
    let path = args
        .next()
        .map(PathBuf::from)
        .unwrap_or(std::env::current_dir()?);
    let path = dunce::canonicalize(path)?;
    let root = if path.is_dir() {
        path.clone()
    } else {
        path.parent().ok_or("No parent folder")?.to_owned()
    };
    let window = desktop_window();
    let mut app = create_with_themes(
        &window,
        &root,
        theme_library::Library::installed(extension_home),
        Default::default(),
    );
    let mounted_ui = app.ui;
    app.store = devet_storage::Store::user();
    if let Some(user) = devet_storage::Store::user_directory() {
        app.key_file = Some(user.join("keybindings.json"));
        app.user_settings = Some(user.join("settings.json"));
    }
    app.folder(root.clone());
    let reopen_workspace = path.is_dir() && args.len() == 0;
    app.bottom.preserve_saved = !reopen_workspace;
    let restored = app.restore(reopen_workspace);
    let first = if restored {
        None
    } else if path.is_file() {
        Some(path)
    } else {
        [
            "src/main.rs",
            "src/lib.rs",
            "crates/app/src/main.rs",
            "README.md",
            "index.html",
            "main.py",
        ]
        .iter()
        .map(|p| root.join(p))
        .find(|p| p.is_file())
    };
    if let Some(file) = first
        && let Err(e) = app.open(file, None)
    {
        app.status(e);
    }
    for file in args {
        let path = dunce::canonicalize(file)?;
        if let Err(e) = app.open(path, None) {
            app.status(e);
        }
    }
    if app.key_file.as_ref().is_some_and(|p| p.is_file())
        && let Err(e) = app.reload_keys()
    {
        app.status(e);
    }
    window.mount(ui::workbench(mounted_ui, app.bus.clone()))?;
    app.focus(Focus::Code);
    if reopen_workspace && let Err(error) = app.revive_terminals() {
        app.status(error);
    }
    let mut shell = Shell::new()?;
    let attrs = WindowAttributes::default()
        .with_title(format!("{} — Devet", name(&root)))
        .with_surface_size(wingy::dpi::LogicalSize::new(1320., 850.))
        .with_min_surface_size(wingy::dpi::LogicalSize::new(700., 420.));
    shell.add_window(window, attrs);
    let event_loop = shell.take_event_loop().ok_or("No event loop")?;
    app.bus.wake.set(event_loop.create_proxy()).ok();
    event_loop.run_app(native::Desktop::new(shell, app))?;
    Ok(())
}

#[cfg(test)]
#[path = "sync_ui_tests.rs"]
mod sync_ui_tests;
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_history_rows_mount_and_pickers_have_visible_bounds() {
        let root = tempfile::tempdir().unwrap();
        let window = WindowApp::new();
        window.renderer().set_viewport(1000, 680, 1.).unwrap();
        let mut app = create(&window, root.path());
        window
            .mount(ui::workbench(app.ui, app.bus.clone()))
            .unwrap();
        let settle = || {
            window
                .app()
                .settle(glory::App::DEFAULT_SETTLE_PASSES)
                .unwrap()
        };
        settle();
        app.panel = "scm";
        app.layout();
        set(app.ui.scm.history, true);
        let item = Item {
            label: "Initial commit".into(),
            detail: "abc · test".into(),
            icon: "commit".into(),
            depth: 0,
            active: false,
            action: Action::Cmd("gitHistory".into()),
        };
        set(app.ui.scm.history_rows, vec![item.clone()]);
        settle();
        set(app.ui.choices, vec![item]);
        for mode in ["launchProfiles", "symbols", "gitBranches"] {
            set(app.ui.palette, mode.to_owned());
            settle();
            let (tx, rx) = mpsc::channel();
            app.scope.request(Query::Bounds(app.ui.picker_node.get_untracked().unwrap()),move |result|{
                let _=tx.send(matches!(result,Ok(QueryValue::Bounds(r)) if r.width>100. && r.height>5.));
            }).unwrap();
            settle();
            assert_eq!(rx.try_recv(), Ok(true), "{mode}");
            set(app.ui.palette, String::new());
            settle();
        }
    }

    #[test]
    fn hierarchy_replaces_bottom_tools_without_an_extra_panel() {
        let root = tempfile::tempdir().unwrap();
        let window = WindowApp::new();
        window.renderer().set_viewport(1280, 800, 1.).unwrap();
        let mut app = create(&window, root.path());
        app.tabs
            .open(root.path().join("invoice.cpp"), "struct Invoice {};".into());
        app.show(Some((1, 8)));
        window
            .mount(ui::workbench(app.ui, app.bus.clone()))
            .unwrap();
        let settle = || {
            window
                .app()
                .settle(glory::App::DEFAULT_SETTLE_PASSES)
                .unwrap()
        };
        settle();
        set(app.ui.tools.panel_kind, "hierarchy".to_string());
        settle();
        let (tx, rx) = mpsc::channel();
        for node in [app.ui.code, app.ui.peek.tree] {
            let tx = tx.clone();
            app.scope
                .request(
                    Query::Bounds(node.get_untracked().unwrap()),
                    move |result| {
                        if let Ok(QueryValue::Bounds(r)) = result {
                            let _ = tx.send(r);
                        }
                    },
                )
                .unwrap();
        }
        settle();
        let editor = rx.try_recv().unwrap();
        let tree = rx.try_recv().unwrap();
        assert!(
            editor.height > 320. && tree.height > 150. && tree.y - editor.y - editor.height < 65.,
            "{editor:?} {tree:?}"
        );
    }

    #[test]
    fn native_workbench_keeps_jump_search_and_code_separate() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("sample.rs");
        std::fs::write(&path, "one\r\ntwo\r\n").unwrap();
        let window = WindowApp::new();
        window.renderer().set_viewport(1000, 680, 1.).unwrap();
        let mut app = create(&window, root.path());
        app.open(path, None).unwrap();
        window
            .mount(ui::workbench(app.ui, app.bus.clone()))
            .unwrap();
        window
            .app()
            .settle(glory::App::DEFAULT_SETTLE_PASSES)
            .unwrap();
        app.poll();
        window
            .app()
            .settle(glory::App::DEFAULT_SETTLE_PASSES)
            .unwrap();
        app.poll();
        assert!(
            app.bounds.width > 600. && app.bounds.width < 800.,
            "{:?}",
            app.bounds
        );

        app.cmd("goto").unwrap();
        app.act(Action::Needle("2:2".into())).unwrap();
        app.cmd("match").unwrap();
        assert_eq!(app.ui.cursor.get_untracked(), "Ln 2, Col 2");
        assert!(app.ui.needle.get_untracked().is_empty());
        assert_eq!(app.focus, Focus::Code);

        app.cmd("search").unwrap();
        window
            .app()
            .settle(glory::App::DEFAULT_SETTLE_PASSES)
            .unwrap();
        app.poll();
        app.focus(Focus::Code);
        window
            .app()
            .settle(glory::App::DEFAULT_SETTLE_PASSES)
            .unwrap();
        app.poll();
        app.scope
            .action(glory::render::Action::Focus(
                app.ui.search_node.get().unwrap(),
            ))
            .unwrap();
        window
            .app()
            .settle(glory::App::DEFAULT_SETTLE_PASSES)
            .unwrap();
        app.poll();
        assert_eq!(app.focus, Focus::Search);
        app.cmd("sidebar").unwrap();
        assert_eq!(app.focus, Focus::Code);
    }

    #[test]
    fn split_editor_counts_one_dirty_document_and_clears_on_save() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("nested.txt");
        std::fs::write(&file, "saved").unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, root.path());
        app.open(file, None).unwrap();
        app.cmd("split").unwrap();
        let (doc, editor) = app.active().unwrap();
        editor.insert(doc, "changed");
        app.edited();
        let dirty = || {
            app.ui
                .tabs
                .with_untracked(|tabs| tabs.iter().filter(|t| t.dirty).count())
        };
        assert_eq!(dirty(), 1);
        app.cmd("save").unwrap();
        assert!(
            app.ui
                .tabs
                .with_untracked(|tabs| tabs.iter().all(|t| !t.dirty))
        );
    }

    #[test]
    fn save_and_undo_are_isolated_per_tab() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("test.rs");
        let original = "\u{feff}fn main() {}\r\n";
        std::fs::write(&path, original).unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, root.path());
        app.open(path.clone(), None).unwrap();
        let (doc, ed) = app.active().unwrap();
        ed.insert(doc, "// 文字🦀\n");
        app.cmd("new").unwrap();
        app.cmd("undo").unwrap();
        app.cmd("prev").unwrap();
        app.cmd("save").unwrap();
        assert_eq!(
            workspace::read(&path).unwrap(),
            "\u{feff}// 文字🦀\r\nfn main() {}\r\n"
        );
        app.cmd("undo").unwrap();
        app.cmd("save").unwrap();
        assert_eq!(workspace::read(&path).unwrap(), original);
    }
}
