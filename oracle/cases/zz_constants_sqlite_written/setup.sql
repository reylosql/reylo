-- What SQLite writes for a constant, and constants beside a column of another type.
create table payment (id integer primary key, kind text not null, amount integer not null, rate real not null, day date not null, note text);
insert into payment values (1, 'card', 5, 0.5, '2026-01-02', null), (2, 'bank', 6, 1.0, '2026-01-03', 'late'), (3, 'cash', 7, 2.5, '2026-01-04', 'gift');
