//! Only the local config can map a ticket to an SDK nickname and ADB device.
use super::*;
use std::collections::HashSet;

#[derive(Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Instance {
    pub name: String,
    serial: String,
}

#[derive(Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Account {
    pub alias: String,
    pub nickname: String,
    pub instances: Vec<String>,
}

impl Account {
    pub fn key(&self) -> String {
        format!("{:x}", Sha256::digest(self.nickname.as_bytes()))
    }

    pub fn allows(&self, name: &str) -> bool {
        self.instances.iter().any(|id| id == name)
    }
}

#[derive(Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Pool {
    pub instances: [Instance; 2],
    pub accounts: Vec<Account>,
    pub quest: String,
    route: Vec<String>,
    max_ap: u32,
    #[serde(skip)]
    pub live: bool,
}

fn identifier(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

impl Pool {
    pub fn parse(data: &[u8], live: bool) -> Result<Self> {
        let mut pool: Self = serde_json::from_slice(data)?;
        pool.live = live;
        pool.validate()?;
        Ok(pool)
    }

    pub fn validate(&mut self) -> Result<()> {
        let pool = self;
        pool.instances.sort_by(|a, b| a.name.cmp(&b.name));
        let [a, b] = &pool.instances;
        if a.name == b.name || a.serial == b.serial {
            return Err("Duplicate instance name or ADB endpoint".into());
        }
        for slot in &pool.instances {
            let addr: SocketAddrV4 = slot.serial.parse()?;
            if !identifier(&slot.name)
                || addr.ip() != &Ipv4Addr::LOCALHOST
                || addr.port() == 0
                || addr.to_string() != slot.serial
            {
                return Err("Expected a BlueStacks name and 127.0.0.1:PORT".into());
            }
        }
        if pool.accounts.is_empty()
            || pool.max_ap == 0
            || pool.quest.trim().is_empty()
            || pool.route.is_empty()
            || pool.route.iter().any(|s| s.trim().is_empty())
        {
            return Err("Missing accounts, quest, AP limit or route".into());
        }
        let mut aliases = HashSet::new();
        let mut names = HashSet::new();
        for account in &pool.accounts {
            let nickname = account.nickname.trim();
            if !identifier(&account.alias)
                || !aliases.insert(&account.alias)
                || nickname.is_empty()
                || nickname != account.nickname
                || nickname.chars().any(char::is_control)
                || !names.insert(nickname)
            {
                return Err("Expected unique ASCII aliases and distinct full SDK nicknames".into());
            }
            if account.instances.is_empty()
                || account.instances.iter().collect::<HashSet<_>>().len() != account.instances.len()
                || account.instances.iter().any(|id| !pool.has_instance(id))
            {
                return Err("Each account needs a valid list of authorized instances".into());
            }
        }
        Ok(())
    }

    // Adding accounts does not invalidate existing codes. Each order independently
    // pins both the alias and the original nickname digest.
    pub fn profile_key(&self) -> Result<String> {
        let mode = if self.live { "live" } else { "demo" };
        let data = serde_json::to_vec(&(&self.instances, &self.quest, &self.route, self.max_ap))?;
        Ok(format!("{mode}:pool:{:x}", Sha256::digest(data)))
    }

    pub fn has_instance(&self, id: &str) -> bool {
        self.instances.iter().any(|slot| slot.name == id)
    }

    pub fn aliases(&self) -> impl Iterator<Item = &str> {
        self.accounts.iter().map(|a| a.alias.as_str())
    }

    pub fn account(&self, alias: &str) -> Result<&Account> {
        self.accounts
            .iter()
            .find(|a| a.alias == alias)
            .ok_or_else(|| "Unknown account alias".into())
    }

    pub fn bindings(&self, slot: Option<&str>) -> Vec<String> {
        self.accounts
            .iter()
            .filter(|a| slot.is_none_or(|id| a.allows(id)))
            .map(|a| format!("{}:{}", a.alias, a.key()))
            .collect()
    }

    pub fn list(&self) -> Result<()> {
        for slot in &self.instances {
            if self.live {
                bluestacks::check_binding(&slot.name, &slot.serial)?;
            }
            println!("{}  {}", slot.name, slot.serial);
        }
        for a in &self.accounts {
            println!("{}  {}", a.alias, a.instances.join(", "));
        }
        Ok(())
    }

    pub fn resolve(&self, name: &str, binding: &Assignment) -> Result<Live> {
        let slot = self
            .instances
            .iter()
            .find(|s| s.name == name)
            .ok_or("Unknown instance")?;
        let account = self.account(&binding.alias)?;
        if binding.instance != name || !account.allows(name) || binding.account_key != account.key()
        {
            return Err("Order and local account binding disagree".into());
        }
        Ok(Live {
            serial: slot.serial.clone(),
            instance: Some(slot.name.clone()),
            account: account.nickname.clone(),
            manual_login: false,
            quest: self.quest.clone(),
            route: self.route.clone(),
            max_ap: Some(self.max_ap),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const SAMPLE: &str = include_str!("../pool.example.json");

    #[test]
    fn refuses_ambiguous_or_unsafe_config() {
        for bad in [
            SAMPLE.replace("示例乙", "示例甲"),
            SAMPLE.replace("player_b", "player_a"),
            SAMPLE.replace("Tiramisu64_1", "Tiramisu64"),
            SAMPLE.replace("5565", "5555"),
            SAMPLE.replace("127.0.0.1", "192.168.0.1"),
            SAMPLE.replace("[\"Tiramisu64\"]", "[\"absent\"]"),
            SAMPLE.replace("[\"Tiramisu64\"]", "[]"),
            SAMPLE.replace("\"max_ap\": 10", "\"password\": \"junk\""),
            SAMPLE.replace("\"max_ap\": 10", "\"max_ap\": 0"),
        ] {
            assert!(Pool::parse(bad.as_bytes(), true).is_err());
        }
    }

    #[test]
    fn worker_checks_device_and_account_before_any_device_io() {
        let p = Pool::parse(SAMPLE.as_bytes(), true).unwrap();
        let mut a = Assignment {
            instance: "Tiramisu64".into(),
            alias: "player_a".into(),
            account_key: p.account("player_a").unwrap().key(),
        };
        let live = p.resolve("Tiramisu64", &a).unwrap();
        assert_eq!(live.serial, "127.0.0.1:5555");
        assert_eq!(live.account, "示例甲");
        assert!(!live.manual_login);
        assert_eq!(live.max_ap, Some(10));
        assert!(p.resolve("Tiramisu64_1", &a).is_err());
        a.instance = "Tiramisu64_1".into();
        assert!(p.resolve("Tiramisu64_1", &a).is_err());
        a.alias = "player_c".into();
        assert!(p.resolve("Tiramisu64_1", &a).is_err());
        a.account_key = p.account("player_c").unwrap().key();
        assert_eq!(
            p.resolve("Tiramisu64_1", &a).unwrap().serial,
            "127.0.0.1:5565"
        );
        assert_ne!(
            p.profile_key().unwrap(),
            Pool::parse(SAMPLE.as_bytes(), false)
                .unwrap()
                .profile_key()
                .unwrap()
        );
    }
}
