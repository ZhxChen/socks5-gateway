#[cfg(windows)]
use super::*;
use std::ops::Range;

// Windows 文本服务和输入法使用 UTF-16 偏移，界面使用 UTF-8 字节位置。
fn to_byte(text: &str, offset: usize) -> usize {
    let mut n = 0;
    for (index, c) in text.char_indices() {
        n += c.len_utf16();
        if n > offset {
            return index;
        }
    }
    text.len()
}
fn bytes(text: &str, r: Range<usize>) -> Range<usize> {
    to_byte(text, r.start)..to_byte(text, r.end.max(r.start))
}

fn adjacent(text: &str, selection: &Range<usize>) -> (usize, usize) {
    let prev = text[..selection.start]
        .char_indices()
        .next_back()
        .map_or(0, |(n, _)| n);
    let next = selection.end
        + text[selection.end..]
            .chars()
            .next()
            .map_or(0, char::len_utf8);
    (prev, next)
}

fn deletion(text: &str, selection: Range<usize>, backward: bool) -> Range<usize> {
    if !selection.is_empty() {
        return selection;
    }
    let (prev, next) = adjacent(text, &selection);
    if backward {
        prev..selection.end
    } else {
        selection.start..next
    }
}

fn replace(text: &mut String, r: Range<usize>, value: &str, limit: usize) -> Option<Range<usize>> {
    if value.chars().any(char::is_control)
        || (text.len() - r.len() + value.len() > limit && value.len() >= r.len())
    {
        return None;
    }
    let end = r.start + value.len();
    text.replace_range(r, value);
    Some(end..end)
}

#[cfg(windows)]
impl Desktop {
    pub(super) fn text(&self) -> &str {
        match self.field {
            Some(Field::Admin) => &self.admin,
            Some(Field::Account(i)) => &self.account.fields[i],
            Some(Field::Setting(key)) => &self.draft.fields[key as usize],
            Some(Field::Username) => &self.username,
            Some(Field::Password) => &self.password,
            None => "",
        }
    }
    pub(super) fn set_field(&mut self, field: Option<Field>) {
        self.field = field;
        let end = self.text().len();
        self.selection = end..end;
        self.marked = None;
    }
    fn utf16(&self, r: &Range<usize>) -> Range<usize> {
        self.text()[..r.start].encode_utf16().count()..self.text()[..r.end].encode_utf16().count()
    }
    fn insert(
        &mut self,
        range: Option<Range<usize>>,
        value: &str,
        compose: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.account.changing {
            return;
        }
        let r = range
            .map(|r| bytes(self.text(), r))
            .or_else(|| self.marked.take())
            .unwrap_or_else(|| self.selection.clone());
        let limit = match self.field {
            Some(Field::Setting(Setting::Path)) => 32767,
            Some(Field::Setting(
                Setting::RuleApps | Setting::RuleTargets | Setting::RulePorts | Setting::TestApp,
            )) => 4096,
            _ => 255,
        };
        let Some(field) = self.field else { return };
        let start = r.start;
        let text = match field {
            Field::Username => &mut self.username,
            Field::Account(i) => &mut self.account.fields[i],
            Field::Password => &mut self.password,
            Field::Admin => &mut self.admin,
            Field::Setting(key) => &mut self.draft.fields[key as usize],
        };
        let Some(cursor) = replace(text, r, value, limit) else {
            return;
        };
        match field {
            Field::Username => {
                self.account.reset();
                self.password.clear();
                self.remember = false;
            }
            Field::Password => self.account.reset(),
            Field::Setting(Setting::Target | Setting::TestApp) => self.draft.diagnosis.clear(),
            _ => {}
        }
        self.marked = compose.then_some(start..cursor.end);
        self.selection = cursor;
        self.message.clear();
        if !field.sensitive() {
            window.notify_text_input_changed(&self.focus);
        }
        cx.notify();
    }
    pub(super) fn key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let k = &event.keystroke;
        if self.account.changing || self.marked.is_some() {
            return;
        }
        match k.key.as_str() {
            "escape" => self.handle(
                if self.dialog.is_some() {
                    Command::Cancel
                } else {
                    Command::Home
                },
                window,
                cx,
            ),
            "enter" if self.dialog.is_some() => self.handle(Command::Confirm, window, cx),
            "tab" if matches!(self.dialog, Some(Dialog::Password)) => {
                let next = if let Some(Field::Account(i)) = self.field {
                    (i + 1) % 3
                } else {
                    0
                };
                self.set_field(Some(Field::Account(next)));
            }
            "tab"
                if self.dialog.is_none()
                    && self.page.is_none()
                    && self.running.is_none()
                    && self.profile.is_some() =>
            {
                self.set_field(Some(if self.field == Some(Field::Username) {
                    Field::Password
                } else {
                    Field::Username
                }));
            }
            "tab"
                if matches!(
                    self.field,
                    Some(Field::Setting(Setting::Pin | Setting::Repeat))
                ) =>
            {
                self.set_field(Some(Field::Setting(
                    if self.field == Some(Field::Setting(Setting::Pin)) {
                        Setting::Repeat
                    } else {
                        Setting::Pin
                    },
                )));
            }
            "enter"
                if matches!(
                    self.field,
                    Some(Field::Setting(Setting::Pin | Setting::Repeat))
                ) =>
            {
                self.handle(Command::Edit(Edit::Export), window, cx)
            }
            _ if self.field.is_none() => return,
            "enter" if self.page.is_none() => self.handle(Command::Power, window, cx),
            "a" if k.modifiers.control && !k.modifiers.alt => self.selection = 0..self.text().len(),
            "v" if k.modifiers.control && !k.modifiers.alt => {
                if let Some(s) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    self.insert(None, &s, false, window, cx);
                }
            }
            key => {
                let (prev, next) = adjacent(self.text(), &self.selection);
                match key {
                    "backspace" | "delete" => {
                        self.selection =
                            deletion(self.text(), self.selection.clone(), key == "backspace");
                        self.insert(None, "", false, window, cx);
                    }
                    "left" => self.selection = prev..prev,
                    "right" => self.selection = next..next,
                    "home" => self.selection = 0..0,
                    "end" => self.selection = self.text().len()..self.text().len(),
                    _ => return,
                }
            }
        }
        cx.stop_propagation();
        cx.notify()
    }
}

