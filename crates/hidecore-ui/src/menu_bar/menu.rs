//! The menu as macOS and Windows show it.

use std::collections::HashMap;

use tray_icon::menu::{IsMenuItem, Menu, MenuItem, PredefinedMenuItem, Result, Submenu};

use super::{Command, Entry};

/// A menu of `entries`, and what each of its items means, by its ID.
pub fn of(entries: &[Entry]) -> Result<(Menu, HashMap<String, Command>)> {
    let mut commands = HashMap::new();
    let menu = Menu::new();
    for item in build(entries, &mut commands)? {
        menu.append(&*item)?;
    }
    Ok((menu, commands))
}

/// The system's items for `entries`, and what each means, by its ID. An ID
/// tells its command: a menu that is open while a newer one takes its place
/// never means something else.
fn build(
    entries: &[Entry],
    commands: &mut HashMap<String, Command>,
) -> Result<Vec<Box<dyn IsMenuItem>>> {
    let mut items: Vec<Box<dyn IsMenuItem>> = Vec::new();
    for entry in entries {
        items.push(match entry {
            Entry::Text(text) => Box::new(MenuItem::new(plain(text), false, None)),
            Entry::Item(title, command) => {
                let id = format!("{command:?}");
                commands.insert(id.clone(), command.clone());
                Box::new(MenuItem::with_id(id, plain(title), true, None))
            }
            Entry::Submenu(title, entries) => {
                let submenu = Submenu::new(plain(title), true);
                for item in build(entries, commands)? {
                    submenu.append(&*item)?;
                }
                Box::new(submenu)
            }
            Entry::Separator => Box::new(PredefinedMenuItem::separator()),
        });
    }
    Ok(items)
}

/// A title without a shortcut's mark, which `&` is.
fn plain(title: &str) -> String {
    title.replace('&', "&&")
}

#[cfg(all(test, windows))]
mod tests {
    use tray_icon::menu::MenuItemKind;

    use super::*;

    #[test]
    fn it_has_the_entries_and_what_they_do() {
        let shell = Command::Shell("a&b".into());
        let entries = [
            Entry::Text("Running".into()),
            Entry::Separator,
            Entry::Submenu(
                "Open Shell".into(),
                vec![Entry::Item("a&b".into(), shell.clone())],
            ),
            Entry::Item("Quit hideCore".into(), Command::Quit),
        ];
        let (menu, commands) = of(&entries).unwrap();
        let [
            MenuItemKind::MenuItem(state),
            MenuItemKind::Predefined(_),
            MenuItemKind::Submenu(shells),
            MenuItemKind::MenuItem(quit),
        ] = &menu.items()[..]
        else {
            panic!("another menu");
        };
        assert!(!state.is_enabled());
        assert_eq!(commands.get(&quit.id().0), Some(&Command::Quit));
        let [MenuItemKind::MenuItem(item)] = &shells.items()[..] else {
            panic!("another submenu");
        };
        assert_eq!(item.text(), "a&&b");
        assert_eq!(commands.get(&item.id().0), Some(&shell));
        assert_eq!(commands.len(), 2);
    }
}
