use super::*;
use ratatui::{
    prelude::*,
    widgets::{Block, Clear, List, ListItem, ListState, Paragraph},
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

fn wrap(out: &mut Vec<Line<'static>>, s: &str, width: usize, style: Style) {
    let mut line = Line::default();
    let mut used = 0;
    let mut text = String::new();
    for (i, part) in s.split("**").enumerate() {
        let style = if i % 2 == 1 { style.bold() } else { style };
        for g in part.graphemes(true) {
            let w = g.width();
            if used + w > width && used > 0 {
                line.push_span(Span::styled(std::mem::take(&mut text), style));
                out.push(line);
                line = Line::default();
                used = 0;
            }
            text.push_str(g);
            used += w;
        }
        line.push_span(Span::styled(std::mem::take(&mut text), style));
    }
    out.push(line);
}

fn markdown(out: &mut Vec<Line<'static>>, s: &str, width: usize) {
    let mut code = false;
    for raw in s.lines() {
        let line = raw.replace('\t', "    ");
        let style = Style::default();
        let style = if line.starts_with("```") {
            code = !code;
            style.dark_gray()
        } else if code {
            style.green()
        } else if line.starts_with('#') {
            style.cyan().bold()
        } else if line.starts_with('>') {
            style.italic().yellow()
        } else if line.starts_with('|') {
            style.light_blue()
        } else if line.starts_with("- ") || line.starts_with("* ") {
            style.light_cyan()
        } else {
            style
        };
        wrap(out, &line, width, style);
    }
}
fn content(app: &App, width: usize) -> Vec<Line<'static>> {
    let mut lines = vec![];
    let Some(row) = app.selected() else {
        return lines;
    };
    match &row.target {
        Target::Chat(_) => {
            for e in array(&app.detail, "entries") {
                if field(e, "kind") == "tool" {
                    let text = if app.tools {
                        e.to_string()
                    } else {
                        format!("⚙ {} · {}", field(e, "name"), field(e, "state"))
                    };
                    wrap(&mut lines, &text, width, Style::default().dark_gray());
                } else {
                    let role = field(e, "role");
                    lines.push(Line::from(if role == "user" {
                        "You".cyan().bold()
                    } else if role == "assistant" {
                        row.bot.name.clone().green().bold()
                    } else {
                        role.to_owned().magenta()
                    }));
                    markdown(&mut lines, field(e, "text"), width);
                    lines.push(Line::default());
                }
            }
        }
        Target::Bot => markdown(
            &mut lines,
            row.bot.specialty.as_deref().unwrap_or(&row.title),
            width,
        ),
        Target::Gate(_) | Target::Item(_) => {
            let v = app.active_item().unwrap();
            markdown(
                &mut lines,
                &format!(
                    "# {}\n{}\n{}",
                    row.title,
                    row.state,
                    field(v, "description")
                ),
                width,
            );
            if let Some(done) = v["doneMeans"].as_str() {
                markdown(&mut lines, &format!("**Done means** {done}"), width);
            }
            if let Some(q) = v["question"].as_str() {
                markdown(&mut lines, q, width);
            }
            let mut last = "";
            for (i, o) in app.choices.options.iter().enumerate() {
                if last != o.question {
                    markdown(&mut lines, &o.question, width);
                    last = &o.question;
                }
                let active = i == app.choices.cursor;
                wrap(
                    &mut lines,
                    &format!(
                        "{} [{}] {} {} {}",
                        if active { "›" } else { " " },
                        if o.picked { "x" } else { " " },
                        o.label,
                        if o.recommended { "★ recommended" } else { "" },
                        o.detail
                    ),
                    width,
                    if active {
                        Style::default().black().on_cyan()
                    } else {
                        Style::default()
                    },
                );
            }
            for (i, url) in item::links(v).iter().enumerate() {
                wrap(
                    &mut lines,
                    &format!("{} {url}", if i == app.choices.link { "›" } else { " " }),
                    width,
                    Style::default().blue().underlined(),
                );
            }
            for e in array(&app.detail, "events") {
                let data = &e["data"];
                let body = data["text"]
                    .as_str()
                    .or_else(|| data["comment"].as_str())
                    .or_else(|| data["note"].as_str())
                    .unwrap_or_default();
                markdown(
                    &mut lines,
                    &format!(
                        "> {} {} {}\n{body}",
                        field(e, "id"),
                        field(&e["actor"], "kind"),
                        field(e, "kind")
                    ),
                    width,
                );
            }
        }
    }
    lines
}

