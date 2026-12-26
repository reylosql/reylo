-- A branch of a CASE is read as its row is under a WHERE of its WHEN, after each WHEN before it was not true.
create table invoices (
  id integer primary key,
  status text not null check (status in ('open', 'paid', 'void')),
  due_on text not null,
  paid_at text,
  note text,
  check (status <> 'paid' or paid_at is not null),
  check (status <> 'void' or note is not null)
) strict;
insert into invoices values (1, 'open', '2026-01-01', null, null), (2, 'paid', '2026-01-02', '2026-01-03', null), (3, 'void', '2026-01-04', null, 'twice'), (4, 'open', '2026-01-05', '2026-01-06', 'late');
create table orders (id integer primary key, invoice_id integer references invoices, total integer not null) strict;
insert into orders values (1, 1, 5), (2, 2, 6), (3, null, 7), (4, 3, 8), (5, 2, 9);
create table activity (
  id integer primary key,
  kind text not null check (kind in ('comment', 'follow')),
  body text,
  followed integer,
  mood text check (mood in ('glad', 'sad')),
  check (kind <> 'comment' or body is not null),
  check (kind <> 'follow' or followed is not null)
) strict;
insert into activity values (1, 'comment', 'hi', null, 'glad'), (2, 'follow', null, 7, null), (3, 'comment', 'yo', 3, 'sad');
