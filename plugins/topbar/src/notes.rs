//! The notifications panel: "do not disturb" with how long it lasts, then every notification Windows keeps, by day and by
//! program. It opens from the notifications' title under the calendar.
use super::*;
use crate::{
    notif::{self, Note},
    usage,
};

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Hit {
    Clear,
    Quiet,     // the switch and its card
    For(u8),   // 0 an hour, 1 until tomorrow, 2 until switched off
    Shut(u32), // dismiss the group whose newest notification is this one
    More(u32), // show or hide the rest of that group
    Open(u32), // read it in full
}

pub(crate) const SIZE: (i32, i32) = (412, 640);
const DND: i32 = 58; // top of the "do not disturb" card
const HEAD: i32 = 40; // a group's title
const ROW: i32 = 54;
const MORE: i32 = 34;

thread_local! {
    static SCROLL: Cell<i32> = const { Cell::new(0) };
    static AT: Cell<motion::Slide> = const { Cell::new(motion::Slide::NEW) }; // where the list is drawn
    static OPEN: RefCell<Vec<(i64, String)>> = const { RefCell::new(Vec::new()) }; // groups shown whole
}

struct Group {
    day: i64,
    app: String,
    list: Vec<Note>,
    whole: bool,
}

impl Group {
    fn key(&self) -> u32 {
        self.list[0].id
    }
    fn shown(&self) -> usize {
        if self.whole { self.list.len() } else { 1 }
    }
    fn height(&self) -> i32 {
        HEAD + ROW * self.shown() as i32 + if self.list.len() > 1 { MORE } else { 4 }
    }
}

/// The newest first list, as groups: a program appears once a day, where its newest notification is.
fn group(list: &[Note], zone: i64) -> Vec<Group> {
    let mut v: Vec<Group> = vec![];
    for n in list {
        let day = (n.at + zone).div_euclid(86_400);
        match v.iter_mut().find(|g| g.day == day && g.app == n.app) {
            Some(g) => g.list.push(n.clone()),
            None => v.push(Group { day, app: n.app.clone(), list: vec![n.clone()], whole: false }),
        }
    }
    v.sort_by_key(|g| std::cmp::Reverse(g.day)); // stable: inside a day the order stays
    v
}

fn groups() -> Vec<Group> {
    let list = notif::LIST.lock().unwrap().clone().unwrap_or_default();
    let mut v = group(&list, usage::zone());
    OPEN.with_borrow(|o| v.iter_mut().for_each(|g| g.whole = o.iter().any(|(d, a)| *d == g.day && *a == g.app)));
    v
}

/// Where the list begins: under the card, which is taller while its three buttons show.
fn list_top() -> i32 {
    if notif::quiet().is_some() { 174 } else { 130 }
}

/// Each group with the y of its card, and the whole height. A day's name takes 32 above its first card.
fn places(v: &[Group]) -> (Vec<(i32, bool)>, i32) {
    let (mut y, mut day, mut out) = (0, None, vec![]);
    for g in v {
        let first = day != Some(g.day);
        if first {
            y += if day.is_some() { 36 } else { 30 };
        }
        day = Some(g.day);
        out.push((y, first));
        y += g.height() + 8;
    }
    (out, y)
}

fn far(v: &[Group]) -> i32 {
    (places(v).1 + 8 - (SIZE.1 - list_top())).max(0)
}

pub(crate) fn opened() {
    SCROLL.set(0);
    AT.set(motion::Slide::NEW);
    OPEN.with_borrow_mut(Vec::clear);
    motion::forget(|k| (720_000..721_000).contains(&k));
    notif::refresh();
}

pub(crate) fn wheel(up: bool) {
    SCROLL.set((SCROLL.get() + if up { -96 } else { 96 }).clamp(0, far(&groups())));
}

fn r(l: i32, t: i32, rr: i32, b: i32) -> RECT {
    RECT { left: sc(l), top: sc(t), right: sc(rr), bottom: sc(b) }
}

