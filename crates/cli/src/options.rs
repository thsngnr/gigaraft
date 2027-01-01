// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Command line switches.

use std::path::PathBuf;

use dm_engine::{Hours, Rules};

#[derive(Debug, Default)]
pub struct Options {
    pub rules: Rules,
    /// Where the download list is kept. Sharing one place makes duplicates visible.
    pub data: Option<PathBuf>,
    pub shut_down: bool,
    pub again: bool,
}

/// Separates the switches from the other arguments.
pub fn parse(arguments: &[String]) -> Result<(Vec<&str>, Options), String> {
    let mut options = Options::default();
    let mut plain = Vec::new();
    let mut outside = None;
    let mut rest = arguments.iter().map(String::as_str);
    while let Some(argument) = rest.next() {
        let mut value = || rest.next().ok_or(format!("{argument} için bir değer gerekiyor."));
        match argument {
            "--speed" => options.rules.bytes_per_second = Some(speed(value()?)?),
            "--outside-speed" => outside = Some(speed(value()?)?),
            "--hours" => options.rules.hours = Some(hours(value()?)?),
            "--parallel" => {
                let number = value()?.parse().ok().filter(|n| (1..=20).contains(n));
                options.rules.max_active = number.ok_or("--parallel 1 ile 20 arasında olmalı.")?;
            }
            "--data" => options.data = Some(value()?.into()),
            "--shutdown" => options.shut_down = true,
            "--again" => options.again = true,
            other if other.starts_with("--") => return Err(format!("Bilinmeyen seçenek: {other}")),
            other => plain.push(other),
        }
    }
    match (&mut options.rules.hours, outside) {
        (Some(hours), outside) => hours.otherwise = outside,
        (None, Some(_)) => return Err("--outside-speed yalnızca --hours ile kullanılır.".into()),
        (None, None) => {}
    }
    Ok((plain, options))
}

/// Megabytes per second, with a point or a comma.
fn speed(text: &str) -> Result<u64, String> {
    let number = text.replace(',', ".").parse::<f64>().ok().filter(|n| *n >= 0.01 && *n < 1e6);
    Ok((number.ok_or(format!("Hız anlaşılamadı: {text}. Örnek: 2,5"))? * 1e6) as u64)
}

/// `01:00-08:00`
fn hours(text: &str) -> Result<Hours, String> {
    let minute = |text: &str| {
        let (hour, minute) = text.split_once(':')?;
        let (hour, minute): (u16, u16) = (hour.parse().ok()?, minute.parse().ok()?);
        (hour < 24 && minute < 60).then_some(hour * 60 + minute)
    };
    text.split_once('-')
        .and_then(|(from, to)| Some((minute(from)?, minute(to)?)))
        .map(|(from, to)| Hours { from, to, otherwise: None })
        .ok_or(format!("Saat anlaşılamadı: {text}. Örnek: 01:00-08:00"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(text: &str) -> Result<(Vec<String>, Options), String> {
        let arguments: Vec<String> = text.split(' ').map(Into::into).collect();
        let (plain, options) = parse(&arguments)?;
        Ok((plain.into_iter().map(Into::into).collect(), options))
    }

    #[test]
    fn reads_switches_anywhere() {
        let (plain, options) =
            run("get --speed 2,5 URL --hours 23:30-07:00 --outside-speed 1 F --shutdown").unwrap();
        assert_eq!(plain, ["get", "URL", "F"]);
        assert_eq!(options.rules.bytes_per_second, Some(2_500_000));
        let expected = Hours { from: 1410, to: 420, otherwise: Some(1_000_000) };
        assert_eq!(options.rules.hours, Some(expected));
        assert!(options.shut_down && !options.again);
    }

    #[test]
    fn refuses_nonsense() {
        for text in [
            "--speed x",
            "--speed 0",
            "--speed",
            "--hours 25:00-01:00",
            "--hours 1-2",
            "--parallel 0",
            "--outside-speed 1",
            "--nope",
        ] {
            assert!(run(text).is_err(), "{text}");
        }
    }
}
