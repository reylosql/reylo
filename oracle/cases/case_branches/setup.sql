-- A branch of a CASE is read as its row is under a WHERE of its WHEN, after each WHEN before it was not true.
create table invoices (
  id int primary key,
  status text not null check (status in ('open', 'paid', 'void')),
  due_on date not null,
  paid_at timestamptz,
  note text,
  check (status <> 'paid' or paid_at is not null),
  check (status <> 'void' or note is not null)
);
insert into invoices values (1, 'open', '2026-01-01', null, null), (2, 'paid', '2026-01-02', '2026-01-03', null), (3, 'void', '2026-01-04', null, 'twice'), (4, 'open', '2026-01-05', '2026-01-06', 'late');
create table orders (id int primary key, invoice_id int references invoices, total int not null);
insert into orders values (1, 1, 5), (2, 2, 6), (3, null, 7), (4, 3, 8), (5, 2, 9);
create table activity (
  id int primary key,
  kind text not null check (kind in ('comment', 'follow')),
  body text,
  followed int,
  mood text check (mood in ('glad', 'sad')),
  check (kind <> 'comment' or body is not null),
  check (kind <> 'follow' or followed is not null)
);
insert into activity values (1, 'comment', 'hi', null, 'glad'), (2, 'follow', null, 7, null), (3, 'comment', 'yo', 3, 'sad');
create table people (id int primary key, city text, zip text);
create table places (id int primary key, person_id int not null, city text, zip text);
insert into people values (1, null, null), (2, 'a', 'b');
insert into places values (1, 2, 'a', 'b');
