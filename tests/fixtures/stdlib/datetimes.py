"""datetime and the formatting functions of time."""

import copy
import json
import time
from datetime import UTC, date, datetime, timedelta, timezone


def show(*calls):
    for call in calls:
        try:
            print(repr(call()))
        except Exception as error:
            print(type(error).__name__, error)


leap = datetime(2024, 2, 29, 1, 2, 3, 4)
aware = leap.replace(tzinfo=UTC)
step = timedelta(1, 2, 3)
india = timezone(timedelta(hours=5, minutes=30))
named = timezone(timedelta(hours=-3), "X")

print(leap, aware, leap.date(), step, -step, india, named, UTC, sep="|")
print([leap, aware, leap.date(), step, -step, timedelta(), india, named, UTC])
print(datetime.min, datetime.max, date.min, date.max, timedelta.min, timedelta.max)
print(leap.year, leap.month, leap.day, leap.hour, leap.minute, leap.second, leap.microsecond, leap.tzinfo, leap.fold)
print(step.days, step.seconds, step.microseconds, step.total_seconds(), (-step).days)
print(aware.tzinfo is timezone.utc, type(leap), type(step).__name__, isinstance(leap, date))

show(
    lambda: datetime(0, 1, 1),
    lambda: datetime(2024, 13, 1),
    lambda: datetime(2023, 2, 29),
    lambda: datetime(2024, 1, 1, 24),
    lambda: datetime(2024, 1, 1, 0, 0, 0, 10**6),
    lambda: datetime(2024),
    lambda: datetime(2024, 1.5, 1),
    lambda: datetime(2024, 1, 1, tzinfo=5),
    lambda: datetime(2024, 1, 1, fold=2),
    lambda: datetime(2024, 1, 1, foo=2),
    lambda: date(10**10, 1, 1),
    lambda: timedelta(days=10**9),
    lambda: timedelta("a"),
    lambda: timezone(5),
    lambda: timezone(timedelta(1)),
)
print([timedelta(1.5), timedelta(hours=0.1), timedelta(milliseconds=1.0005), timedelta(microseconds=0.5)])
print([timedelta(microseconds=1.5), timedelta(weeks=1, days=-1, minutes=2.5)])

