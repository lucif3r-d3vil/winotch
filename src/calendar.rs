//! Calendar: next events from the Windows calendar (Outlook / Mail & Calendar accounts).

use std::time::Duration;

use windows::ApplicationModel::Appointments::{AppointmentManager, AppointmentProperties, AppointmentStoreAccessType, FindAppointmentsOptions};
use windows::Foundation::{DateTime, TimeSpan};

use crate::state::{self, Event};
use crate::util;

pub fn spawn() {
    std::thread::spawn(|| {
        util::init_mta();
        loop {
            match load() {
                Ok(ev) => { state::with(|st| st.events = ev); util::wake(); }
                Err(e) => util::log(&format!("calendar: {e}")),
            }
            std::thread::sleep(Duration::from_secs(120));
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

fn load() -> windows::core::Result<Vec<Event>> {
    let store = AppointmentManager::RequestStoreAsync(AppointmentStoreAccessType::AllCalendarsReadOnly)?.get()?;
    let opts = FindAppointmentsOptions::new()?;
    let props = opts.FetchProperties()?;
    for p in [AppointmentProperties::Subject()?, AppointmentProperties::StartTime()?, AppointmentProperties::Duration()?, AppointmentProperties::AllDay()?,
              AppointmentProperties::Location()?, AppointmentProperties::Details()?, AppointmentProperties::OnlineMeetingLink()?] {
        props.Append(&p)?;
    }
    opts.SetMaxCount(30)?;
    let now = util::now_filetime();
    let today = util::local_now();
    let today_n = util::day_number(&today);
    let start_of_day = now - ((today.wHour as i64 * 3600 + today.wMinute as i64 * 60 + today.wSecond as i64) * 10_000_000);
    let list = store.FindAppointmentsAsyncWithOptions(DateTime { UniversalTime: start_of_day }, TimeSpan { Duration: 7 * 864_000_000_000 }, &opts)?.get()?;
    let mut out = Vec::new();
    for a in list {
        let start = a.StartTime()?.UniversalTime;
        let dur = a.Duration()?.Duration;
        if start + dur < now { continue; }
        let all_day = a.AllDay().unwrap_or(false);
        let local = util::local_from_filetime(start);
        let dn = util::day_number(&local);
        let day = if dn == today_n { "Today".to_string() } else if dn == today_n + 1 { "Tomorrow".to_string() } else { util::WEEKDAYS[local.wDayOfWeek as usize][..3].to_string() };
        let when = if all_day { format!("{day} \u{00B7} All day") } else { format!("{day} \u{00B7} {}", util::clock12(local.wHour, local.wMinute)) };
        let mut texts = vec![];
        if let Ok(l) = a.OnlineMeetingLink() { texts.push(l.to_string()); }
        if let Ok(l) = a.Location() { texts.push(l.to_string()); }
        if let Ok(d) = a.Details() { texts.push(d.to_string()); }
        out.push(Event {
            title: a.Subject().map(|s| s.to_string()).unwrap_or_default(),
            when,
            link: find_link(&texts),
            starts_in: (start - now) / 600_000_000,
            ongoing: start <= now,
        });
    }
    out.sort_by_key(|e| e.starts_in);
    out.truncate(6);
    Ok(out)
}
