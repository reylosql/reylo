-- demo-jiff's Postgres schema: each date and time type, an array of dates and a range of instants.
create table events (id int primary key, day date not null, starts time not null, local timestamp not null, at timestamptz not null, clock timetz not null, during tstzrange not null, days date[] not null, ends timestamptz);
insert into events values (1, '2026-12-20', '17:37:47.123456', '2026-12-20 17:37:47.123456', '2026-12-20 17:37:47.123456+00', '17:37:47+02:30', '[2026-12-20 00:00+00,2026-12-21 00:00+00)', '{2026-12-20,0044-03-15 BC}', null);
