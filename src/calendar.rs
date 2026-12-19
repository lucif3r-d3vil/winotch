//! Calendar: next events from the Windows calendar and from subscribed iCal links (ics.rs).

use std::time::Duration;

use windows::ApplicationModel::Appointments::{AppointmentManager, AppointmentProperties, AppointmentStoreAccessType, FindAppointmentsOptions};
use windows::Foundation::{DateTime, TimeSpan};

use crate::ics::Occ;
use crate::state::{self, Event};
use crate::util;

pub fn spawn() {
    std::thread::spawn(|| {
        util::init_mta();
        let mut last_links: Vec<String> = Vec::new();
        let mut n = 0u32;
        loop {
            let links = crate::ics::LINKS.lock().unwrap().clone();
            let force = links != last_links;
            last_links = links;
            let mut occ = match load() {
                Ok(v) => v,
                Err(e) => { if n % 30 == 0 { util::log(&format!("calendar: {e}")); } Vec::new() }
            };
            let now = util::unix_now() as i64;
            occ.extend(crate::ics::upcoming(now - 86400, now + 8 * 86400, force));
            let ev = events(occ);
            state::with(|st| st.events = ev);
            util::wake();
            n += 1;
            // every 2 minutes, or sooner when a calendar link was added or removed
            for _ in 0..24 {
                std::thread::sleep(Duration::from_secs(5));
                if *crate::ics::LINKS.lock().unwrap() != last_links { break; }
            }
        }
    });
}

fn find_link(texts: &[String]) -> Option<String> {
    for t in texts {
        for word in t.split(|c: char| c.is_whitespace() || c == '<' || c == '>' || c == '"') {
            let w = word.trim_matches(|c: char| c == ')' || c == '(' || c == ',');
            let host = w.strip_prefix("https://").map(|r| r.split(['/', '?', '#', ':']).next().unwrap_or("").to_lowercase()).unwrap_or_default();
            let ok = ["teams.microsoft.com", "teams.live.com", "meet.google.com", "zoom.us", "webex.com"].iter().any(|d| host == *d || host.ends_with(&format!(".{d}")));
            if ok && !w.contains('@') {
                return Some(w.to_string());
            }
        }
    }
    None
}

fn load() -> windows::core::Result<Vec<Occ>> {
    let store = AppointmentManager::RequestStoreAsync(AppointmentStoreAccessType::AllCalendarsReadOnly)?.get()?;
    let opts = FindAppointmentsOptions::new()?;
    let props = opts.FetchProperties()?;
    for p in [AppointmentProperties::Subject()?, AppointmentProperties::StartTime()?, AppointmentProperties::Duration()?, AppointmentProperties::AllDay()?,
              AppointmentProperties::Location()?, AppointmentProperties::Details()?, AppointmentProperties::OnlineMeetingLink()?] {
        props.Append(&p)?;
    }
    opts.SetMaxCount(30)?;
    let now = util::now_filetime();
    let list = store.FindAppointmentsAsyncWithOptions(DateTime { UniversalTime: now - 864_000_000_000 }, TimeSpan { Duration: 9 * 864_000_000_000 }, &opts)?.get()?;
    let mut out = Vec::new();
    for a in list {
        let start = a.StartTime()?.UniversalTime;
        let dur = a.Duration()?.Duration;
        let mut texts = vec![];
        if let Ok(l) = a.OnlineMeetingLink() { texts.push(l.to_string()); }
        if let Ok(l) = a.Location() { texts.push(l.to_string()); }
        if let Ok(d) = a.Details() { texts.push(d.to_string()); }
        let s = start / 10_000_000 - 11_644_473_600;
        out.push(Occ { start: s, end: s + dur / 10_000_000, all_day: a.AllDay().unwrap_or(false), title: a.Subject().map(|s| s.to_string()).unwrap_or_default(), texts });
    }
    Ok(out)
}

/// Next events (today onwards, a week ahead) for the Home tab.
fn events(mut occ: Vec<Occ>) -> Vec<Event> {
    let now = util::unix_now() as i64;
    let today_n = util::day_number(&util::local_now());
    occ.retain(|o| o.end.max(o.start + 1) > now && o.start < now + 7 * 86400);
    occ.sort_by_key(|o| o.start);
    occ.dedup_by(|a, b| a.start == b.start && a.title == b.title);
    let mut out = Vec::new();
    for o in occ.into_iter().take(6) {
        let ft = (o.start + 11_644_473_600) * 10_000_000;
        let local = util::local_from_filetime(ft);
        let dn = util::day_number(&local);
        let day = if dn == today_n { "Today".to_string() } else if dn == today_n + 1 { "Tomorrow".to_string() } else { util::WEEKDAYS[local.wDayOfWeek as usize][..3].to_string() };
        let when = if o.all_day { format!("{day} \u{00B7} All day") } else { format!("{day} \u{00B7} {}", util::clock12(local.wHour, local.wMinute)) };
        // all-day entries never count as meetings (end == start)
        let end = if o.all_day { o.start } else { o.end.max(o.start + 60) };
        out.push(Event { title: o.title, when, link: find_link(&o.texts), starts_in: (o.start - now) / 60, ongoing: o.start <= now, start: o.start, end });
    }
    out
}
