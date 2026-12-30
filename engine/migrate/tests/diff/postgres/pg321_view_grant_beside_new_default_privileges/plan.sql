create schema reports;
create table public.bookings (
  id integer not null,
  room integer not null,
  total numeric not null,
  constraint bookings_pkey primary key (id)
);
create table reports.daily (
  day date not null,
  constraint daily_pkey primary key (day)
);
create view public.room_totals as select room, sum(total) as total from public.bookings group by room;
create view public.rooms as select distinct room from public.bookings;
alter default privileges grant select on tables to diff_reporting;
alter default privileges in schema reports grant insert on tables to diff_app;
grant insert on table public.bookings to diff_app;
grant insert on table reports.daily to diff_app;
grant select on table public.bookings to diff_app;
grant select on table public.room_totals to diff_reporting;
grant select on table public.rooms to diff_reporting;
grant select on table reports.daily to diff_reporting;
revoke select on table public.bookings from diff_reporting;
grant update (total) on table public.bookings to diff_app;
