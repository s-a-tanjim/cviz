use crate::tui::app::App;
use crate::tui::widgets::overlays::{Help, draw_help};
use ratatui::Frame;
use ratatui::layout::Rect;

const HELP: &Help = &[
    (
        "Anywhere",
        &[
            ("0  s", "Home, all sessions"),
            ("1-5", "Views of the open session"),
            ("Esc  Backspace", "Back to where you came from"),
            ("?  q", "Help, quit"),
        ],
    ),
    (
        "Lists",
        &[
            ("j k  ↑ ↓", "Move the selection"),
            ("PgDn PgUp  Ctrl-f Ctrl-b", "Page down / up"),
            ("Ctrl-d Ctrl-u", "Half a page down / up"),
            ("Home End  g G", "First / last entry"),
            ("Enter", "Open the entry, fold or unfold a project"),
        ],
    ),
    (
        "Home",
        &[
            ("Tab  Shift-Tab", "Next / previous panel"),
            ("Enter", "Open a session; list a project's or model's"),
            ("p", "Projects and models, or back to usage"),
            ("a", "Usage of this project or everything"),
            ("r  c", "Time range; tokens or cost"),
            ("← →  h l", "Figures of a day in the chart"),
            ("t", "Show sessions without requests"),
            ("d  R", "Open the demo; look for new sessions"),
        ],
    ),
    (
        "Sessions",
        &[
            ("/", "Search title, prompt, path, branch, model, agent, id"),
            ("a  f", "Limit to a project, to an agent"),
            ("o", "Sort by recent, tokens, cost, peak context"),
            ("g", "Group by project, or one flat list"),
            ("h l  ← →", "Fold / unfold a project"),
            ("-  +", "Fold / unfold all projects"),
            (
                "t  R",
                "Show subagents and empty sessions; look for new ones",
            ),
        ],
    ),
    (
        "Any view of a session",
        &[
            ("Tab  Shift-Tab", "Next / previous view"),
            ("[  ]", "Previous / next turn"),
            ("F", "Follow new turns, or stop"),
            ("r", "Reload the file from disk"),
        ],
    ),
    (
        "Overview, tree, timeline, lint·diff",
        &[
            ("p  w  o", "Overview: next panel, waffle, order"),
            ("l h  + -", "Tree: expand / collapse node, all"),
            ("d", "Timeline: diff against previous turn"),
            ("d  < >", "Lint·diff: switch pane, move baseline"),
        ],
    ),
    (
        "Inspector (j k Home End Ctrl-f Ctrl-b move the block list)",
        &[
            ("Space PgDn PgUp", "Page through the preview"),
            ("Ctrl-d Ctrl-u  J K", "Preview by half a page / 6 lines"),
            ("g G", "Top / bottom of the preview"),
            ("f  o", "Pick a filter, toggle size order"),
            ("e  x", "Edit / remove the block"),
            ("/  n  N", "Search; next / previous match"),
        ],
    ),
    (
        "Search fields",
        &[
            ("↑ ↓  Ctrl-n Ctrl-p", "Move the selection while typing"),
            ("Ctrl-u  Ctrl-w", "Clear the query, delete a word"),
            ("Enter  Esc", "Back to the list, keeping the query"),
            ("Esc (in the list)", "Clear the search"),
        ],
    ),
    (
        "Mouse",
        &[
            ("Click, double-click", "Select, open a row"),
            ("Click a graph", "Go to that turn or day"),
            ("Wheel", "Scroll the pane under the pointer"),
        ],
    ),
];

pub(super) fn draw_help_modal(f: &mut Frame, app: &mut App, area: Rect) {
    draw_help(f, app, area, HELP);
}