show(
    lambda: leap + step,
    lambda: step + leap,
    lambda: leap - step,
    lambda: leap - datetime(2023, 12, 31),
    lambda: aware - datetime(2024, 1, 1, tzinfo=india),
    lambda: aware - leap,
    lambda: leap < aware,
    lambda: leap == aware,
    lambda: leap < leap.date(),
    lambda: leap + 5,
    lambda: 5 - leap,
    lambda: datetime.max + step,
    lambda: date(2024, 3, 1) + timedelta(days=1, hours=30),
    lambda: date(2024, 3, 1) - date(2024, 2, 28),
    lambda: date(2024, 3, 1) - leap,
    lambda: (step * 2, 2 * step, step * 1.5, step / 2, step / 1.5, step // 7, step / timedelta(hours=1)),
    lambda: (step // timedelta(hours=1), step % timedelta(hours=1), abs(-step), bool(timedelta())),
    lambda: step / 0,
    lambda: step % timedelta(),
    lambda: step < 5,
    lambda: sum([step, step], timedelta()),
    lambda: sorted([leap, leap - step, leap + step]),
    lambda: (max(step, -step), step == timedelta(1, 2, 3), {step: 1}[timedelta(1, 2, 3)]),
)

show(
    lambda: (aware.astimezone(india), aware.astimezone(named).isoformat()),
    lambda: {aware.astimezone(india): 1}[aware],
    lambda: aware.timestamp(),
    lambda: datetime.fromtimestamp(leap.timestamp()) == leap,
    lambda: leap.astimezone().astimezone(UTC).timestamp() == leap.timestamp(),
    lambda: [datetime.fromtimestamp(stamp, UTC) for stamp in (0, 1.5, -1.5, 1e9 + 0.1234565)],
    lambda: datetime.fromtimestamp("a"),
    lambda: datetime.fromtimestamp(float("nan")),
    lambda: datetime.fromtimestamp(10**15, UTC),
    lambda: (datetime.now().tzinfo, datetime.now(UTC).tzinfo, date.today() == datetime.now().date()),
    lambda: (leap.weekday(), leap.isoweekday(), leap.toordinal(), leap.ctime(), date.fromordinal(738000)),
    lambda: (leap.utcoffset(), aware.utcoffset(), aware.tzname(), aware.dst(), india.tzname(None)),
    lambda: leap.replace(year=2023),
    lambda: (leap.replace(day=1, microsecond=0), aware.replace(tzinfo=None), date(2024, 5, 6).replace(month=1)),
)

show(
    lambda: [leap.isoformat(" "), leap.isoformat(timespec="minutes"), leap.isoformat(" ", "milliseconds")],
    lambda: [aware.isoformat(), aware.isoformat(timespec="hours"), leap.date().isoformat()],
    lambda: leap.isoformat(timespec="foo"),
    lambda: leap.isoformat("xx"),
    lambda: leap.strftime("%Y %y %m %d %H %I %M %S %f %j %a %A %b %B %p|%z|%Z|%% %e %F %T %D %R %c %x %X %U %W %w %u"),
    lambda: leap.strftime("%G %V %g é %-d %-m %-H %-I %-M %-S %-j"),
    lambda: aware.astimezone(india).strftime("%z %Z %:z"),
    lambda: f"{leap:%H:%M} {leap.date():%d.%m.%Y} {leap} {step} {UTC}",
    lambda: f"{step:>20}",
    lambda: "%s %r" % (leap, step),
    lambda: [date(year, 1, day).strftime("%G-%V %U %W") for year in (2019, 2020, 2021, 2023) for day in (1, 4, 7)],
)

show(
    *[
        lambda text=text: datetime.fromisoformat(text)
        for text in (
            "2024-02-03T01:02:03.1234567",
            "2024-02-03T01:02:03,12+05:30",
            "2024-02-03 01:02Z",
            "20240203T010203",
            "2024-02-03",
            "2024-02-03T24:00",
            "2024-02-03T01:02:03-00:00:10.5",
            "hello",
            "2024-13-01",
            "2024-02-03T25:00",
            "2024-02-03T01+24:00",
            "2024-02-03T01:02:",
        )
    ],
    lambda: date.fromisoformat("2024-02-03T00"),
    lambda: datetime.fromisoformat(5),
)

show(
    lambda: datetime.strptime("2024-02-03 04:05:06.7", "%Y-%m-%d %H:%M:%S.%f"),
    lambda: datetime.strptime("3 feb 24  11:30 pm", "%d %b %y %I:%M %p"),
    lambda: datetime.strptime("Saturday, 3 February 2024 +0530", "%A, %d %B %Y %z"),
    lambda: datetime.strptime("2024-02-03T04:05:06Z", "%Y-%m-%dT%H:%M:%S%z"),
    lambda: datetime.strptime("2024-02-03x", "%Y-%m-%d"),
    lambda: datetime.strptime("03.02.2024", "%Y-%m-%d"),
    lambda: datetime.strptime("2024-02-30", "%Y-%m-%d"),
)

epoch = time.gmtime(0)
print(epoch, epoch.tm_year, time.strftime("%Y-%m-%d %H:%M:%S %z %f", epoch), time.gmtime(1.9).tm_sec)
print(time.strftime("%Y-%m-%d", time.localtime(10**9)), len(time.strftime("%Y-%m-%d %H:%M:%S")))
show(lambda: time.strftime("%Y", 5), lambda: time.gmtime("a"))

print(json.dumps({"at": leap, "on": leap.date(), "in": step}, default=str), copy.deepcopy([leap, step]))
show(lambda: json.dumps(leap), lambda: leap.days, lambda: leap.date().hour)
twice = copy.deepcopy([leap, leap, step])
print(twice, twice[0] is leap, twice[0] is twice[1], copy.copy(step) is step, copy.copy(timezone.utc) is timezone.utc)
