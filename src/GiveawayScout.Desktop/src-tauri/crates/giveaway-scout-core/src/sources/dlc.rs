use crate::GameStore;

// GamerPower labels all loot as DLC, including redemption codes and currency.
// Check the acquisition method, not the contents: a skin can be a store DLC.
pub(super) fn library_dlc(
    store: GameStore,
    title: &str,
    description: Option<&str>,
    instructions: Option<&str>,
    direct_product: bool,
) -> bool {
    let title = words(title);
    let text = format!(
        "{title}\n{}\n{}",
        words(description.unwrap_or_default()),
        words(instructions.unwrap_or_default()),
    );
    if [
        " in game content ",
        " in game items ",
        " credits ",
        " coins ",
        " gems ",
        " points ",
    ]
    .iter()
    .any(|phrase| title.contains(phrase))
        || [
            " in game code ",
            " in game key ",
            " in game redemption ",
            " in game shop ",
            " in game store ",
            " inside the game ",
            " inside game ",
            " redeem in game ",
            " redeem it in game ",
            " key in game ",
            " code in game ",
            " code in the game ",
            " key in the game ",
            " in the game client ",
            " promo code ",
            " bonus code ",
            " currency ",
            " not steam keys ",
            " not a steam key ",
            " account linking ",
            " linked account ",
            // A collection page can advertise unrelated games and subscriptions.
            " games with free add ons ",
        ]
        .iter()
        .any(|phrase| text.contains(phrase))
        || requires_account_link(&text)
    {
        return false;
    }

    if direct_product || text.contains(" add to library ") || text.contains(" add to your library ")
    {
        return true;
    }
    let store_markers: &[&str] = match store {
        GameStore::Steam => &[
            " steam key ",
            " steam keys ",
            " steam dlc ",
            " steam library ",
            " free on steam ",
            " dlc on steam ",
            " product on steam ",
            " key on steam ",
            " via steam ",
            " steam store ",
        ],
        GameStore::EpicGames => &[
            " epic games key ",
            " epic games store key ",
            " epic games library ",
            " epic library ",
            " epic games dlc ",
            " free on epic games ",
            " dlc on epic games ",
            " via epic games ",
            " free on the epic games store ",
            " dlc on the epic games store ",
        ],
        GameStore::Gog => &[
            " gog key ",
            " gog com key ",
            " gog library ",
            " gog dlc ",
            " free on gog ",
            " dlc on gog ",
            " key on gog ",
            " via gog ",
        ],
        // A phone offer may not identify a storefront in the platforms field.
        GameStore::Unknown => &[" on google play ", " on the app store "],
    };
    store_markers.iter().any(|phrase| text.contains(phrase))
}

fn requires_account_link(text: &str) -> bool {
    let mut tokens = text.split_whitespace();
    while let Some(word) = tokens.next() {
        if matches!(word, "link" | "linking" | "connect" | "connecting")
            && tokens
                .clone()
                .take(4)
                .any(|word| matches!(word, "account" | "accounts"))
        {
            return true;
        }
    }
    false
}

// Pad the words so a marker like "on Steam" never matches "on Steampunk".
fn words(text: &str) -> String {
    let mut result = String::from(" ");
    for word in text
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
    {
        result.push_str(word);
        result.push(' ');
    }
    result.make_ascii_lowercase();
    result
}
