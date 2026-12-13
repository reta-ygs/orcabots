use super::*;

#[derive(Default)]
pub struct Choices {
    pub options: Vec<OptionRow>,
    pub cursor: usize,
    pub link: usize,
}
pub struct OptionRow {
    pub question: String,
    pub label: String,
    pub detail: String,
    pub recommended: bool,
    pub multi: bool,
    pub picked: bool,
}

impl Choices {
    pub fn from(v: &Value) -> Self {
        let mut result = Self::default();
        let q = &v["question"];
        let questions = if let Some(a) = q
            .as_array()
            .or_else(|| q["questions"].as_array())
            .or_else(|| v["questions"].as_array())
        {
            a.as_slice()
        } else if q.is_object() {
            std::slice::from_ref(q)
        } else {
            std::slice::from_ref(v)
        };
        for q in questions {
            let question = q["question"]
                .as_str()
                .or_else(|| q["text"].as_str())
                .or_else(|| q["prompt"].as_str())
                .unwrap_or_default();
            for (i, o) in array(q, "options").iter().enumerate() {
                let label = o.as_str().unwrap_or(field(o, "label"));
                result.options.push(OptionRow {
                    question: question.into(),
                    label: label.into(),
                    detail: field(o, "detail").into(),
                    recommended: o["recommended"] == true
                        || q["recommended"] == i + 1
                        || q["recommended"] == label
                        || q["recommendedIndex"] == i,
                    multi: q["multi"] == true || q["multiple"] == true,
                    picked: false,
                });
            }
        }
        result
    }
    pub fn toggle(&mut self) {
        let Some(option) = self.options.get(self.cursor) else {
            return;
        };
        let question = option.question.clone();
        let picked = option.picked;
        if !option.multi {
            for o in &mut self.options {
                if o.question == question {
                    o.picked = false
                }
            }
        }
        self.options[self.cursor].picked = !picked;
    }
    pub fn answer(&self, gate: bool) -> String {
        self.options
            .iter()
            .filter(|o| o.picked)
            .map(|o| {
                if gate || o.question.is_empty() {
                    o.label.clone()
                } else {
                    format!("{} {}", o.question, o.label)
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

pub fn links(v: &Value) -> Vec<String> {
    array(v, "links")
        .iter()
        .filter_map(|l| {
            let s = l
                .as_str()
                .or_else(|| l["url"].as_str())
                .unwrap_or(field(l, "ref"));
            if s.starts_with("https://") || s.starts_with("http://") {
                Some(s.into())
            } else if let Some((repo, n)) = s.strip_prefix("pr:").and_then(|r| r.split_once('#')) {
                Some(format!("https://github.com/{repo}/pull/{n}"))
            } else {
                None
            }
        })
        .collect()
}

impl App {
    pub fn active_item(&self) -> Option<&Value> {
        match &self.selected()?.target {
            Target::Gate(v) => Some(v),
            Target::Item(v) => Some(if self.detail["item"].is_object() {
                &self.detail["item"]
            } else {
                v
            }),
            _ => None,
        }
    }
    pub fn sync_choices(&mut self) {
        let Some(v) = self.active_item() else { return };
        let fingerprint = serde_json::json!([v["question"], v["questions"], v["options"]]);
        if self.question != fingerprint {
            self.choices = Choices::from(v);
            self.question = fingerprint;
        }
    }
    pub fn item_key(&mut self, key: event::KeyCode) -> bool {
        let Some(v) = self.active_item() else {
            return false;
        };
        let gate = matches!(self.selected().unwrap().target, Target::Gate(_));
        let count = self.choices.options.len();
        let urls = links(v);
        match key {
            Char('g') if !gate => {
                let chat = field(&v["chat"], "id").to_owned();
                if let Some(r) = self
                    .data
                    .rows
                    .iter()
                    .find(|r| matches!(&r.target,Target::Chat(c) if c.id==chat))
                {
                    let key = r.key();
                    self.tab = 1;
                    let index = self.rows().position(|r| r.key() == key).unwrap_or_default();
                    self.index = index;
                    self.reset();
                } else {
                    self.status = "Related chat unavailable".into();
                }
            }
            Char(']') if !urls.is_empty() => {
                self.choices.link = (self.choices.link + 1) % urls.len()
            }
            Char('o') => {
                if let Some(url) = urls.get(self.choices.link) {
                    let url = url.clone();
                    tokio::spawn(async move {
                        let _ = tokio::process::Command::new(if cfg!(target_os = "macos") {
                            "open"
                        } else {
                            "xdg-open"
                        })
                        .arg(url)
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .status()
                        .await;
                    });
                } else {
                    self.status = "No HTTP link".into();
                }
            }
            Char('d' | 'c') if !gate && self.pending.is_none() && !self.sending => {
                self.editing = Some(if key == Char('d') {
                    Action::Done
                } else {
                    Action::Cancel
                });
            }
            Char('j') | Down if count > 0 => {
                self.choices.cursor = (self.choices.cursor + 1) % count
            }
            Char('k') | Up if count > 0 => {
                self.choices.cursor = (self.choices.cursor + count - 1) % count
            }
            Char(' ') if count > 0 => self.choices.toggle(),
            Enter if count > 0 && self.pending.is_none() && !self.sending => {
                let selected = &self.choices.options[self.choices.cursor];
                if !selected.picked
                    && (!selected.multi || !self.choices.options.iter().any(|o| o.picked))
                {
                    self.choices.toggle();
                }
                let key = draft_key(self.selected().unwrap(), Action::Send);
                let draft = self.drafts.entry(key).or_default();
                draft.answer = self.choices.answer(gate);
                if gate {
                    draft.text.clear();
                    draft.cursor = 0;
                }
                self.editing = Some(Action::Send);
            }
            _ => return false,
        }
        true
    }
}