fn chips() -> [(&'static str, i32, i32); 3] {
    [
        (t!("1 час", "1 hour", pt: "1 hora", es: "1 hora", de: "1 Stunde", fr: "1 heure"), 30, 76),
        (
            t!("До завтра", "Until tomorrow", pt: "Até amanhã", es: "Hasta mañana", de: "Bis morgen", fr: "Jusqu’à demain"),
            112,
            110,
        ),
        (
            t!("Пока не выключу", "Until I turn it off", pt: "Até eu desligar", es: "Hasta que lo apague", de: "Bis ich es ausschalte", fr: "Jusqu’à l’arrêt"),
            228,
            152,
        ),
    ]
}

pub(crate) fn rects() -> Vec<(RECT, Hit)> {
    let w = SIZE.0;
    let v = groups();
    let mut out = vec![];
    let top = list_top() - SCROLL.get();
    for (g, (y, _)) in v.iter().zip(places(&v).0) {
        let y = top + y;
        out.extend((0..g.shown()).map(|i| {
            (r(20, y + HEAD + ROW * i as i32, w - 20, y + HEAD + ROW * (i as i32 + 1)), Hit::Open(g.list[i].id))
        }));
        if g.list.len() > 1 {
            let t = y + HEAD + ROW * g.shown() as i32;
            out.push((r(50, t, 200, t + MORE - 4), Hit::More(g.key())));
        }
        out.push((r(w - 52, y + 4, w - 20, y + 36), Hit::Shut(g.key())));
    }
    out.retain(|(b, _)| b.top >= sc(list_top() - 24)); // not through the head
    // the last found wins
    if !v.is_empty() {
        out.push((r(w - 124, 16, w - 16, 48), Hit::Clear));
    }
    out.push((r(16, DND, w - 16, DND + 60), Hit::Quiet));
    if notif::quiet().is_some() {
        out.extend(
            chips().iter().enumerate().map(|(i, &(_, x, cw))| (r(x, DND + 60, x + cw, DND + 92), Hit::For(i as u8))),
        );
    }
    out
}

/// 8 o'clock tomorrow, local.
fn tomorrow(now: i64, zone: i64) -> i64 {
    ((now + zone).div_euclid(86_400) + 1) * 86_400 + 8 * 3600 - zone
}

pub(crate) fn click(h: Hit) {
    let now = usage::utc_now();
    match h {
        Hit::Clear => notif::clear(),
        Hit::Quiet => notif::set_quiet(if notif::quiet().is_some() { None } else { Some(now + 3600) }),
        Hit::For(i) => notif::set_quiet(Some(match i {
            0 => now + 3600,
            1 => tomorrow(now, usage::zone()),
            _ => 0,
        })),
        Hit::Shut(id) => {
            if let Some(g) = groups().into_iter().find(|g| g.key() == id) {
                notif::dismiss(g.list.iter().map(|n| n.id).collect());
            }
        }
        Hit::More(id) => {
            if let Some(g) = groups().into_iter().find(|g| g.key() == id) {
                OPEN.with_borrow_mut(|o| {
                    let n = o.len();
                    o.retain(|(d, a)| *d != g.day || *a != g.app);
                    if o.len() == n {
                        o.push((g.day, g.app));
                    }
                });
            }
        }
        Hit::Open(id) => notif::open(id),
    }
    SCROLL.set(SCROLL.get().min(far(&groups())));
}

fn day_name(day: i64, today: i64) -> String {
    match today - day {
        0 => {
            t!("Сегодня", "Today", ja: "今日", pt: "Hoje", zh: "今天", es: "Hoy", de: "Heute", fr: "Aujourd’hui").into()
        }
        1 => {
            t!("Вчера", "Yesterday", ja: "昨日", pt: "Ontem", zh: "昨天", es: "Ayer", de: "Gestern", fr: "Hier").into()
        }
        n => {
            tf!("{n} дн. назад", "{n} days ago", ja: "{n} 日前", pt: "Há {n} dias", zh: "{n} 天前", es: "Hace {n} días", de: "Vor {n} Tagen", fr: "Il y a {n} jours")
        }
    }
}

fn quiet_line(until: Option<i64>, now: i64, zone: i64) -> String {
    match until {
        None => t!("Уведомления появляются на экране", "Notifications show on the screen", pt: "Os avisos aparecem na tela", es: "Los avisos salen en la pantalla", de: "Benachrichtigungen erscheinen", fr: "Les avis s’affichent à l’écran").into(),
        Some(0) => t!("Уведомления только собираются здесь", "Notifications are only kept here", pt: "Só guarda os avisos aqui", es: "Solo se guardan aquí", de: "Sie werden nur hier gesammelt", fr: "Gardés ici seulement").into(),
        Some(t) => {
            let (_, h) = usage::local(t, zone);
            if (t + zone).div_euclid(86_400) == (now + zone).div_euclid(86_400) {
                tf!("До {h}. Только собираются здесь", "Until {h}. Only kept here", pt: "Até {h}. Só guarda os avisos aqui", es: "Hasta las {h}. Solo se guardan aquí", de: "Bis {h}. Nur hier gesammelt", fr: "Jusqu’à {h}. Gardés ici")
            } else {
                tf!("До завтра, {h}", "Until tomorrow, {h}", pt: "Até amanhã, {h}. Só guarda os avisos", es: "Hasta mañana, {h}", de: "Bis morgen, {h}", fr: "Jusqu’à demain, {h}")
            }
        }
    }
}

/// The hover key of a thing that belongs to notification `id`.
fn hk(id: u32, kind: i32) -> i32 {
    720_100 + (id % 200) as i32 * 4 + kind
}

pub(crate) unsafe fn paint(dc: HDC, over: Option<Hit>) {
    let (p, w) = (pal(), SIZE.0);
    let (now, zone) = (usage::utc_now(), usage::zone());
    let quiet = notif::quiet();
    let v = groups();
    let mut at = AT.get();
    let top = at.to((list_top() - SCROLL.get()) as f32, motion::MEDIUM).round() as i32;
    if at.moving() {
        BUSY.set(true);
    }
    AT.set(at);
    let card = mix(p.bg, p.hover, 0.75);
    let today = (now + zone).div_euclid(86_400);
    for (g, (y, first)) in v.iter().zip(places(&v).0) {
        let y = top + y;
        if y > SIZE.1 || y + g.height() < 0 {
            continue;
        }
        if first {
            SelectObject(dc, fnt(14, 400, false));
            text(dc, &day_name(g.day, today), r(16, y - 28, w - 16, y - 6), p.dim, DT_LEFT);
        }
        fill(dc, r(16, y, w - 16, y + g.height()), card, sc(16));
        SelectObject(dc, fnt(16, 400, true));
        text(dc, "\u{E8BD}", r(24, y + 4, 54, y + 36), p.dim, DT_CENTER);
        SelectObject(dc, fnt(14, 600, false));
        let name = if g.app.is_empty() { "Windows" } else { &g.app };
        let wide = (fly::text_w(name, 14, 600) * 100 / sc(100).max(1)).min(w - 170);
        text(dc, name, r(58, y + 4, 58 + wide + 4, y + 36), p.text, DT_LEFT | DT_END_ELLIPSIS);
        if g.list.len() > 1 {
            SelectObject(dc, fnt(14, 400, false));
            text(dc, &g.list.len().to_string(), r(70 + wide, y + 4, 110 + wide, y + 36), p.dim, DT_LEFT);
        }
        let x = r(w - 52, y + 4, w - 20, y + 36);
        let h = motion::hover(hk(g.key(), 0), over == Some(Hit::Shut(g.key())));
        if h > 0.0 {
            fill(dc, x, mix(card, p.active, h), sc(16));
        }
        SelectObject(dc, fnt(11, 400, true));
        text(dc, "\u{E711}", x, mix(p.dim, p.text, h), DT_CENTER);
        for (i, n) in g.list.iter().take(g.shown()).enumerate() {
            let t = y + HEAD + ROW * i as i32;
            let h = motion::hover(hk(n.id, 1), over == Some(Hit::Open(n.id)));
            if h > 0.0 {
                fill(dc, r(20, t, w - 20, t + ROW - 2), mix(card, p.active, h * 0.6), sc(12));
            }
            SelectObject(dc, fnt(14, 600, false));
            text(dc, &n.title, r(58, t + 5, w - 84, t + 26), p.text, DT_LEFT | DT_END_ELLIPSIS);
            SelectObject(dc, fnt(14, 400, false));
            text(dc, &usage::local(n.at, zone).1, r(w - 80, t + 5, w - 30, t + 26), p.dim, DT_RIGHT);
            text(dc, &n.body, r(58, t + 26, w - 30, t + 47), p.dim, DT_LEFT | DT_END_ELLIPSIS);
        }
        if g.list.len() > 1 {
            let t = y + HEAD + ROW * g.shown() as i32;
            let h = motion::hover(hk(g.key(), 2), over == Some(Hit::More(g.key())));
            let n = g.list.len() - 1;
            let s = if g.whole {
                t!("Свернуть", "Show less", pt: "Mostrar menos", es: "Ver menos", de: "Weniger", fr: "Réduire")
                    .to_string()
            } else {
                tf!("Ещё {n}", "{n} more", ja: "他 {n} 件", pt: "Mais {n}", zh: "还有 {n} 条", es: "{n} más", de: "{n} weitere", fr: "{n} de plus")
            };
            let ink = mix(p.dim, p.text, h);
            SelectObject(dc, fnt(14, 400, false));
            text(dc, &s, r(58, t, 220, t + MORE - 6), ink, DT_LEFT);
            let x = 64 + fly::text_w(&s, 14, 400) * 100 / sc(100).max(1);
            SelectObject(dc, fnt(10, 400, true));
            text(dc, if g.whole { "\u{E70E}" } else { "\u{E70D}" }, r(x, t, x + 20, t + MORE - 6), ink, DT_CENTER);
        }
    }
    if v.is_empty() {
        let read = notif::LIST.lock().unwrap().is_some();
        let s = if read {
            t!("Новых уведомлений нет", "No new notifications", ja: "新しい通知はありません", pt: "Nenhuma notificação nova", zh: "没有新通知", es: "No hay notificaciones nuevas", de: "Keine neuen Benachrichtigungen", fr: "Aucune nouvelle notification")
        } else {
            t!("Windows пока не показал уведомления", "Windows has not shared them yet", pt: "O Windows ainda não liberou as notificações", es: "Windows aún no las comparte", de: "Windows gibt sie noch nicht frei", fr: "Windows ne les partage pas encore")
        };
        SelectObject(dc, fnt(28, 400, true));
        text(dc, "\u{EA8F}", r(16, 320, w - 16, 370), p.dim, DT_CENTER);
        SelectObject(dc, fnt(14, 400, false));
        text(dc, s, r(16, 374, w - 16, 400), p.dim, DT_CENTER);
    }

    // the head lies over the list
    let k = motion::level(720_000, quiet.is_some());
    let tall = 60.0 + 44.0 * motion::blade(k);
    fill(dc, r(0, 0, w, DND + tall as i32 + 8), p.bg, 0);
    SelectObject(dc, fnt(16, 600, false));
    text(
        dc,
        t!("Уведомления", "Notifications", ja: "通知", pt: "Notificações", zh: "通知", es: "Notificaciones", de: "Benachrichtigungen", fr: "Notifications", tr: "Bildirimler", tw: "通知", ko: "알림"),
        r(16, 16, w - 130, 48),
        p.text,
        DT_LEFT,
    );
    if !v.is_empty() {
        let b = r(w - 124, 16, w - 16, 48);
        let h = motion::hover(720_001, over == Some(Hit::Clear));
        if h > 0.0 {
            fill(dc, b, mix(p.bg, p.hover, h), sc(16));
        }
        SelectObject(dc, fnt(14, 400, false));
        text(
            dc,
            t!("Очистить", "Clear all", ja: "すべて消去", pt: "Limpar tudo", zh: "全部清除", es: "Borrar todo", de: "Alle löschen", fr: "Tout effacer", tr: "Hepsini temizle", tw: "全部清除"),
            b,
            p.text,
            DT_CENTER,
        );
    }
    fill(dc, r(16, DND, w - 16, DND + tall as i32), card, sc(16));
    SelectObject(dc, fnt(16, 400, true));
    text(dc, "\u{E708}", r(24, DND, 54, DND + 60), p.text, DT_CENTER);
    SelectObject(dc, fnt(14, 600, false));
    text(
        dc,
        t!("Не беспокоить", "Do not disturb", ja: "応答不可", pt: "Não perturbe", zh: "请勿打扰", es: "No molestar", de: "Nicht stören", fr: "Ne pas déranger"),
        r(58, DND + 9, w - 80, DND + 30),
        p.text,
        DT_LEFT,
    );
    SelectObject(dc, fnt(14, 400, false));
    text(dc, &quiet_line(quiet, now, zone), r(58, DND + 30, w - 76, DND + 51), p.dim, DT_LEFT | DT_END_ELLIPSIS);
    fly::switch(dc, r(w - 70, DND + 19, w - 30, DND + 41), quiet.is_some(), 720_002);
    if k > 0.6 {
        // the buttons come once the card has room for them
        let e = (k - 0.6) / 0.4;
        let left = quiet.map(|t| {
            if t == 0 {
                2
            } else if t - now <= 3600 {
                0
            } else {
                1
            }
        });
        for (i, (s, x, cw)) in chips().into_iter().enumerate() {
            let b = r(x, DND + 60, x + cw, DND + 92);
            let on = motion::level(720_010 + i as i32, left == Some(i));
            let h = motion::hover(720_020 + i as i32, over == Some(Hit::For(i as u8)));
            let back = mix(mix(p.active, mix(p.active, p.text, 0.12), h), p.accent, on);
            fill(dc, b, mix(card, back, e), sc(12));
            SelectObject(dc, fnt(14, if left == Some(i) { 600 } else { 400 }, false));
            text(dc, s, b, mix(card, mix(p.text, on_accent(), on), e), DT_CENTER | DT_END_ELLIPSIS);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(id: u32, app: &str, at: i64) -> Note {
        Note { id, app: app.into(), title: String::new(), body: String::new(), text: String::new(), at }
    }

    #[test]
    fn one_card_per_program_and_day() {
        let d = 86_400;
        let v = group(
            &[n(5, "Mail", 3 * d + 50), n(4, "Chat", 3 * d + 40), n(3, "Mail", 3 * d + 10), n(2, "Mail", 2 * d)],
            0,
        );
        let got: Vec<_> = v.iter().map(|g| (g.day, g.app.as_str(), g.list.len())).collect();
        assert_eq!(got, [(3, "Mail", 2), (3, "Chat", 1), (2, "Mail", 1)]);
        let (at, _) = places(&v);
        assert_eq!(at.iter().map(|a| a.1).collect::<Vec<_>>(), [true, false, true]);
        assert!(at[1].0 >= at[0].0 + v[0].height());
    }

    #[test]
    fn tomorrow_is_eight_local() {
        // 23:30 UTC is 20:30 in Brazil: "tomorrow" is the next local day
        assert_eq!(tomorrow(23 * 3600 + 1800, -3 * 3600), 86_400 + 11 * 3600);
    }
}
