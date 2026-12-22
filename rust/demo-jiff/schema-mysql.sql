-- demo-jiff's MySQL schema: DATE, DATETIME and TIMESTAMP.
set time_zone = '+00:00';
create table events (id int primary key, day date not null, local datetime(6) not null, at timestamp(6) not null, ends datetime);
insert into events values (1, '2026-12-20', '2026-12-20 17:37:47.123456', '2026-12-20 17:37:47.123456', null);
