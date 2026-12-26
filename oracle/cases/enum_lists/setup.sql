-- An enum's labels are the values its column keeps to, as a CHECK's list is: each statement reads the same
-- of a checked column and of an enum.
create type st as enum ('void', 'open', 'paid');
create domain settled as st check (value <> 'void');
create type side as enum ('left', 'right');
create table invoices (
  id int primary key,
  cs text not null check (cs in ('void', 'open', 'paid')),
  es st not null,
  cn text check (cn in ('void', 'open', 'paid')),
  en st,
  es2 st not null default 'open',
  ds settled not null,
  states st[] not null,
  due_on date not null,
  paid_at timestamptz
);
insert into invoices values
  (1, 'void', 'void', null, null, 'paid', 'open', '{void,open}', '2026-01-01', null),
  (2, 'open', 'open', 'void', 'void', 'open', 'paid', '{}', '2026-01-02', null),
  (3, 'paid', 'paid', 'open', 'open', 'void', 'open', '{paid}', '2026-01-03', '2026-01-04'),
  (4, 'open', 'open', 'paid', 'paid', 'open', 'paid', '{open,paid}', '2026-01-05', '2026-01-06');
create table visits (id int primary key, invoice_id int, cs text not null check (cs in ('left', 'right')), es side not null);
insert into visits values (1, 1, 'left', 'left'), (2, null, 'right', 'right'), (3, 3, 'right', 'right');
create view open_invoices as select id, cs, es from invoices where cs = 'open' and es = 'open';
-- Labels that begin as an array's, a range's or a padded text does, and one with a backslash.
create type odd as enum ('(a)', ' b', 'c\d', 'it''s');
create table odds (id int primary key, o odd not null);
insert into odds values (1, '(a)'), (2, ' b'), (3, 'c\d'), (4, 'it''s');