#[cfg(windows)]
impl EntityInputHandler for Desktop {
    // GPUI Windows 用此值关联/解除 IMM 上下文。保留处理器以接收 WM_CHAR，
    // 不在 KeyDown 再插入字符，保证布局、Shift、小键盘和重复键由系统处理。
    fn accepts_text_input(&self, _: &mut Window, _: &mut Context<Self>) -> bool {
        self.field.is_some_and(|f| !f.sensitive())
    }
    fn text_for_range(
        &mut self,
        r: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        if self.field?.sensitive() {
            return None;
        }
        let range = bytes(self.text(), r);
        *actual = Some(self.utf16(&range));
        Some(self.text()[range].to_owned())
    }
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.utf16(&self.selection),
            reversed: false,
        })
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|r| self.utf16(r))
    }
    fn unmark_text(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        w.notify_text_input_changed(&self.focus);
        cx.notify()
    }
    fn replace_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        s: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert(r, s, false, w, cx)
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        s: &str,
        selected: Option<Range<usize>>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.field.is_some_and(Field::sensitive) {
            return;
        }
        self.insert(r, s, true, w, cx);
        if let (Some(mark), Some(sel)) = (&self.marked, selected) {
            let local = bytes(&self.text()[mark.clone()], sel);
            self.selection = mark.start + local.start..mark.start + local.end;
        }
    }
    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(bounds)
    }
    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.utf16(&self.selection).end)
    }
}

#[cfg(test)]
mod tests {
    use super::{bytes, deletion, replace};
    #[test]
    fn sensitive_insert_paste_selection_and_limit() {
        let mut text = String::new();
        let mut cursor = 0..0;
        for c in ["A", "!", "2", "🌐"] {
            cursor = replace(&mut text, cursor, c, 255).unwrap();
        }
        assert_eq!(text, "A!2🌐");
        assert_eq!(cursor, 7..7);
        assert_eq!(replace(&mut text, 1..3, "粘贴", 255), Some(7..7));
        assert_eq!(text, "A粘贴🌐");
        assert!(replace(&mut text, 0..1, "\n", 255).is_none());
        let len = text.len();
        assert_eq!(
            replace(&mut text, 0..len, &"a".repeat(255), 255),
            Some(255..255)
        );
        assert!(replace(&mut text, 255..255, "b", 255).is_none());
        assert_eq!(text.len(), 255);
    }
    #[test]
    fn repeated_backspace_and_delete() {
        let mut s = "a中🌐b".to_owned();
        let mut r = 4..4;
        for backwards in [true, true, true, false, false, false] {
            let range = deletion(&s, r, backwards);
            r = replace(&mut s, range, "", 255).unwrap();
        }
        assert!(s.is_empty());
        assert_eq!(r, 0..0);
        assert_eq!(deletion("abc", 1..3, true), 1..3);
    }
    #[test]
    fn chinese_and_surrogates() {
        assert_eq!(bytes("吴🌐a", 1..3), 3..7);
        assert_eq!(bytes("吴🌐a", 2..4), 3..8);
    }
}