fn operation_notice(app: &App) -> String {
    if let Some(d) = &app.pending {
        let confirm = if app.history_checked {
            "D unlock"
        } else {
            "Check history, H confirm"
        };
        let retry = if d.row.key() == app.key() {
            d.retry
                .as_ref()
                .map(|id| format!(" · R replay {id}"))
                .unwrap_or_default()
        } else {
            String::new()
        };
        format!(
            "Unknown · {confirm}{retry} · {} {}",
            d.row.bot.name, d.row.title
        )
    } else {
        app.status.clone()
    }
}

fn list_notice(app: &App) -> Option<String> {
    if let Some(error) = &app.list_error {
        let stale = if app.data.rows.is_empty() {
            ""
        } else {
            " · stale rows"
        };
        Some(format!("List failed{stale} · r retry · {error}"))
    } else {
        app.data
            .warnings
            .first()
            .map(|w| format!("Partial · rows may be stale · {w}"))
    }
}

fn notice_lines(text: &str, width: u16) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    for line in text.lines() {
        let mut start = 0;
        let mut used = 0;
        for (index, grapheme) in line.grapheme_indices(true) {
            let cells = grapheme.width();
            if used > 0 && used + cells > usize::from(width) {
                lines.push(Line::from(line[start..index].to_owned()));
                if lines.len() == 3 {
                    return lines;
                }
                start = index;
                used = 0;
            }
            used += cells;
        }
        lines.push(Line::from(line[start..].to_owned()));
        if lines.len() == 3 {
            break;
        }
    }
    lines
}

