//! The left side of Cine: the lists of the addons and what they can be narrowed to, with their names in the user's language.
use winrust_common::t;

/// A catalog of an addon.
#[derive(Default)]
pub struct List {
    pub id: String,
    /// The segment it belongs under.
    pub kind: usize,
    pub name: String,
    pub addon: String,
    pub genres: Vec<String>,
    /// It wants one of its genres.
    pub must: bool,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Entry {
    Head(&'static str),
    /// What whoever sits there has begun, and their list.
    Own(usize),
    /// By its number in the state.
    List(usize),
    /// Empty: all of them.
    Genre(String),
}

impl Entry {
    pub fn high(&self) -> i32 {
        if matches!(self, Entry::Head(_)) { 38 } else { 32 }
    }
}

pub fn own(i: usize) -> &'static str {
    match i {
        BEGUN => t!("Продолжить просмотр", "Continue watching", pt: "Continuar assistindo"),
        _ => t!("Мой список", "My list", pt: "Minha lista"),
    }
}
pub const BEGUN: usize = 0;
pub const MINE: usize = 1;

/// The lists of `kind`, then the genres of the one that is open.
pub fn entries(lists: &[List], kind: usize, open: usize) -> Vec<Entry> {
    let mut all = vec![Entry::Head(t!("Обзор", "Browse", pt: "Explorar"))];
    all.extend(lists.iter().enumerate().filter(|(_, l)| l.kind == kind).map(|x| Entry::List(x.0)));
    if all.len() == 1 {
        return vec![];
    }
    let Some(l) = lists.get(open).filter(|l| l.kind == kind && !l.genres.is_empty()) else { return all };
    let years = l.genres.iter().all(|g| g.len() == 4 && g.bytes().all(|b| b.is_ascii_digit()));
    all.push(Entry::Head(if years { t!("Год", "Year", pt: "Ano") } else { t!("Жанр", "Genre", pt: "Gênero") }));
    if !l.must {
        all.push(Entry::Genre(String::new()));
    }
    let mut genres = l.genres.clone();
    if !years {
        let plain = |c| match c {
            'á' | 'ã' => 'a',
            'ç' => 'c',
            'é' => 'e',
            'í' => 'i',
            c => c,
        };
        genres.sort_by_key(|g| genre(g).to_lowercase().chars().map(plain).collect::<String>());
    }
    all.extend(genres.into_iter().map(Entry::Genre));
    all
}

/// The list of `kind` that is like the one at `open`: where a change of kind leads.
pub fn alike(lists: &[List], kind: usize, open: usize) -> Option<usize> {
    let name = lists.get(open).map(|l| (&l.name, &l.addon));
    let of = || lists.iter().enumerate().filter(|(_, l)| l.kind == kind);
    of().find(|(_, l)| Some((&l.name, &l.addon)) == name).or_else(|| of().next()).map(|x| x.0)
}

/// The names of the official catalogue; the others say theirs, with the addon's when two are called the same.
pub fn name(lists: &[List], i: usize) -> String {
    let l = &lists[i];
    let twice = lists.iter().filter(|o| o.kind == l.kind && o.name == l.name).count() > 1;
    let own = match l.name.as_str() {
        "Popular" => t!("Популярное", "Popular", pt: "Populares"),
        "New" => t!("По годам", "By year", pt: "Por ano"),
        "Featured" => t!("Рекомендуемое", "Featured", pt: "Em destaque"),
        "" => &l.addon,
        n => n,
    };
    if twice && !l.name.is_empty() { format!("{own} · {}", l.addon) } else { own.into() }
}

pub fn genre(g: &str) -> &str {
    match g {
        "" => t!("Все", "All", pt: "Todos"),
        "Action" => t!("Боевик", "Action", pt: "Ação"),
        "Adventure" => t!("Приключения", "Adventure", pt: "Aventura"),
        "Animation" => t!("Мультфильмы", "Animation", pt: "Animação"),
        "Biography" => t!("Биография", "Biography", pt: "Biografia"),
        "Comedy" => t!("Комедия", "Comedy", pt: "Comédia"),
        "Crime" => t!("Криминал", "Crime", pt: "Crime"),
        "Documentary" => t!("Документальные", "Documentary", pt: "Documentário"),
        "Drama" => t!("Драма", "Drama", pt: "Drama"),
        "Family" => t!("Семейные", "Family", pt: "Família"),
        "Fantasy" => t!("Фэнтези", "Fantasy", pt: "Fantasia"),
        "Game-Show" => t!("Телеигры", "Game show", pt: "Competição"),
        "History" => t!("История", "History", pt: "História"),
        "Horror" => t!("Ужасы", "Horror", pt: "Terror"),
        "Mystery" => t!("Детектив", "Mystery", pt: "Mistério"),
        "Reality-TV" => t!("Реалити-шоу", "Reality TV", pt: "Reality show"),
        "Romance" => t!("Мелодрама", "Romance", pt: "Romance"),
        "Sci-Fi" => t!("Фантастика", "Sci-Fi", pt: "Ficção científica"),
        "Sport" => t!("Спорт", "Sport", pt: "Esporte"),
        "Talk-Show" => t!("Ток-шоу", "Talk show", pt: "Entrevistas"),
        "Thriller" => t!("Триллер", "Thriller", pt: "Suspense"),
        "War" => t!("Военные", "War", pt: "Guerra"),
        "Western" => t!("Вестерн", "Western", pt: "Faroeste"),
        g => g,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(kind: usize, name: &str, genres: &[&str], must: bool) -> List {
        let genres = genres.iter().map(|g| g.to_string()).collect();
        List { kind, name: name.into(), addon: "A".into(), genres, must, ..Default::default() }
    }

    #[test]
    fn the_side_follows_the_open_list() {
        let all = [
            list(0, "Popular", &["War", "Action"], false),
            list(0, "New", &["2026", "2025"], true),
            list(1, "New", &["2026"], true),
            list(1, "x", &[], false),
        ];
        let e = entries(&all, 0, 0);
        assert_eq!((&e[1], &e[2], &e[4]), (&Entry::List(0), &Entry::List(1), &Entry::Genre(String::new())));
        assert_eq!(e.len(), 7);
        // years keep their order, and there is no "all"
        assert_eq!(entries(&all, 0, 1)[4..], [Entry::Genre("2026".into()), Entry::Genre("2025".into())]);
        assert_eq!(entries(&all, 1, 3).len(), 3);
        assert!(entries(&all, 2, 0).is_empty());
        assert_eq!((alike(&all, 1, 1), alike(&all, 1, 0), alike(&all, 2, 0)), (Some(2), Some(2), None));
        assert_eq!(name(&all, 3), "x");
    }
}
