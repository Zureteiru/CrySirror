// SPDX-License-Identifier: MPL-2.0
//! lvTimeNow reads local civil time, independently of scenario speed.
//! Never resample halfway through a statement or replay its side effects.
use super::*;
use chrono::{FixedOffset, NaiveDate, TimeZone};
use crysirror_core::service::{CivilTime, CivilTimeQuery, CivilTimeState};

pub(super) struct Sample {
    query: Box<dyn CivilTimeQuery>,
    continuation: String,
}

impl Sample {
    pub fn start(h: &mut dyn HostServices, client: ClientId, source: &str) -> Result<Self> {
        let query = h.begin_civil_time(client)?;
        ensure!(query.client() == client, "foreign Light.vn clock query");
        Ok(Self {
            query,
            continuation: source.to_owned(),
        })
    }
    pub fn poll(&mut self, client: ClientId) -> Result<Option<(CivilTime, String)>> {
        match self.query.poll()? {
            CivilTimeState::Pending => Ok(None),
            CivilTimeState::Failed(reason) => bail!("Light.vn clock: {reason}"),
            CivilTimeState::Ready(t) => {
                ensure!(t.client == client, "foreign Light.vn civil time");
                Ok(Some((t, std::mem::take(&mut self.continuation))))
            }
        }
    }
}

pub(super) fn format(t: CivilTime, pattern: &str) -> Result<String> {
    use std::fmt::Write;
    ensure!(pattern.len() <= 4096, "lvTimeNow format too long");
    let offset = FixedOffset::east_opt(t.utc_offset_seconds).context("invalid clock offset")?;
    let local = NaiveDate::from_ymd_opt(t.year, t.month.into(), t.day.into())
        .and_then(|d| {
            d.and_hms_milli_opt(
                t.hour.into(),
                t.minute.into(),
                t.second.into(),
                t.millisecond.into(),
            )
        })
        .context("invalid local clock fields")?;
    let time = offset
        .from_local_datetime(&local)
        .single()
        .context("invalid civil time")?;
    let mut output = String::new();
    write!(&mut output, "{}", time.format(pattern)).context("invalid lvTimeNow format")?;
    ensure!(output.len() <= 65536, "lvTimeNow output too long");
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn date() -> CivilTime {
        CivilTime {
            client: ClientId(1),
            unix_ms: 0,
            utc_offset_seconds: 9 * 3600,
            year: 2024,
            month: 2,
            day: 29,
            hour: 3,
            minute: 2,
            second: 1,
            millisecond: 0,
        }
    }
    #[test]
    fn retained_local_fields_and_invalid_formats() -> Result<()> {
        assert_eq!(
            format(date(), "%Y/%m/%d %H:%M:%S %y %j %w %z %%")?,
            "2024/02/29 03:02:01 24 060 4 +0900 %"
        );
        assert!(format(date(), "%").is_err());
        assert!(
            format(
                CivilTime {
                    year: 2023,
                    ..date()
                },
                "%d"
            )
            .is_err()
        );
        Ok(())
    }
    struct Query(bool);
    impl CivilTimeQuery for Query {
        fn client(&self) -> ClientId {
            ClientId(1)
        }
        fn poll(&mut self) -> crysirror_core::Result<CivilTimeState> {
            Ok(if std::mem::replace(&mut self.0, true) {
                CivilTimeState::Ready(date())
            } else {
                CivilTimeState::Pending
            })
        }
    }
    #[test]
    fn query_keeps_statement_until_ready_and_checks_owner() -> Result<()> {
        let mut query = Sample {
            query: Box::new(Query(false)),
            continuation: "original".into(),
        };
        assert!(query.poll(ClientId(1))?.is_none());
        assert!(query.poll(ClientId(2)).is_err());
        assert_eq!(query.poll(ClientId(1))?, Some((date(), "original".into())));
        Ok(())
    }
}