pub fn draw(f: &mut Frame, app: &mut App) {
    let area = f.area();
    let operation = notice_lines(&operation_notice(app), area.width);
    let notice = notice_lines(&list_notice(app).unwrap_or_default(), area.width);
    let progress = app.loading.as_deref().unwrap_or_default();
    let [top, body, loading, list_status, status, hints] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(u16::from(!progress.is_empty())),
        Constraint::Length(notice.len() as u16),
        Constraint::Length(operation.len() as u16),
        Constraint::Length(1),
    ])
    .areas(area);
    let mut bar = vec![" ORCABOTS ".black().on_cyan().bold()];
    for (i, label) in ["Inbox", "Chats", "Items"].iter().enumerate() {
        let s = format!(
            " {} {label} {} ",
            i + 1,
            app.data.rows.iter().filter(|r| r.visible(i)).count()
        );
        bar.push(if app.tab == i {
            s.black().on_white()
        } else {
            s.gray()
        });
    }
    bar.push(format!(" {} {}", app.environment, if app.notify { "♫" } else { "" }).cyan());
    f.render_widget(Line::from(bar), top);
    let wide = area.width >= 100;
    let [left, right] = if wide {
        Layout::horizontal([Constraint::Length(32), Constraint::Min(0)]).areas(body)
    } else {
        [body, body]
    };
    if wide || !app.right {
        let capacity = usize::from(left.height.saturating_sub(2) / 2);
        let offset = (app.index + 1).saturating_sub(capacity.max(1));
        let mut previous: Option<&Bot> = None;
        let rows = app.rows().skip(offset).map(|r| {
            let label = if previous.is_some_and(|bot| bot.same_address(&r.bot)) {
                "  ↳ ".to_owned()
            } else {
                format!("{} ", r.bot.name)
            };
            previous = Some(&r.bot);
            ListItem::new(vec![
                Line::from(vec![
                    label.cyan().bold(),
                    match r.state.as_str() {
                        "new" if !app.loaded && app.loading.is_some() => "loading".yellow(),
                        "needs-you" | "blocked" | "pending" => r.state.clone().yellow(),
                        "working" => r.state.clone().green(),
                        _ => r.state.clone().gray(),
                    },
                ]),
                Line::from(format!("{}{}", if r.unread { "● " } else { "  " }, r.title)),
            ])
        });
        let list = List::new(rows)
            .block(
                Block::bordered()
                    .title(" Bots ")
                    .border_style(if app.right {
                        Color::DarkGray
                    } else {
                        Color::Cyan
                    }),
            )
            .highlight_style(Style::default().bg(Color::DarkGray).bold());
        let empty = app.selected().is_none();
        f.render_stateful_widget(
            list,
            left,
            &mut ListState::default().with_selected(Some(app.index - offset)),
        );
        if empty {
            let label = if let Some(message) = app.loading.as_deref() {
                message
            } else if app.list_error.is_some() {
                "List failed · r retry"
            } else if !app.data.warnings.is_empty() {
                "No rows · partial results"
            } else {
                ["Inbox empty", "No chats or bots", "No items"][app.tab]
            };
            f.render_widget(
                Paragraph::new(label).yellow(),
                left.inner(Margin::new(1, 1)),
            );
        }
    }
    if (wide || app.right)
        && let Some(row) = app.selected().cloned()
    {
        let [detail, editor] = Layout::vertical([
            Constraint::Min(0),
            Constraint::Length(if app.editing.is_some() { 7 } else { 0 }),
        ])
        .areas(right);
        let state = app.detail["state"].as_str().unwrap_or(&row.state);
        let elapsed = app.start.elapsed();
        let busy = if state == "working" {
            format!(
                "{} {}s ",
                ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧"][(elapsed.as_millis() / 100 % 8) as usize],
                elapsed.as_secs()
            )
        } else {
            String::new()
        };
        let block = Block::bordered()
            .title(format!(
                " {busy}{} · {} · {} ",
                row.bot.name, state, row.title
            ))
            .border_style(if app.right {
                Color::Cyan
            } else {
                Color::DarkGray
            });
        let inner = block.inner(detail);
        f.render_widget(block, detail);
        let lines = content(app, inner.width as usize);
        app.bottom = lines.len().saturating_sub(inner.height as usize);
        let y = app.scroll.unwrap_or(app.bottom).min(app.bottom);
        f.render_widget(
            Paragraph::new(
                lines
                    .into_iter()
                    .skip(y)
                    .take(inner.height as usize)
                    .collect::<Vec<_>>(),
            ),
            inner,
        );
        if let Some(action) = app.editing {
            let block = Block::bordered()
                .title(format!(" {action:?} → {} ", row.bot.name))
                .border_style(Color::Yellow);
            let inner = block.inner(editor);
            f.render_widget(block, editor);
            let d = app.drafts.entry(draft_key(&row, action)).or_default();
            let message = d.message();
            let before = &message[..message.len() - d.text.len() + d.cursor];
            let x = before.rsplit('\n').next().unwrap().width();
            let y = before.matches('\n').count();
            let sx = x.saturating_sub(inner.width.saturating_sub(1) as usize);
            let sy = y.saturating_sub(inner.height.saturating_sub(1) as usize);
            f.render_widget(
                Paragraph::new(message).scroll((sy as u16, sx as u16)),
                inner,
            );
            if !inner.is_empty() {
                f.set_cursor_position((inner.x + (x - sx) as u16, inner.y + (y - sy) as u16));
            }
        }
    }
    f.render_widget(Paragraph::new(progress).cyan(), loading);
    for (message, area) in [(notice, list_status), (operation, status)] {
        f.render_widget(Paragraph::new(message).yellow(), area);
    }
    let hint = if app.editing.is_some() {
        " Ctrl+S send · Ctrl+X steer · Ctrl+E editor · Esc save draft "
    } else if app.right && app.active_item().is_some() {
        " Space pick · Enter review · i reply · g chat · o open · ] link · d done · c cancel · ? help "
    } else {
        " Tab/b panes · j/k move · i compose · n new · m mail · t tools · r refresh · ? help · q quit "
    };
    f.render_widget(Paragraph::new(hint).black().on_gray(), hints);
    if app.help {
        f.render_widget(Clear, body);
        f.render_widget(Paragraph::new("1 Inbox  2 Chats  3 Items\nTab/b panes  h/l arrows  j/k PgUp/PgDn g/G scroll\nEnter detail  i compose  n new chat  m orchestration mail\nCtrl+S send  Ctrl+X --now  Ctrl+E editor  Esc draft\nH history checked  D unlock  N bell  t tools\nItems: j/k option  Space pick  Enter review  i comment  d done  c cancel\ng related chat  ] next link  o open  Ctrl+S confirm\nr refresh  q quit  any key closes help").block(Block::bordered().title(" Orcabots ")),body);
    }
}
