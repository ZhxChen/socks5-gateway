//! 菜单按弹出时的快照解释命令，配置列表变化时也不会选错配置。
#[cfg(windows)]
pub mod native;

#[derive(Debug, PartialEq, Eq)]
pub enum TrayAction {
    Show,
    Power(bool),
    Select(String),
    Quit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Power {
    Off,
    On,
    Stopping,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TraySnapshot {
    pub power: Power,
    pub active: Option<String>,
    pub profiles: Vec<(String, String)>,
}

pub const SHOW: u32 = 1;
pub const POWER: u32 = 2;
pub const QUIT: u32 = 3;
const FIRST_PROFILE: u32 = 4;

impl TraySnapshot {
    pub fn replace_if_changed(&mut self, next: Self) -> bool {
        if *self == next {
            return false;
        }
        *self = next;
        true
    }

    pub fn power_item(&self) -> (&'static str, bool) {
        match self.power {
            Power::Stopping => ("正在关闭代理…", false),
            Power::Off => ("开启代理", self.active.is_some()),
            Power::On => ("关闭代理", true),
        }
    }

    pub fn profiles(&self) -> impl Iterator<Item = (u32, &str, bool)> {
        (FIRST_PROFILE..=u32::MAX)
            .zip(&self.profiles)
            .map(|(cmd, (id, name))| (cmd, name.as_str(), self.active.as_ref() == Some(id)))
    }

    pub fn action(&self, cmd: u32) -> Option<TrayAction> {
        match cmd {
            SHOW => Some(TrayAction::Show),
            QUIT => Some(TrayAction::Quit),
            POWER if self.power_item().1 => Some(TrayAction::Power(self.power == Power::Off)),
            _ => {
                let index = cmd.checked_sub(FIRST_PROFILE)? as usize;
                let (id, _) = self.profiles.get(index)?;
                (self.active.as_ref() != Some(id) && self.power != Power::Stopping)
                    .then(|| TrayAction::Select(id.clone()))
            }
        }
    }

    pub fn tooltip(&self) -> [u16; 128] {
        let name = self
            .profiles
            .iter()
            .find(|(id, _)| Some(id) == self.active.as_ref());
        let status = match self.power {
            Power::On => "代理已开启",
            Power::Off => "代理未开启",
            Power::Stopping => "正在关闭代理…",
        };
        let mut text = format!("socks5-client · {status}");
        if let Some((_, name)) = name {
            text.push_str(&format!("（{name}）"));
        }
        let mut tip = [0; 128];
        let mut n = 0;
        for ch in text.chars() {
            if n + ch.len_utf16() >= tip.len() || ch == '\0' {
                break;
            }
            n += ch.encode_utf16(&mut tip[n..]).len();
        }
        tip
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> TraySnapshot {
        TraySnapshot {
            active: Some("a".into()),
            profiles: vec![("a".into(), "上海".into()), ("b".into(), "广州".into())],
            power: Power::Off,
        }
    }
    #[test]
    fn command_bounds_and_checked_item() {
        let s = sample();
        assert_eq!(s.action(0), None);
        assert_eq!(s.action(SHOW), Some(TrayAction::Show));
        assert_eq!(s.action(QUIT), Some(TrayAction::Quit));
        assert_eq!(
            s.profiles().collect::<Vec<_>>(),
            [(4, "上海", true), (5, "广州", false)]
        );
        assert_eq!(s.action(4), None);
        assert_eq!(s.action(5), Some(TrayAction::Select("b".into())));
        assert_eq!(s.action(6), None);
        assert_eq!(s.action(u32::MAX), None);
    }
    #[test]
    fn empty_store_and_stopping_disable_commands() {
        let mut s = sample();
        s.power = Power::Stopping;
        assert_eq!(s.action(POWER), None);
        assert_eq!(s.action(5), None);
        s.power = Power::Off;
        s.active = None;
        s.profiles.clear();
        assert_eq!(s.profiles().count(), 0);
        assert_eq!(s.action(POWER), None);
        assert_eq!(s.action(4), None);
    }
    #[test]
    fn changes_update_power_and_tooltip() {
        let mut s = sample();
        assert!(!s.replace_if_changed(s.clone()));
        assert_eq!(s.action(POWER), Some(TrayAction::Power(true)));
        let mut next = s.clone();
        next.active = Some("b".into());
        next.power = Power::On;
        assert!(s.replace_if_changed(next));
        assert_eq!(s.action(POWER), Some(TrayAction::Power(false)));
        assert!(String::from_utf16(&s.tooltip())
            .unwrap()
            .starts_with("socks5-client · 代理已开启（广州）"));
    }
    #[test]
    fn truncation_preserves_surrogates_and_terminator() {
        for prefix in ["", "x"] {
            let mut s = sample();
            s.profiles[0].1 = format!("{prefix}{}", "🌏".repeat(100));
            let tip = s.tooltip();
            assert_eq!(tip[127], 0);
            assert!(String::from_utf16(&tip).is_ok());
            assert!(tip[125] != 0);
        }
    }
}
